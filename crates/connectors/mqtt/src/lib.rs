//! MQTT ingest connector: reads values from another MQTT broker into points (push, ADR-0015).
//!
//! Requirements: FR-C06 (see `docs/PRD.md`), FR-C04 (push), FR-C05 (bad quality when the broker
//! is lost), FR-M07 (this connector never publishes: it subscribes only).
//!
//! A point address is `topic` or `topic|/json/pointer`; the topic may contain `+` and `#`. Every
//! matching message gives one reading per matched point. Messages on Heptgon's own namespaces
//! (`<enterprise>/...`, `spBv1.0/...`) are dropped and counted, so Heptgon cannot read back what
//! it publishes (loop prevention, plan 4.2), unless the user opts in.
//!
//! **Fidelity:** tested against Mosquitto with a scripted publisher; no broker-specific features.

mod extract;
#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub mod fuzz;
mod topic;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use heptgon_connector_sdk::push::{self, PushSender, Subscription};
use heptgon_connector_sdk::{Capabilities, Connector, ConnectorError, PointSpec, Reading};
use heptgon_core::quality::QualityReason;
use heptgon_core::value::DataType;
use heptgon_mqtt::client::{
    self, Events, LinkEvent, LinkSettings, PayloadKind, Publisher, RumqttPublisher,
};
use heptgon_mqtt::message::Message;
use tokio::task::JoinHandle;
use tokio::time::timeout;

pub use heptgon_mqtt::client::{Password, TlsSettings, Version};

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Messages larger than this are ignored and counted (a point value is small).
const MAX_PAYLOAD: usize = 1 << 20;

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone)]
pub struct MqttIngestOptions {
    /// Broker host.
    pub host: String,
    /// Broker port.
    pub port: u16,
    /// MQTT protocol version.
    pub version: Version,
    /// TLS settings, or `None` for plain TCP.
    pub tls: Option<TlsSettings>,
    /// Subscription QoS, 0 or 1.
    pub qos: u8,
    /// Client id.
    pub client_id: String,
    /// User name.
    pub username: Option<String>,
    /// Password, already resolved.
    pub password: Option<Password>,
    /// First topic levels that belong to Heptgon's own sinks.
    pub own_namespaces: Vec<String>,
    /// Do not drop messages on the own namespaces.
    pub allow_own_namespace: bool,
    /// Longest wait for the broker to accept the connection.
    pub timeout: Duration,
}

/// What the connector did with the messages it received. Shared, so the daemon can read it.
#[derive(Debug, Default)]
pub struct IngestStats {
    /// Messages received.
    pub messages: AtomicU64,
    /// Readings produced (one per matched point and message).
    pub readings: AtomicU64,
    /// Messages dropped because they were on an own namespace (loop prevention).
    pub dropped_own: AtomicU64,
    /// Messages that no point wanted.
    pub unmatched: AtomicU64,
    /// Messages dropped for size.
    pub too_large: AtomicU64,
}

struct Entry {
    index: usize,
    filter: String,
    pointer: Option<String>,
    ty: DataType,
    key: (String, DataType),
}

struct Router {
    entries: Vec<Entry>,
    tx: PushSender,
}

#[derive(Default)]
struct Shared {
    router: Mutex<Option<Router>>,
    /// The broker link ended. A `subscribe` that installs its router after this must fail,
    /// or the stream would stay open on a dead link.
    lost: AtomicBool,
    /// Last reading per `(address, type)`, for `read`.
    cache: Mutex<HashMap<(String, DataType), Reading>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Session {
    publisher: RumqttPublisher,
    task: JoinHandle<()>,
}

/// The MQTT ingest connector.
pub struct MqttIngestConnector {
    options: MqttIngestOptions,
    shared: Arc<Shared>,
    stats: Arc<IngestStats>,
    session: Option<Session>,
}

impl std::fmt::Debug for MqttIngestConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MqttIngestConnector")
            .field("host", &self.options.host)
            .field("connected", &self.session.is_some())
            .finish_non_exhaustive()
    }
}

impl MqttIngestConnector {
    /// Builds the connector and checks every point.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the point and the problem.
    pub fn new(options: MqttIngestOptions, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        if options.qos > 1 {
            return Err(ConnectorError::Config("qos must be 0 or 1".into()));
        }
        for p in points {
            check_point(p).map_err(|m| ConnectorError::Config(format!("point '{}': {m}", p.id)))?;
        }
        Ok(Self {
            options,
            shared: Arc::default(),
            stats: Arc::default(),
            session: None,
        })
    }

    /// Counters, shared with the connector (they keep counting while it runs).
    #[must_use]
    pub fn stats(&self) -> Arc<IngestStats> {
        self.stats.clone()
    }
}

fn check_point(p: &PointSpec) -> Result<(), String> {
    let (topic, pointer) = extract::split(&p.address);
    if topic.is_empty() {
        return Err("empty topic".into());
    }
    if pointer.is_some_and(|ptr| !(ptr.is_empty() || ptr.starts_with('/'))) {
        return Err("the part after '|' must be a JSON pointer such as /value".into());
    }
    if !extract::supported(&p.data_type) {
        return Err(format!(
            "type {:?} is not supported by MQTT ingest",
            p.data_type
        ));
    }
    Ok(())
}

impl Shared {
    fn on_message(
        &self,
        options: &MqttIngestOptions,
        stats: &IngestStats,
        topic: &str,
        payload: &[u8],
    ) {
        stats.messages.fetch_add(1, Ordering::Relaxed);
        if !options.allow_own_namespace {
            let first = topic.split('/').next().unwrap_or("");
            if options.own_namespaces.iter().any(|n| n == first) {
                stats.dropped_own.fetch_add(1, Ordering::Relaxed);
                return;
            }
        }
        if payload.len() > MAX_PAYLOAD {
            stats.too_large.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let router = lock(&self.router);
        let Some(router) = router.as_ref() else {
            return;
        };
        let mut matched = false;
        let parsed = extract::Parsed::new(payload);
        for e in router
            .entries
            .iter()
            .filter(|e| topic::matches(&e.filter, topic))
        {
            matched = true;
            let reading = match extract::extract(&parsed, e.pointer.as_deref(), &e.ty) {
                Ok(v) => Reading::good(v, None),
                Err(reason) => Reading::bad(reason),
            };
            lock(&self.cache).insert(e.key.clone(), reading.clone());
            router.tx.send(e.index, reading);
            stats.readings.fetch_add(1, Ordering::Relaxed);
        }
        if !matched {
            stats.unmatched.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The broker connection is gone: end the stream so the supervisor reconnects.
    fn on_lost(&self, reason: String) {
        self.lost.store(true, Ordering::SeqCst);
        if let Some(r) = lock(&self.router).take() {
            r.tx.close(ConnectorError::Connect(reason));
        }
    }
}

impl Connector for MqttIngestConnector {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            browse: false,
            read: true,
            subscribe: true,
            batch: true,
            data_types: vec![
                DataType::Bool,
                DataType::Int8,
                DataType::Int16,
                DataType::Int32,
                DataType::Int64,
                DataType::UInt8,
                DataType::UInt16,
                DataType::UInt32,
                DataType::UInt64,
                DataType::Float32,
                DataType::Float64,
                DataType::String,
                DataType::Bytes,
                DataType::Json,
            ],
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        self.disconnect().await;
        self.shared.lost.store(false, Ordering::SeqCst);
        let o = &self.options;
        let settings = LinkSettings {
            host: o.host.clone(),
            port: o.port,
            client_id: o.client_id.clone(),
            version: o.version,
            username: o.username.clone(),
            password: o.password.clone(),
            tls: o.tls.clone(),
            keep_alive: Duration::from_secs(30),
            will: Message::default(),
            payload_kind: PayloadKind::Json,
            queue: 256,
        };
        let (publisher, mut events) =
            client::connect(&settings).map_err(|e| ConnectorError::Config(e.to_string()))?;
        let accepted = async {
            loop {
                match events.next().await {
                    LinkEvent::Connected { .. } => return Ok(()),
                    LinkEvent::Disconnected { reason } => {
                        return Err(ConnectorError::Connect(reason));
                    }
                    _ => {}
                }
            }
        };
        timeout(o.timeout, accepted).await.map_err(|_| {
            ConnectorError::Timeout("the broker did not accept the connection".into())
        })??;
        let (shared, options, stats) = (
            self.shared.clone(),
            self.options.clone(),
            self.stats.clone(),
        );
        let task = tokio::spawn(async move {
            loop {
                match events.next().await {
                    LinkEvent::Message { topic, payload } => {
                        shared.on_message(&options, &stats, &topic, &payload);
                    }
                    LinkEvent::Disconnected { reason } => {
                        shared.on_lost(reason);
                        return;
                    }
                    _ => {}
                }
            }
        });
        self.session = Some(Session { publisher, task });
        Ok(())
    }

    async fn disconnect(&mut self) {
        if let Some(s) = self.session.take() {
            let _ = s.publisher.disconnect().await;
            s.task.abort();
        }
        *lock(&self.shared.router) = None;
        lock(&self.shared.cache).clear();
    }

    async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
        if self.session.as_ref().is_none_or(|s| s.task.is_finished()) {
            return Err(ConnectorError::Connect("not connected".into()));
        }
        let cache = lock(&self.shared.cache);
        Ok(points
            .iter()
            .map(|p| {
                cache
                    .get(&(p.address.clone(), p.data_type.clone()))
                    .cloned()
                    // nothing has arrived for this point yet
                    .unwrap_or_else(|| Reading::bad(QualityReason::Stale))
            })
            .collect())
    }

    async fn subscribe(&self, points: &[PointSpec]) -> Result<Subscription, ConnectorError> {
        let Some(session) = self.session.as_ref().filter(|s| !s.task.is_finished()) else {
            return Err(ConnectorError::Connect("not connected".into()));
        };
        let (tx, subscription) = push::channel(points.len());
        let mut filters: Vec<String> = Vec::new();
        let entries = points
            .iter()
            .enumerate()
            .map(|(index, p)| {
                let (filter, pointer) = extract::split(&p.address);
                if !filters.iter().any(|f| f == filter) {
                    filters.push(filter.to_owned());
                }
                Entry {
                    index,
                    filter: filter.to_owned(),
                    pointer: pointer.map(str::to_owned),
                    ty: p.data_type.clone(),
                    key: (p.address.clone(), p.data_type.clone()),
                }
            })
            .collect();
        // The router must be in place before the broker can send anything (retained messages
        // arrive right after the SUBSCRIBE).
        *lock(&self.shared.router) = Some(Router { entries, tx });
        for f in &filters {
            session
                .publisher
                .subscribe(f, self.options.qos)
                .await
                .map_err(|e| ConnectorError::Connect(e.to_string()))?;
        }
        // The link may have ended before the router was in place: `on_lost` then found nothing to close.
        if self.shared.lost.load(Ordering::SeqCst) {
            *lock(&self.shared.router) = None;
            return Err(ConnectorError::Connect(
                "the broker connection ended".into(),
            ));
        }
        Ok(subscription)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_name_is_set() {
        assert_eq!(CRATE_NAME, "heptgon-connector-mqtt");
    }
}
