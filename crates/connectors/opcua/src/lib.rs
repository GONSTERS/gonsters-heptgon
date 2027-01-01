//! OPC UA client connector: Read and Browse (and, in `subscribe`, monitored items). Read-only.
//!
//! Requirements: FR-C06 (see `docs/PRD.md`), FR-C05 (quality from the status code), FR-M07.
//! Library: `async-opcua` client crates (ADR-0017). The only service calls this crate makes are
//! session and secure channel setup, Read, Browse, CreateSubscription, CreateMonitoredItems and
//! Publish (done by the library) and DeleteSubscriptions; there is no Write and no Call (a test
//! greps the source for them).
//!
//! Addresses are node ids in the standard text form: `ns=2;s=Temp`, `ns=2;i=1234`, `i=2258`.
//!
//! **Fidelity:** tested against one test server (`asyncua`). Interoperability with other vendors'
//! servers is not shown (`docs/connectors/opcua.md`).

mod alarms;
mod convert;
mod trust;

use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use heptgon_connector_sdk::push::{self, Subscription};
use heptgon_connector_sdk::{
    BrowseNode, Capabilities, Connector, ConnectorError, Identity, PointSpec, Reading,
};
use heptgon_core::quality::QualityReason;
use heptgon_core::value::DataType;
use opcua::client::{ClientBuilder, DataChangeCallback, EventCallback, IdentityToken, Session};
use opcua::crypto::{PrivateKey, SecurityPolicy, X509};
use opcua::types::{
    AttributeId, BrowseDescription, BrowseDirection, MessageSecurityMode,
    MonitoredItemCreateRequest, MonitoringMode, MonitoringParameters, NodeClass, NodeClassMask,
    NodeId, ObjectId, ReadValueId, ReferenceTypeId, TimestampsToReturn, UserTokenPolicy,
    UserTokenType,
};
use tokio::task::JoinHandle;

pub use trust::Secret;

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Message security policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// No security.
    None,
    /// `Basic256Sha256`.
    Basic256Sha256,
    /// `Aes128_Sha256_RsaOaep`.
    Aes128Sha256RsaOaep,
    /// `Aes256_Sha256_RsaPss`.
    Aes256Sha256RsaPss,
}

/// Message security mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// No signing, no encryption.
    None,
    /// Signed.
    Sign,
    /// Signed and encrypted.
    SignAndEncrypt,
}

/// Which alarms and events are taken from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alarms {
    /// The object whose events are taken, usually the server (`i=2253`).
    pub node: String,
    /// Events below this severity are left out.
    pub min_severity: u16,
}

/// How the session logs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Auth {
    /// No credentials.
    Anonymous,
    /// User name and password (only over a secure channel).
    User {
        /// The user name.
        username: String,
        /// The password, already resolved.
        password: Secret,
    },
    /// The client certificate is the identity.
    Certificate,
}

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone)]
pub struct OpcUaOptions {
    /// Endpoint URL, `opc.tcp://host:port/path`.
    pub endpoint: String,
    /// Security policy.
    pub policy: Policy,
    /// Security mode. `None` goes with policy `None` and the reverse.
    pub mode: Mode,
    /// Login.
    pub auth: Auth,
    /// Application URI of this client; the client certificate must carry it.
    pub application_uri: String,
    /// Client certificate (PEM or DER bytes).
    pub client_certificate: Option<Vec<u8>>,
    /// Client private key (unencrypted PEM bytes).
    pub private_key: Option<Secret>,
    /// Certificates the server's certificate must match (PEM or DER bytes each).
    pub trusted_certificates: Vec<Vec<u8>>,
    /// Longest wait for the connection and for one request.
    pub timeout: Duration,
    /// Sampling interval of monitored items, in milliseconds.
    pub sampling_ms: u32,
    /// Publishing interval of the subscription, in milliseconds.
    pub publishing_ms: u32,
    /// Queue size of a monitored item.
    pub queue_size: u32,
    /// Events taken from the server, `None` for none.
    pub alarms: Option<Alarms>,
}

struct Live {
    session: Arc<Session>,
    event_loop: JoinHandle<opcua::types::StatusCode>,
    /// Aborts the library's event loop task, which `event_loop` only waits for.
    inner: tokio::task::AbortHandle,
    /// Turns `true` when the event loop has ended (session lost, refused, or disconnected).
    ended: tokio::sync::watch::Receiver<bool>,
    /// `disconnect` was asked for already.
    closed: bool,
}

/// Longest wait for the server to close a session.
const CLOSE_LIMIT: Duration = Duration::from_secs(2);

/// A connector that is dropped while connected, as when the caller of a test goes away, must not
/// leave its session running. It is closed in the background if a runtime is there to do it, else
/// only the tasks are stopped.
impl Drop for Live {
    fn drop(&mut self) {
        let tasks = [self.inner.clone(), self.event_loop.abort_handle()];
        let stop = move || tasks.iter().for_each(tokio::task::AbortHandle::abort);
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) if !self.closed && !self.event_loop.is_finished() => {
                let session = self.session.clone();
                runtime.spawn(async move {
                    let _ = tokio::time::timeout(CLOSE_LIMIT, session.disconnect()).await;
                    stop();
                });
            }
            _ => stop(),
        }
    }
}

/// Stops the library's event loop unless it is kept: a `connect` that fails or is given up half
/// way must not leave a session to the server behind.
struct StopUnlessKept(Option<tokio::task::AbortHandle>);

impl Drop for StopUnlessKept {
    fn drop(&mut self) {
        if let Some(task) = &self.0 {
            task.abort();
        }
    }
}

/// The OPC UA connector.
pub struct OpcUaConnector {
    options: OpcUaOptions,
    nodes: Vec<(String, NodeId)>,
    live: Option<Live>,
}

impl std::fmt::Debug for OpcUaConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpcUaConnector")
            .field("endpoint", &self.options.endpoint)
            .field("connected", &self.live.is_some())
            .finish_non_exhaustive()
    }
}

fn node_id(address: &str) -> Result<NodeId, String> {
    NodeId::from_str(address).map_err(|_| {
        format!("'{address}' is not a node id; expected ns=2;s=Name or ns=2;i=1234 or i=2258")
    })
}

impl OpcUaConnector {
    /// Builds the connector and checks the settings and every point address.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the problem.
    pub fn new(options: OpcUaOptions, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        let cfg = |m: String| ConnectorError::Config(m);
        if !options.endpoint.starts_with("opc.tcp://") {
            return Err(cfg("endpoint must start with opc.tcp://".into()));
        }
        if (options.policy == Policy::None) != (options.mode == Mode::None) {
            return Err(cfg(
                "security policy none and security mode none go together".into(),
            ));
        }
        if matches!(options.auth, Auth::User { .. }) && options.mode == Mode::None {
            return Err(cfg(
                "a user name and password are not sent over an unsecured channel: choose a security policy and mode".into(),
            ));
        }
        let identity_needed = options.mode != Mode::None || options.auth == Auth::Certificate;
        if identity_needed {
            let cert = options
                .client_certificate
                .as_deref()
                .ok_or_else(|| cfg("client_certificate is required".into()))?;
            trust::parse_certificate(cert).map_err(|e| cfg(format!("client_certificate: {e}")))?;
            let key = options
                .private_key
                .as_ref()
                .ok_or_else(|| cfg("private_key is required".into()))?;
            trust::parse_private_key(key.expose()).map_err(|e| cfg(format!("private_key: {e}")))?;
            if options.trusted_certificates.is_empty() {
                return Err(cfg("trust_store holds no certificate: the server certificate must be trusted explicitly".into()));
            }
            for (i, c) in options.trusted_certificates.iter().enumerate() {
                trust::parse_certificate(c)
                    .map_err(|e| cfg(format!("trust_store entry {}: {e}", i + 1)))?;
            }
        }
        let mut nodes = Vec::new();
        for p in points {
            let id = node_id(&p.address).map_err(|m| cfg(format!("point '{}': {m}", p.id)))?;
            nodes.push((p.address.clone(), id));
        }
        if let Some(alarms) = &options.alarms {
            node_id(&alarms.node).map_err(|m| cfg(format!("alarms.node: {m}")))?;
        }
        Ok(Self {
            options,
            nodes,
            live: None,
        })
    }

    /// A second subscription, for the events of one object. A server that refuses it is logged;
    /// the values are still read.
    async fn subscribe_alarms(
        &self,
        session: &Session,
        wanted: &Alarms,
        tx: push::PushSender,
    ) -> Result<(), ConnectorError> {
        let o = &self.options;
        let node = node_id(&wanted.node).map_err(ConnectorError::Config)?;
        let min_severity = wanted.min_severity;
        let id = tokio::time::timeout(
            o.timeout,
            session.create_subscription(
                Duration::from_millis(u64::from(o.publishing_ms)),
                60,
                10,
                0,
                0,
                true,
                EventCallback::new(move |fields, _| {
                    static DROPPED: AtomicU64 = AtomicU64::new(0);
                    let event = fields.and_then(|f| alarms::alarm(&f, min_severity));
                    if let Some(event) = event
                        && !tx.alarm(event)
                    {
                        // A server can cause any number of these: log 1, 2, 4, 8 ...
                        let dropped = DROPPED.fetch_add(1, Ordering::Relaxed) + 1;
                        if dropped.is_power_of_two() {
                            tracing::warn!(
                                dropped,
                                "too many events at once: the oldest are dropped"
                            );
                        }
                    }
                }),
            ),
        )
        .await
        .map_err(|_| ConnectorError::Timeout("create event subscription".into()))?
        .map_err(|e| convert::error(e.status(), "create event subscription"))?;
        let item = MonitoredItemCreateRequest {
            item_to_monitor: ReadValueId {
                node_id: node,
                attribute_id: AttributeId::EventNotifier as u32,
                ..ReadValueId::default()
            },
            monitoring_mode: MonitoringMode::Reporting,
            requested_parameters: MonitoringParameters {
                client_handle: 1,
                sampling_interval: 0.0,
                filter: opcua::types::ExtensionObject::from_message(alarms::filter()),
                queue_size: 1000,
                discard_oldest: true,
            },
        };
        let created = tokio::time::timeout(
            o.timeout,
            session.create_monitored_items(id, TimestampsToReturn::Neither, vec![item]),
        )
        .await
        .map_err(|_| ConnectorError::Timeout("create event item".into()))?
        .map_err(|e| convert::error(e.status(), "create event item"))?;
        if let Some(refused) = created.iter().find(|c| c.result.status_code.is_bad()) {
            tracing::error!(
                node = %wanted.node,
                status = %refused.result.status_code,
                "the server refuses to report events of this object"
            );
        }
        Ok(())
    }

    fn lookup(&self, address: &str) -> Option<NodeId> {
        self.nodes
            .iter()
            .find(|(a, _)| a == address)
            .map(|(_, n)| n.clone())
            .or_else(|| node_id(address).ok())
    }

    fn session(&self) -> Result<&Arc<Session>, ConnectorError> {
        match &self.live {
            Some(l) if !l.event_loop.is_finished() => Ok(&l.session),
            _ => Err(ConnectorError::Connect("not connected".into())),
        }
    }
}

/// Levels of a browse, one request each.
const MAX_DEPTH: u32 = 6;

/// What a browse has left for the types: `heptgond` gives all of it `MAX_DEPTH` timeouts.
fn types_budget(timeout: Duration, spent: Duration) -> Duration {
    // A tenth of one timeout stays free, so that the answer arrives before that limit.
    (timeout * MAX_DEPTH - timeout / 10)
        .saturating_sub(spent)
        .min(timeout)
}

/// Fills in the data types of the browsed variables, until a request fails.
async fn read_types(session: &Session, ids: &[NodeId], found: &mut [BrowseNode]) {
    /// Nodes in one Read request, two attributes each.
    const PER_READ: usize = 100;
    for (ids, nodes) in ids.chunks(PER_READ).zip(found.chunks_mut(PER_READ)) {
        let items: Vec<ReadValueId> = ids
            .iter()
            .flat_map(|id| {
                [AttributeId::DataType, AttributeId::ValueRank].map(|attribute| ReadValueId {
                    node_id: id.clone(),
                    attribute_id: attribute as u32,
                    ..ReadValueId::default()
                })
            })
            .collect();
        let Ok(values) = session.read(&items, TimestampsToReturn::Neither, 0.0).await else {
            return;
        };
        for (node, pair) in nodes.iter_mut().zip(values.as_chunks::<2>().0) {
            node.data_type = convert::data_type(&pair[0], &pair[1]);
        }
    }
}

fn token_policy(id: &str, token_type: UserTokenType) -> UserTokenPolicy {
    UserTokenPolicy {
        policy_id: id.into(),
        token_type,
        issued_token_type: opcua::types::UAString::null(),
        issuer_endpoint_url: opcua::types::UAString::null(),
        security_policy_uri: opcua::types::UAString::null(),
    }
}

fn policy_str(p: Policy) -> &'static str {
    match p {
        Policy::None => SecurityPolicy::None.to_str(),
        Policy::Basic256Sha256 => SecurityPolicy::Basic256Sha256.to_str(),
        Policy::Aes128Sha256RsaOaep => SecurityPolicy::Aes128Sha256RsaOaep.to_str(),
        Policy::Aes256Sha256RsaPss => SecurityPolicy::Aes256Sha256RsaPss.to_str(),
    }
}

impl Connector for OpcUaConnector {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            browse: true,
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
            ],
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        self.disconnect().await;
        let o = &self.options;
        let mut builder = ClientBuilder::new()
            .application_name("Heptgon")
            .application_uri(o.application_uri.clone())
            .product_uri("urn:heptgon")
            .create_sample_keypair(false)
            .trust_server_certs(false)
            // The supervisor owns reconnects (backoff, bad quality while down, FR-C02/FR-C05).
            .session_retry_limit(0)
            .request_timeout(o.timeout);
        let mut identity = IdentityToken::Anonymous;
        if let (Some(cert), Some(key)) = (&o.client_certificate, &o.private_key) {
            let cert: X509 = trust::parse_certificate(cert).map_err(ConnectorError::Config)?;
            let key: PrivateKey =
                trust::parse_private_key(key.expose()).map_err(ConnectorError::Config)?;
            let trusted: Vec<X509> = o
                .trusted_certificates
                .iter()
                .map(|c| trust::parse_certificate(c))
                .collect::<Result<_, _>>()
                .map_err(ConnectorError::Config)?;
            builder = builder
                .application_certificate(cert.clone(), key.clone())
                .certificate_validator(trust::Pinned::new(&trusted));
            match &o.auth {
                Auth::Certificate => identity = IdentityToken::new_x509(cert, key),
                Auth::User { username, password } => {
                    identity = IdentityToken::new_user_name(
                        username.clone(),
                        String::from_utf8_lossy(password.expose()).into_owned(),
                    );
                }
                Auth::Anonymous => {}
            }
        }
        let mut client = builder
            .client()
            .map_err(|e| ConnectorError::Config(format!("client settings: {}", e.join("; "))))?;
        let mode = match o.mode {
            Mode::None => MessageSecurityMode::None,
            Mode::Sign => MessageSecurityMode::Sign,
            Mode::SignAndEncrypt => MessageSecurityMode::SignAndEncrypt,
        };
        let token_policy = match &o.auth {
            Auth::Anonymous => UserTokenPolicy::anonymous(),
            Auth::User { .. } => token_policy("username", UserTokenType::UserName),
            Auth::Certificate => token_policy("certificate", UserTokenType::Certificate),
        };
        let endpoint = (
            o.endpoint.as_str(),
            policy_str(o.policy),
            mode,
            token_policy,
        );
        let (session, event_loop) = tokio::time::timeout(
            o.timeout,
            client.connect_to_matching_endpoint(endpoint, identity),
        )
        .await
        .map_err(|_| ConnectorError::Timeout("endpoint discovery".into()))?
        .map_err(|e| convert::error(e.status(), "connect"))?;
        let inner = event_loop.spawn();
        let inner_abort = inner.abort_handle();
        let mut unfinished = StopUnlessKept(Some(inner_abort.clone()));
        let (ended_tx, ended) = tokio::sync::watch::channel(false);
        let handle = tokio::spawn(async move {
            let code = inner
                .await
                .unwrap_or(opcua::types::StatusCode::BadInternalError);
            let _ = ended_tx.send(true);
            code
        });
        let connected = tokio::time::timeout(o.timeout, session.wait_for_connection()).await;
        if connected != Ok(true) {
            // The event loop ends with the reason (untrusted certificate, refused login, ...).
            let status = match tokio::time::timeout(Duration::from_millis(500), handle).await {
                Ok(Ok(code)) => Some(code),
                _ => None,
            };
            return Err(match status {
                Some(code) => convert::error(code, "session"),
                None => ConnectorError::Timeout("the server did not accept the session".into()),
            });
        }
        unfinished.0 = None;
        self.live = Some(Live {
            session,
            event_loop: handle,
            inner: inner_abort,
            ended,
            closed: false,
        });
        Ok(())
    }

    async fn disconnect(&mut self) {
        if let Some(mut live) = self.live.take() {
            // Set first: a caller who gives up here must not start a second close.
            live.closed = true;
            let _ = tokio::time::timeout(CLOSE_LIMIT, live.session.disconnect()).await;
        }
    }

    async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
        let session = self.session()?;
        let mut out: Vec<Option<Reading>> = vec![None; points.len()];
        let mut items = Vec::new();
        let mut index = Vec::new();
        for (i, p) in points.iter().enumerate() {
            match self.lookup(&p.address) {
                Some(id) => {
                    items.push(ReadValueId::new_value(id));
                    index.push(i);
                }
                None => out[i] = Some(Reading::bad(QualityReason::ConfigError)),
            }
        }
        if !items.is_empty() {
            let values = tokio::time::timeout(
                self.options.timeout,
                session.read(&items, TimestampsToReturn::Both, 0.0),
            )
            .await
            .map_err(|_| ConnectorError::Timeout("read".into()))?
            .map_err(|e| convert::error(e.status(), "read"))?;
            if values.len() != index.len() {
                return Err(ConnectorError::Protocol(
                    "the server returned a wrong number of values".into(),
                ));
            }
            for (i, dv) in index.into_iter().zip(values) {
                out[i] = Some(convert::reading(&dv));
            }
        }
        Ok(out
            .into_iter()
            .map(|r| r.unwrap_or_else(|| Reading::bad(QualityReason::Unknown)))
            .collect())
    }

    async fn subscribe(&self, points: &[PointSpec]) -> Result<Subscription, ConnectorError> {
        let session = self.session()?.clone();
        let mut ended = match &self.live {
            Some(l) => l.ended.clone(),
            None => return Err(ConnectorError::Connect("not connected".into())),
        };
        let (tx, subscription) = push::channel(points.len());
        let callback_tx = tx.clone();
        let o = &self.options;
        let id = tokio::time::timeout(
            o.timeout,
            session.create_subscription(
                Duration::from_millis(u64::from(o.publishing_ms)),
                60,
                10,
                0,
                0,
                true,
                DataChangeCallback::new(move |value, item| {
                    // The client handle is the point index + 1.
                    if let Some(index) = usize::try_from(item.client_handle())
                        .ok()
                        .and_then(|h| h.checked_sub(1))
                    {
                        callback_tx.send(index, convert::reading(&value));
                    }
                }),
            ),
        )
        .await
        .map_err(|_| ConnectorError::Timeout("create subscription".into()))?
        .map_err(|e| convert::error(e.status(), "create subscription"))?;
        let mut items = Vec::new();
        let mut unusable = Vec::new();
        for (i, p) in points.iter().enumerate() {
            match self.lookup(&p.address) {
                Some(node) => items.push(MonitoredItemCreateRequest {
                    item_to_monitor: ReadValueId::new_value(node),
                    monitoring_mode: MonitoringMode::Reporting,
                    requested_parameters: MonitoringParameters {
                        client_handle: u32::try_from(i + 1).unwrap_or(u32::MAX),
                        sampling_interval: f64::from(o.sampling_ms),
                        filter: opcua::types::ExtensionObject::null(),
                        queue_size: o.queue_size,
                        discard_oldest: true,
                    },
                }),
                None => unusable.push(i),
            }
        }
        for i in unusable {
            tx.send(i, Reading::bad(QualityReason::ConfigError));
        }
        if !items.is_empty() {
            let created = tokio::time::timeout(
                o.timeout,
                session.create_monitored_items(id, TimestampsToReturn::Both, items),
            )
            .await
            .map_err(|_| ConnectorError::Timeout("create monitored items".into()))?
            .map_err(|e| convert::error(e.status(), "create monitored items"))?;
            for c in created {
                // An item the server refused (unknown node, no access) reads as bad, not as a failed call.
                if c.result.status_code.is_bad()
                    && let Some(i) = usize::try_from(c.requested_parameters.client_handle)
                        .ok()
                        .and_then(|h| h.checked_sub(1))
                {
                    tx.send(i, Reading::bad(QualityReason::SourceReported));
                }
            }
        }
        if let Some(wanted) = &o.alarms {
            self.subscribe_alarms(&session, wanted, tx.clone()).await?;
        }
        // When the session ends the supervisor learns it from the subscription and reconnects.
        tokio::spawn(async move {
            while !*ended.borrow_and_update() {
                if ended.changed().await.is_err() {
                    break;
                }
            }
            tx.close(ConnectorError::Connect("the session ended".into()));
        });
        Ok(subscription)
    }

    async fn identify(&mut self) -> Result<Identity, ConnectorError> {
        let session = self.session()?;
        // BuildInfo of the server: manufacturer, product name, software version.
        let items: Vec<ReadValueId> = [2263u32, 2261, 2264]
            .iter()
            .map(|id| ReadValueId::new_value(NodeId::new(0, *id)))
            .collect();
        let values = tokio::time::timeout(
            self.options.timeout,
            session.read(&items, TimestampsToReturn::Neither, 0.0),
        )
        .await
        .map_err(|_| ConnectorError::Timeout("read".into()))?
        .map_err(|e| convert::error(e.status(), "read"))?;
        let text = |i: usize| match values.get(i).and_then(|v| v.value.as_ref()) {
            Some(opcua::types::Variant::String(s)) => s
                .value()
                .as_ref()
                .and_then(|s| Identity::text(s.as_bytes())),
            _ => None,
        };
        Ok(Identity {
            vendor: text(0),
            model: text(1),
            firmware: text(2),
            ..Identity::default()
        })
    }

    async fn browse(&mut self) -> Result<Vec<BrowseNode>, ConnectorError> {
        const MAX_NODES: usize = 2000;
        let started = tokio::time::Instant::now();
        let session = self.session()?.clone();
        let mut found = Vec::new();
        let mut ids = Vec::new();
        let mut level = vec![NodeId::from(ObjectId::ObjectsFolder)];
        for _ in 0..MAX_DEPTH {
            if level.is_empty() || found.len() >= MAX_NODES {
                break;
            }
            let descriptions: Vec<BrowseDescription> = level
                .iter()
                .map(|n| BrowseDescription {
                    node_id: n.clone(),
                    browse_direction: BrowseDirection::Forward,
                    reference_type_id: ReferenceTypeId::HierarchicalReferences.into(),
                    include_subtypes: true,
                    node_class_mask: NodeClassMask::OBJECT.bits() | NodeClassMask::VARIABLE.bits(),
                    result_mask: 0x3F,
                })
                .collect();
            let results =
                tokio::time::timeout(self.options.timeout, session.browse(&descriptions, 0, None))
                    .await
                    .map_err(|_| ConnectorError::Timeout("browse".into()))?
                    .map_err(|e| convert::error(e.status(), "browse"))?;
            let mut next = Vec::new();
            for r in results {
                for reference in r.references.into_iter().flatten() {
                    let id = reference.node_id.node_id;
                    match reference.node_class {
                        NodeClass::Variable => {
                            found.push(BrowseNode {
                                address: id.to_string(),
                                name: reference.browse_name.name.to_string(),
                                data_type: None,
                            });
                            ids.push(id);
                        }
                        NodeClass::Object => next.push(id),
                        _ => {}
                    }
                }
            }
            level = next;
        }
        found.truncate(MAX_NODES);
        // The types are a help only: what cannot be read in time stays empty.
        let budget = types_budget(self.options.timeout, started.elapsed());
        let _ = tokio::time::timeout(budget, read_types(&session, &ids, &mut found)).await;
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use opcua::types::EndpointDescription;
    use tokio::io::AsyncReadExt as _;

    use super::*;

    #[test]
    fn crate_name_is_set() {
        assert_eq!(CRATE_NAME, "heptgon-connector-opcua");
    }

    #[test]
    fn node_ids_parse_or_say_why() {
        assert!(node_id("ns=2;s=Temp").is_ok());
        assert!(node_id("ns=2;i=1234").is_ok());
        assert!(node_id("i=2258").is_ok());
        assert!(node_id("Temp").unwrap_err().contains("not a node id"));
    }

    #[test]
    fn the_type_read_gets_only_what_the_browse_has_left() {
        let s = Duration::from_secs;
        assert_eq!(types_budget(s(10), s(1)), s(10));
        assert_eq!(types_budget(s(10), s(55)), s(4));
        assert_eq!(types_budget(s(10), s(60)), s(0));
    }

    #[tokio::test]
    async fn a_dropped_connection_closes_its_socket() {
        // A server that takes the connection and says nothing.
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("opc.tcp://{}/", server.local_addr().unwrap());
        let mut client = ClientBuilder::new()
            .application_name("t")
            .application_uri("urn:t")
            .client()
            .unwrap();
        let (session, event_loop) = client
            .connect_to_endpoint_directly(
                EndpointDescription::from(url.as_str()),
                IdentityToken::Anonymous,
            )
            .unwrap();
        let inner = event_loop.spawn();
        let inner_abort = inner.abort_handle();
        let (_ended_tx, ended) = tokio::sync::watch::channel(false);
        let live = Live {
            session,
            inner: inner_abort,
            event_loop: tokio::spawn(async move { inner.await.unwrap() }),
            ended,
            closed: false,
        };
        let (mut socket, _) = server.accept().await.unwrap();

        drop(live);
        let mut sent = Vec::new();
        let closed = socket.read_to_end(&mut sent);
        tokio::time::timeout(Duration::from_secs(5), closed)
            .await
            .unwrap()
            .unwrap();
    }
}
