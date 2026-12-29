//! Sparkplug B ingest: reads the metrics of one edge node from an MQTT broker (push, ADR-0015).
//!
//! Requirements: FR-C08 (Sparkplug B ingest), FR-C04 (push), FR-C05 (bad quality on death or a
//! lost broker), FR-M07 (this connector never publishes: no `NCMD`, no `DCMD`, so it cannot ask
//! for a rebirth either). ADR-0040.
//!
//! A point address is `metric` for a metric of the node, or `device|metric`.
//!
//! **Fidelity:** tested with messages built by this project. Nothing here shows compatibility with
//! a third party edge node.

#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub mod fuzz;
mod node;

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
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
use heptgon_sparkplug_proto::Payload;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use node::{Key, Node, Point};

pub use heptgon_mqtt::client::{Password, TlsSettings, Version};

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Larger messages are ignored.
const MAX_PAYLOAD: usize = 1 << 20;

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone)]
pub struct SparkplugIngestOptions {
    /// Broker host.
    pub host: String,
    /// Broker port.
    pub port: u16,
    /// MQTT protocol version.
    pub version: Version,
    /// TLS settings, or `None` for plain TCP.
    pub tls: Option<TlsSettings>,
    /// Client id.
    pub client_id: String,
    /// User name.
    pub username: Option<String>,
    /// Password, already resolved.
    pub password: Option<Password>,
    /// Sparkplug group id.
    pub group_id: String,
    /// Sparkplug edge node id.
    pub edge_node_id: String,
    /// Longest wait for the broker to accept the connection.
    pub timeout: Duration,
}

struct Router {
    node: Node,
    tx: PushSender,
}

#[derive(Default)]
struct Shared {
    router: Mutex<Option<Router>>,
    /// The broker link ended.
    lost: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Session {
    publisher: RumqttPublisher,
    task: JoinHandle<()>,
}

/// The Sparkplug B ingest connector.
pub struct SparkplugIngestConnector {
    options: SparkplugIngestOptions,
    shared: Arc<Shared>,
    session: Option<Session>,
}

impl std::fmt::Debug for SparkplugIngestConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SparkplugIngestConnector")
            .field("host", &self.options.host)
            .field("connected", &self.session.is_some())
            .finish_non_exhaustive()
    }
}

fn key(address: &str) -> Option<Key> {
    let (device, metric) = match address.split_once('|') {
        Some((device, metric)) => (Some(device), metric),
        None => (None, address),
    };
    let device_ok = device.is_none_or(|d| !d.is_empty() && !d.contains(['/', '+', '#']));
    (device_ok && !metric.is_empty()).then(|| (device.map(str::to_owned), metric.to_owned()))
}

fn level_ok(id: &str) -> bool {
    !id.is_empty() && !id.contains(['/', '+', '#', '\0'])
}

impl SparkplugIngestConnector {
    /// Builds the connector and checks the ids and every point.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the problem.
    pub fn new(
        options: SparkplugIngestOptions,
        points: &[PointSpec],
    ) -> Result<Self, ConnectorError> {
        if !level_ok(&options.group_id) || !level_ok(&options.edge_node_id) {
            return Err(ConnectorError::Config(
                "group_id and edge_node_id must be single topic levels".into(),
            ));
        }
        if let Some(p) = points.iter().find(|p| key(&p.address).is_none()) {
            return Err(ConnectorError::Config(format!(
                "point '{}': the address is 'metric' or 'device|metric'",
                p.id
            )));
        }
        Ok(Self {
            options,
            shared: Arc::default(),
            session: None,
        })
    }
}

impl Shared {
    /// `spBv1.0/{group}/{type}/{node}[/{device}]`, already filtered by the subscription.
    fn on_message(&self, options: &SparkplugIngestOptions, topic: &str, payload: &[u8]) {
        let mut levels = topic.split('/');
        let (Some("spBv1.0"), Some(group), Some(kind), Some(node)) =
            (levels.next(), levels.next(), levels.next(), levels.next())
        else {
            return;
        };
        let device = levels.next();
        if group != options.group_id
            || node != options.edge_node_id
            || levels.next().is_some()
            || payload.len() > MAX_PAYLOAD
        {
            return;
        }
        if !metrics_within(payload) {
            return;
        }
        let Ok(payload) = Payload::from_bytes(payload) else {
            return;
        };
        let mut router = lock(&self.router);
        let Some(router) = router.as_mut() else {
            return;
        };
        for (index, reading) in router.node.take(kind, device, &payload) {
            router.tx.send(index, reading);
        }
    }

    fn on_lost(&self, reason: String) {
        self.lost.store(true, Ordering::SeqCst);
        if let Some(r) = lock(&self.router).take() {
            r.tx.close(ConnectorError::Connect(reason));
        }
    }
}

impl Connector for SparkplugIngestConnector {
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
            payload_kind: PayloadKind::Binary,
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
        let (shared, options) = (self.shared.clone(), self.options.clone());
        let task = tokio::spawn(async move {
            loop {
                match events.next().await {
                    LinkEvent::Message { topic, payload } => {
                        shared.on_message(&options, &topic, &payload);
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
    }

    async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
        if self.session.as_ref().is_none_or(|s| s.task.is_finished()) {
            return Err(ConnectorError::Connect("not connected".into()));
        }
        let router = lock(&self.shared.router);
        Ok(points
            .iter()
            .map(|p| {
                router
                    .as_ref()
                    .zip(key(&p.address))
                    .and_then(|(r, key)| r.node.last(&key, &p.data_type))
                    // Nothing was born yet.
                    .unwrap_or_else(|| Reading::bad(QualityReason::Stale))
            })
            .collect())
    }

    async fn subscribe(&self, points: &[PointSpec]) -> Result<Subscription, ConnectorError> {
        let Some(session) = self.session.as_ref().filter(|s| !s.task.is_finished()) else {
            return Err(ConnectorError::Connect("not connected".into()));
        };
        let (tx, subscription) = push::channel(points.len());
        let wanted = points
            .iter()
            .filter_map(|p| {
                Some(Point {
                    key: key(&p.address)?,
                    ty: p.data_type.clone(),
                })
            })
            .collect();
        *lock(&self.shared.router) = Some(Router {
            node: Node::new(wanted),
            tx,
        });
        let SparkplugIngestOptions {
            group_id: group,
            edge_node_id: node,
            ..
        } = &self.options;
        let mut filters = HashSet::new();
        for kind in ["NBIRTH", "NDATA", "NDEATH"] {
            filters.insert(format!("spBv1.0/{group}/{kind}/{node}"));
        }
        for kind in ["DBIRTH", "DDATA", "DDEATH"] {
            filters.insert(format!("spBv1.0/{group}/{kind}/{node}/+"));
        }
        for filter in &filters {
            session
                .publisher
                .subscribe(filter, 1)
                .await
                .map_err(|e| ConnectorError::Connect(e.to_string()))?;
        }
        if self.shared.lost.load(Ordering::SeqCst) {
            *lock(&self.shared.router) = None;
            return Err(ConnectorError::Connect(
                "the broker connection ended".into(),
            ));
        }
        Ok(subscription)
    }
}

/// An empty metric takes two bytes on the wire and much more once decoded.
const MAX_METRICS: usize = 50_000;

/// Counts the metrics of a payload without decoding it. Damage is left to the decoder.
fn metrics_within(mut data: &[u8]) -> bool {
    fn varint(data: &mut &[u8]) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let (&byte, rest) = data.split_first()?;
            *data = rest;
            value |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Some(value);
            }
        }
        None
    }
    let mut metrics = 0;
    while let Some(tag) = varint(&mut data) {
        if tag >> 3 == 2 {
            metrics += 1;
            if metrics > MAX_METRICS {
                return false;
            }
        }
        let skip = match tag & 7 {
            0 => varint(&mut data).map(|_| 0),
            1 => Some(8),
            2 => varint(&mut data).and_then(|n| usize::try_from(n).ok()),
            5 => Some(4),
            _ => None,
        };
        let Some(rest) = skip.and_then(|n| data.get(n..)) else {
            break;
        };
        data = rest;
    }
    true
}

#[cfg(test)]
mod limit_tests {
    use super::{MAX_METRICS, metrics_within};

    #[test]
    fn a_payload_of_very_many_metrics_is_not_decoded() {
        // Field 2 with no content: two bytes a metric.
        let empty = [0x12, 0x00];
        assert!(metrics_within(&empty.repeat(MAX_METRICS)));
        assert!(!metrics_within(&empty.repeat(MAX_METRICS + 1)));
        // A timestamp and a sequence number are not metrics; damage is left to the decoder.
        assert!(metrics_within(&[0x08, 0x96, 0x01, 0x18, 0x01]));
        assert!(metrics_within(&[0x12, 0xff]));
    }
}
