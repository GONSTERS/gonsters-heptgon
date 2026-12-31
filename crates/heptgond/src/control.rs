//! What the management API asks of the daemon: readiness, the running config, a read-only
//! test read and reload (ADR-0012).

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use heptgon_api::{
    AlarmPage, ApiError, BrowseEntry, BrowseResult, Check, ConfigCheck, ConnectionValues,
    DiagnosticReport, EventPage, IdentityResult, MAX_TEST_READ_POINTS, PointValue, QualityReport,
    Readiness, ReloadResult, Report, SecretList, StatusSource, TestReadResult, TestReading,
    ValuesQuery,
};
use heptgon_config::Config;
use heptgon_config::model::{
    ConnectionConfig, FsyncPolicy, ModbusTransport, NodeConfig, OverflowPolicy,
};
use heptgon_config::secret::Secret;
use heptgon_connector_sdk::{BrowseNode, Connector, ConnectorError, PointSpec, Reading};
use heptgon_core::epoch::Epoch;
use heptgon_core::time::UtcTime;
use heptgon_core::topic::Branch;
use heptgon_core::value::{ArrayValue, Value};
use heptgon_sink_json::encode::encode_value;
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot};

use crate::certs;
use crate::connectors::AnyConnector;
use crate::pipeline::{LastReading, Mapper, build_connector, point_specs};
use crate::reload::{Lists, ReloadRequest, prepare_reload, restart_only};
use crate::secrets::Store;
use crate::status::DaemonStatus;

/// Least time between two test reads of one connection.
const TEST_READ_GAP: Duration = Duration::from_secs(1);

/// Longest wait for one step of a test with a draft connection.
const DRAFT_TIMEOUT_CAP: Duration = Duration::from_secs(10);

/// Most nodes of a browse answer.
const MAX_BROWSE_NODES: usize = 10_000;

/// Most characters of a value the values list shows.
const MAX_VALUE_CHARS: usize = 256;

/// The daemon side of the API.
pub(crate) struct Backend {
    pub(crate) status: Arc<DaemonStatus>,
    config: Mutex<Arc<Config>>,
    reloads: mpsc::Sender<ReloadRequest>,
    reload_busy: Arc<AtomicBool>,
    last_test_read: Mutex<HashMap<String, Instant>>,
    /// Set while a draft is tested: one at a time.
    draft_busy: Arc<AtomicBool>,
    /// One flag for each saved connection that a test or a browse uses.
    saved_busy: Mutex<HashMap<String, Arc<AtomicBool>>>,
    mapper: Arc<Mutex<Mapper>>,
    state_dir: PathBuf,
    secrets: Store,
    /// When the daemon started, for what is counted since then.
    since: String,
}

/// Clears the busy flag of a reload or a draft test when the request ends, however it ends.
struct BusyGuard(Arc<AtomicBool>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Backend {
    pub(crate) fn new(
        status: Arc<DaemonStatus>,
        config: Arc<Config>,
        reloads: mpsc::Sender<ReloadRequest>,
        mapper: Arc<Mutex<Mapper>>,
        state_dir: PathBuf,
    ) -> Self {
        Self {
            status,
            config: Mutex::new(config),
            reloads,
            reload_busy: Arc::new(AtomicBool::new(false)),
            last_test_read: Mutex::new(HashMap::new()),
            draft_busy: Arc::new(AtomicBool::new(false)),
            saved_busy: Mutex::new(HashMap::new()),
            mapper,
            secrets: Store::new(&state_dir),
            state_dir,
            since: heptgon_core::time::UtcTime::now().to_rfc3339_millis(),
        }
    }

    /// Replaces the running config (after a successful reload).
    pub(crate) fn set_config(&self, config: Arc<Config>) {
        if let Ok(mut c) = self.config.lock() {
            *c = config;
        }
    }

    pub(crate) fn running(&self) -> Option<Arc<Config>> {
        self.config.lock().ok().map(|c| Arc::clone(&c))
    }
}

/// Hex SHA-256 of `bytes`.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The config as JSON for `GET /v1/config`. Secrets are references, never values.
pub(crate) fn config_json(config: &Config) -> serde_json::Value {
    let ns = config.namespace();
    let sinks: Vec<serde_json::Value> = config
        .sinks
        .iter()
        .map(|s| {
            let sparkplug = s.sparkplug.as_ref().map(|sp| {
                serde_json::json!({
                    "group_id": sp.group_id,
                    "edge_node_id": sp.edge_node_id,
                    "primary_host_id": sp.primary_host_id,
                    "rebirth_min_interval_s": sp.rebirth_min_interval.as_secs(),
                })
            });
            serde_json::json!({
                "id": s.id.as_str(),
                "type": match s.kind {
                    heptgon_config::model::SinkKind::MqttJson => "mqtt-json",
                    heptgon_config::model::SinkKind::MqttSparkplug => "mqtt-sparkplug",
                    heptgon_config::model::SinkKind::HttpPush => "http-push",
                    heptgon_config::model::SinkKind::InfluxDb => "influxdb",
                    heptgon_config::model::SinkKind::Postgres => "postgresql",
                    heptgon_config::model::SinkKind::Mssql => "mssql",
                    heptgon_config::model::SinkKind::File => "file",
                    heptgon_config::model::SinkKind::Amqp => "amqp",
                    heptgon_config::model::SinkKind::Kafka => "kafka",
                    heptgon_config::model::SinkKind::OpcUaServer => "opcua-server",
                },
                "sparkplug": sparkplug,
                "url": match &s.http {
                    _ if s.file.is_some() => s.file.as_ref().map_or_else(String::new, |f| {
                        match &f.target {
                            heptgon_config::model::FileSinkTarget::Folder(p) => {
                                format!("file://{}", p.display())
                            }
                            heptgon_config::model::FileSinkTarget::S3 { bucket, prefix, .. } => {
                                format!("s3://{bucket}/{prefix}")
                            }
                        }
                    }),
                    _ if s.opcua_server.is_some() => {
                        format!("opc.tcp://{}:{}", s.url.host, s.url.port)
                    }
                    _ if s.amqp.is_some() => format!(
                        "{}://{}:{}",
                        if s.url.tls { "amqps" } else { "amqp" },
                        s.url.host,
                        s.url.port,
                    ),
                    Some(h) => format!(
                        "{}://{}:{}{}",
                        if s.url.tls { "https" } else { "http" },
                        s.url.host,
                        s.url.port,
                        // A query can carry a key: it is not shown.
                        h.path.split('?').next().unwrap_or("/"),
                    ),
                    None if s.database.is_some() => format!(
                        "{}://{}:{}/{}",
                        if s.kind == heptgon_config::model::SinkKind::Mssql {
                            "mssql"
                        } else {
                            "postgresql"
                        },
                        s.url.host,
                        s.url.port,
                        s.database.as_ref().map_or("", |d| d.name.as_str()),
                    ),
                    None if s.kafka.is_some() => format!(
                        "{}://{}:{}",
                        if s.url.tls { "kafkas" } else { "kafka" },
                        s.url.host,
                        s.url.port
                    ),
                    None => format!(
                        "{}://{}:{}",
                        if s.url.tls { "mqtts" } else { "mqtt" },
                        s.url.host,
                        s.url.port
                    ),
                },
                "mqtt_version": match s.mqtt_version {
                    heptgon_config::model::MqttVersion::V311 => "3.1.1",
                    heptgon_config::model::MqttVersion::V5 => "5",
                },
                "qos": s.qos,
                "client_id": s.client_id,
                "username": s.username,
                "password": s.password.as_ref().map(|p| format!("{p:?}")),
                "ca_file": s.ca_file.as_ref().map(|p| p.display().to_string()),
                "client_cert_file": s.client_cert_file.as_ref().map(|p| p.display().to_string()),
                "server_cert_file": s.opcua_server.as_ref().map(|o| o.certificate.display().to_string()),
                "client_key_file": s.client_key_file.as_ref().map(|p| p.display().to_string()),
                "retain": s.retain,
                "retained_refresh": s.retained_refresh,
                "heartbeat_s": s.heartbeat_s,
                "include_source_mapping": s.include_source_mapping,
                "queue": {
                    "dir": s.queue.dir.as_ref().map(|p| p.display().to_string()),
                    "max_bytes": s.queue.max_bytes,
                    "max_age_s": s.queue.max_age.as_secs(),
                    "overflow": match s.queue.overflow {
                        OverflowPolicy::DropOldest => "drop_oldest",
                        OverflowPolicy::DropNewest => "drop_newest",
                    },
                    "fsync": match s.queue.fsync {
                        FsyncPolicy::Always => "always",
                        FsyncPolicy::Interval(_) => "interval",
                        FsyncPolicy::Never => "never",
                    },
                    "fsync_interval_ms": match s.queue.fsync {
                        FsyncPolicy::Interval(d) => Some(d.as_millis()),
                        _ => None,
                    },
                    "inflight": s.queue.inflight,
                    "replay_max_msgs_per_s": s.queue.replay_max_msgs_per_s,
                },
            })
        })
        .collect();
    let connections: Vec<serde_json::Value> = config
        .connections
        .iter()
        .map(|c| {
            serde_json::json!({
                "id": c.id.as_str(),
                "connector": c.connector.as_str(),
                "asset": c.asset.to_string(),
                "interval_ms": c.interval.as_millis(),
                "timeout_ms": c.schedule.timeout.as_millis(),
                "max_inflight": c.schedule.max_inflight,
                "max_reads_per_s": c.schedule.max_reads_per_s,
                "max_batch": c.schedule.max_batch,
                "start_jitter_ms": c.schedule.start_jitter.map(|d| d.as_millis()),
                "points": c.points.iter().map(|p| serde_json::json!({
                    "path": p.path.to_string(),
                    "topic": ns.point_topic(Branch::Data, &c.point_id(p)).ok(),
                    "address": p.address,
                    "type": p.data_type.to_string(),
                    "unit": p.unit,
                    "interval_ms": p.interval.as_millis(),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    serde_json::json!({
        "node": {
            "id": config.node.id.as_str(),
            "enterprise": config.node.enterprise.as_str(),
            "site": config.node.site.as_str(),
            "api": { "bind": config.node.api.bind.to_string() },
        },
        "sinks": sinks,
        "connections": connections,
    })
}

fn quality_name(q: heptgon_core::quality::Quality) -> &'static str {
    q.as_str()
}

fn to_test_reading(point: String, reading: Reading) -> TestReading {
    TestReading {
        point,
        quality: quality_name(reading.quality).to_owned(),
        reason: reading.reason.map(|r| r.as_str().to_owned()),
        value: reading
            .value
            .as_ref()
            .and_then(|v| serde_json::from_str(&encode_value(v)).ok()),
    }
}

/// Enough bytes of JSON text for one character more than the list shows.
const MAX_JSON_BYTES: usize = 4 * (MAX_VALUE_CHARS + 1);

/// Takes the first bytes written to it, then refuses, which stops the serialiser.
struct Prefix(Vec<u8>);

impl std::io::Write for Prefix {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let taken = bytes.len().min(MAX_JSON_BYTES - self.0.len());
        self.0.extend_from_slice(&bytes[..taken]);
        Ok(taken)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The start of a JSON value's text. A long string inside it is still scanned once, not copied.
fn json_prefix(json: &serde_json::Value) -> String {
    let mut out = Prefix(Vec::with_capacity(MAX_JSON_BYTES));
    // An error only says that the prefix is full.
    let _ = serde_json::to_writer(&mut out, json);
    let mut bytes = out.0;
    if let Err(e) = std::str::from_utf8(&bytes) {
        bytes.truncate(e.valid_up_to());
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A copy of `value` that is only as long as the list can show, so that the copy made while the mapper
/// lock is held stays small. One more than shown is kept, so the cut is seen.
fn bounded(value: &Value) -> Option<Value> {
    Some(match value {
        Value::String(s) => Value::String(s.chars().take(MAX_VALUE_CHARS + 1).collect()),
        // Base64 is longer than its input, so this many bytes always fill the list.
        Value::Bytes(b) => Value::Bytes(b[..b.len().min(MAX_VALUE_CHARS)].to_vec()),
        // Carried as text, which is shown as it is.
        Value::Json(j) => Value::String(json_prefix(j)),
        Value::Array(a) => {
            let items = a.items().iter().take(MAX_VALUE_CHARS + 1);
            let items = items.filter_map(bounded).collect();
            // Cannot fail: array items are scalars, and a cut scalar keeps its type.
            Value::Array(ArrayValue::new(a.item_type().clone(), items).ok()?)
        }
        other => other.clone(),
    })
}

/// A copy of `last` with a bounded value.
fn preview(last: &LastReading) -> LastReading {
    LastReading {
        value: last.value.as_ref().and_then(bounded),
        ..*last
    }
}

/// A value as plain text: `encode_value` without the JSON quotes and escapes of text-like values.
fn value_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::DateTime(t) => t.to_rfc3339_millis(),
        // Only base64 and the names of non-finite numbers are quoted here.
        Value::Bytes(_) | Value::F32(_) | Value::F64(_) => {
            encode_value(value).trim_matches('"').to_owned()
        }
        other => encode_value(other),
    }
}

fn point_value(
    point: String,
    topic: String,
    declared: &heptgon_config::model::PointConfig,
    last: Option<LastReading>,
) -> PointValue {
    let time = |t: UtcTime| t.to_rfc3339_millis();
    let mut value = last.as_ref().and_then(|l| l.value.as_ref()).map(value_text);
    let cut = value
        .as_ref()
        .and_then(|v| v.char_indices().nth(MAX_VALUE_CHARS));
    if let (Some(v), Some((end, _))) = (&mut value, cut) {
        v.truncate(end);
    }
    PointValue {
        point,
        topic,
        address: declared.address.clone(),
        data_type: declared.data_type.to_string(),
        unit: declared.unit.clone(),
        value,
        truncated: cut.is_some(),
        value_ts: last.as_ref().and_then(|l| l.value_ts).map(time),
        source_ts: last.as_ref().and_then(|l| l.source_ts).map(time),
        quality: last.as_ref().map(|l| quality_name(l.quality).to_owned()),
        reason: last
            .as_ref()
            .and_then(|l| l.reason)
            .map(|r| r.as_str().to_owned()),
        read_ts: last.as_ref().map(|l| time(l.read_ts)),
    }
}

/// The indices of the points to test-read: the named ones, else the first ones.
fn select(conn: &ConnectionConfig, points: &[String]) -> Result<Vec<usize>, ApiError> {
    if points.is_empty() {
        // Derived points come last and are not read from the source.
        let read = conn
            .points
            .iter()
            .take_while(|p| p.derived.is_none())
            .count();
        return Ok((0..read.min(MAX_TEST_READ_POINTS)).collect());
    }
    points
        .iter()
        .map(|wanted| {
            conn.points
                .iter()
                .position(|p| p.derived.is_none() && p.path.to_string() == *wanted)
                .ok_or_else(|| {
                    ApiError::new(
                        400,
                        "invalid_request",
                        format!("connection '{}' has no point '{wanted}'", conn.id),
                    )
                })
        })
        .collect()
}

/// `conn` as a temporary connector runs it beside the running one: a broker drops the session of
/// a client id that signs in twice, so MQTT ingest gets an id of its own.
fn apart(node: &NodeConfig, conn: &ConnectionConfig) -> Result<ConnectionConfig, ConnectorError> {
    let mut conn = conn.clone();
    let id = conn.id.to_string();
    let default = format!("heptgon-{}-{id}", node.id);
    let mqtt = conn
        .mqtt
        .as_mut()
        .map(|m| (&mut m.client_id, default.clone()));
    // The defaults are those of `build_connector`.
    let sparkplug = conn
        .sparkplug
        .as_mut()
        .map(|s| (&mut s.client_id, format!("{default}-ingest")));
    for (client_id, default) in mqtt.into_iter().chain(sparkplug) {
        let base = client_id.take().unwrap_or(default);
        let random = Epoch::generate()
            .map_err(|e| ConnectorError::Config(format!("connection '{id}': client id: {e}")))?;
        *client_id = Some(format!("{base}-test-{:08x}", random.as_u64() & 0xffff_ffff));
    }
    Ok(conn)
}

/// A fresh instance: the running connector is not touched.
fn temporary(
    node: &NodeConfig,
    conn: &ConnectionConfig,
    specs: &[PointSpec],
) -> Result<AnyConnector, ConnectorError> {
    build_connector(node, &apart(node, conn)?, specs)
}

fn source_error(what: &str) -> ApiError {
    ApiError::new(502, "source_error", format!("{what} failed"))
}

async fn close(connector: &mut AnyConnector, timeout: Duration) {
    let _ = tokio::time::timeout(timeout, connector.disconnect()).await;
}

async fn open(connector: &mut AnyConnector, timeout: Duration) -> Result<(), ApiError> {
    if let Ok(Ok(())) = tokio::time::timeout(timeout, connector.connect()).await {
        return Ok(());
    }
    close(connector, timeout).await;
    Err(source_error("connect"))
}

async fn read_once(
    conn: &ConnectionConfig,
    mut connector: AnyConnector,
    selected: &[usize],
    specs: &[PointSpec],
) -> Result<TestReadResult, ApiError> {
    let timeout = conn.schedule.timeout;
    open(&mut connector, timeout).await?;
    let read = tokio::time::timeout(timeout, connector.read(specs)).await;
    close(&mut connector, timeout).await;
    let readings = read
        .map_err(|_| source_error("read"))?
        .map_err(|_| source_error("read"))?;
    Ok(TestReadResult {
        connection: conn.id.to_string(),
        results: selected
            .iter()
            .zip(readings)
            .map(|(&i, r)| to_test_reading(conn.points[i].path.to_string(), r))
            .collect(),
    })
}

fn entries(nodes: Vec<BrowseNode>) -> Vec<BrowseEntry> {
    nodes
        .into_iter()
        .take(MAX_BROWSE_NODES)
        .map(|n| BrowseEntry {
            address: n.address,
            name: n.name,
            data_type: n.data_type.map(|t| t.to_string()),
        })
        .collect()
}

/// Browses the source through a temporary connector: read-only, nothing is published.
async fn browse_once(
    conn: &ConnectionConfig,
    mut connector: AnyConnector,
) -> Result<BrowseResult, ApiError> {
    if !connector.capabilities().browse {
        return Err(ApiError::new(
            501,
            "not_supported",
            format!("the {} connector cannot browse", conn.connector.as_str()),
        ));
    }
    let timeout = conn.schedule.timeout;
    open(&mut connector, timeout).await?;
    // A browse walks the tree level by level: allow more than one request's time.
    let found = tokio::time::timeout(timeout * 6, connector.browse()).await;
    close(&mut connector, timeout).await;
    let nodes = found
        .map_err(|_| source_error("browse"))?
        .map_err(|_| source_error("browse"))?;
    Ok(BrowseResult {
        connection: conn.id.to_string(),
        nodes: entries(nodes),
    })
}

/// Asks the source what it is through a temporary connector: read-only, nothing is published.
async fn identify_once(
    conn: &ConnectionConfig,
    mut connector: AnyConnector,
) -> Result<IdentityResult, ApiError> {
    let timeout = conn.schedule.timeout;
    open(&mut connector, timeout).await?;
    // A device may need several requests.
    let found = tokio::time::timeout(timeout * 4, connector.identify()).await;
    close(&mut connector, timeout).await;
    let found = match found {
        Ok(Ok(found)) => found,
        Ok(Err(ConnectorError::Unsupported(_))) => {
            return Err(ApiError::new(
                501,
                "not_supported",
                format!(
                    "the {} connector cannot tell what the device is",
                    conn.connector.as_str()
                ),
            ));
        }
        _ => return Err(source_error("identity")),
    };
    Ok(IdentityResult {
        connection: conn.id.to_string(),
        vendor: found.vendor,
        model: found.model,
        firmware: found.firmware,
        serial: found.serial,
        name: found.name,
    })
}

/// A draft that cannot be run, answered as a reload would.
fn draft_invalid(message: String, mut diagnostics: Vec<DiagnosticReport>) -> ApiError {
    if diagnostics.is_empty() {
        diagnostics.push(DiagnosticReport {
            path: String::new(),
            line: None,
            column: None,
            message: message.clone(),
        });
    }
    ApiError {
        diagnostics,
        ..ApiError::new(422, "reload_invalid", message)
    }
}

/// The serial device a connection reads from, links resolved.
fn serial_device(conn: &ConnectionConfig) -> Option<PathBuf> {
    let modbus = conn.modbus.as_ref().and_then(|m| match &m.transport {
        ModbusTransport::Rtu { device, .. } => Some(device.as_str()),
        ModbusTransport::Tcp { .. } => None,
    });
    let others = [
        conn.hostlink.as_ref().and_then(|s| s.serial.as_ref()),
        conn.mewtocol.as_ref().and_then(|s| s.serial.as_ref()),
        conn.mbus.as_ref().and_then(|s| s.serial.as_ref()),
        conn.dnp3.as_ref().and_then(|s| s.serial.as_ref()),
    ];
    let device = modbus.or_else(|| {
        others
            .into_iter()
            .flatten()
            .map(|s| s.device.as_str())
            .next()
    })?;
    Some(std::fs::canonicalize(device).unwrap_or_else(|_| device.into()))
}

/// The connection `id` of the draft `yaml`, with its timeout capped.
fn draft_connection(
    running: &Config,
    yaml: &str,
    id: &str,
) -> Result<(NodeConfig, ConnectionConfig), ApiError> {
    let config = Config::parse(yaml).map_err(|e| draft_invalid(e.to_string(), diagnostics(&e)))?;
    let mut conn = config
        .connections
        .into_iter()
        .find(|c| c.id.as_str() == id)
        .ok_or_else(|| ApiError::not_found("connection"))?;
    // Two masters on one serial line garble both.
    if let Some(device) = serial_device(&conn)
        && let Some(other) = running
            .connections
            .iter()
            .find(|c| serial_device(c).as_ref() == Some(&device))
    {
        return Err(draft_invalid(
            format!(
                "the serial port is in use by the running connection '{}'",
                other.id
            ),
            Vec::new(),
        ));
    }
    conn.schedule.timeout = conn.schedule.timeout.min(DRAFT_TIMEOUT_CAP);
    Ok((config.node, conn))
}

impl Backend {
    /// At most one test read or browse per second per key (they open a connection to the source).
    /// A test of a saved connection: one at a time for each, with a capped timeout, and never on
    /// a serial line, which the running connection holds.
    fn start_saved(
        &self,
        conn: &ConnectionConfig,
    ) -> Result<(BusyGuard, ConnectionConfig), ApiError> {
        if serial_device(conn).is_some() {
            return Err(ApiError::new(
                409,
                "serial_in_use",
                "the running connection holds the serial port: see its values instead",
            ));
        }
        let busy = self
            .saved_busy
            .lock()
            .map_err(|_| ApiError::new(500, "internal", "state poisoned"))?
            .entry(conn.id.to_string())
            .or_default()
            .clone();
        if busy.swap(true, Ordering::SeqCst) {
            return Err(ApiError::new(
                409,
                "test_busy",
                "a test of this connection is running",
            ));
        }
        let mut conn = conn.clone();
        conn.schedule.timeout = conn.schedule.timeout.min(DRAFT_TIMEOUT_CAP);
        Ok((BusyGuard(busy), conn))
    }

    fn rate_limit(&self, key: &str) -> Result<(), ApiError> {
        let mut last = self
            .last_test_read
            .lock()
            .map_err(|_| ApiError::new(500, "internal", "state poisoned"))?;
        let now = Instant::now();
        if last
            .get(key)
            .is_some_and(|t| now.duration_since(*t) < TEST_READ_GAP)
        {
            return Err(ApiError::new(
                429,
                "rate_limited",
                "at most one test read or browse per second",
            ));
        }
        last.insert(key.to_owned(), now);
        Ok(())
    }

    /// Takes the one place for a draft test, and the running config to compare with.
    fn start_draft(&self) -> Result<(BusyGuard, Arc<Config>), ApiError> {
        if self.draft_busy.swap(true, Ordering::SeqCst) {
            return Err(ApiError::new(
                429,
                "rate_limited",
                "another test of a draft is running",
            ));
        }
        let guard = BusyGuard(Arc::clone(&self.draft_busy));
        // No connection id has a ':'.
        self.rate_limit("draft:")?;
        let running = self
            .running()
            .ok_or_else(|| ApiError::new(500, "internal", "no config"))?;
        Ok((guard, running))
    }
}

/// Runs `test` to its end even if the caller goes away, so that the source session is closed and
/// the place stays taken until then.
async fn detached<T: Send + 'static>(
    guard: BusyGuard,
    test: impl Future<Output = Result<T, ApiError>> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::spawn(async move {
        let _guard = guard;
        test.await
    })
    .await
    .unwrap_or_else(|_| Err(ApiError::new(500, "internal", "the test did not finish")))
}

/// Parsing and the files a connection names are read off the async workers.
async fn prepare<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| Err(ApiError::new(500, "internal", "the test did not finish")))
}

impl StatusSource for Backend {
    fn report(&self) -> Report {
        let mut report = self.status.report();
        if let Ok(mapper) = self.mapper.lock() {
            for c in &mut report.connections {
                c.points_now = mapper.points_now(&c.id);
                // A reload changes the two one after the other; the numbers always add up.
                c.points = c.points_now.map_or(c.points, |now| now.total());
            }
        }
        report
    }

    fn alarms(&self) -> AlarmPage {
        AlarmPage {
            alarms: self.status.alarms(),
        }
    }

    fn events(&self, after: u64) -> EventPage {
        self.status.events(after)
    }

    fn quality(&self) -> QualityReport {
        QualityReport {
            since: self.since.clone(),
            points: self.mapper.lock().map(|m| m.quality()).unwrap_or_default(),
        }
    }

    fn metrics(&self) -> String {
        let mut page = self.status.render_metrics();
        if let Some(config) = self.running() {
            page.push_str(&certs::metrics(&config));
        }
        page
    }

    fn values(&self, connection: &str, query: &ValuesQuery) -> Result<ConnectionValues, ApiError> {
        let config = self
            .running()
            .ok_or_else(|| ApiError::new(500, "internal", "no config"))?;
        let conn = config
            .connections
            .iter()
            .find(|c| c.id.as_str() == connection)
            .ok_or_else(|| ApiError::not_found("connection"))?;
        let needle = query.q.to_lowercase();
        let matches: Vec<_> = conn
            .points
            .iter()
            .filter(|p| {
                needle.is_empty()
                    || p.path.to_string().to_lowercase().contains(&needle)
                    || p.address.to_lowercase().contains(&needle)
            })
            .collect();
        let page: Vec<_> = matches
            .iter()
            .skip(query.offset)
            .take(query.limit)
            .map(|&p| (p, conn.point_id(p)))
            .collect();
        // Only the copy happens under the lock: the pipeline waits on it.
        let (now, last): (UtcTime, Vec<Option<LastReading>>) = {
            let mapper = self
                .mapper
                .lock()
                .map_err(|_| ApiError::new(500, "internal", "state poisoned"))?;
            let last = page
                .iter()
                .map(|(_, id)| mapper.last(id).map(preview))
                .collect();
            (UtcTime::now(), last)
        };
        let ns = config.namespace();
        let values = page
            .iter()
            .zip(last)
            .map(|((p, id), last)| {
                let topic = ns
                    .point_topic(Branch::Data, id)
                    .map_err(|e| ApiError::new(500, "internal", e.to_string()))?;
                Ok(point_value(p.path.to_string(), topic, p, last))
            })
            .collect::<Result<_, ApiError>>()?;
        Ok(ConnectionValues {
            connection: conn.id.to_string(),
            now: now.to_rfc3339_millis(),
            total: matches.len(),
            values,
        })
    }

    fn readiness(&self) -> Readiness {
        let mut checks = vec![Check {
            name: "config".into(),
            ok: self.running().is_some(),
            detail: None,
        }];
        for (id, s) in self.status.sinks() {
            let ok = s.connected || !s.queue.degraded;
            checks.push(Check {
                name: format!("sink:{id}"),
                ok,
                detail: (!ok).then(|| "not connected and the queue cannot be written".to_owned()),
            });
        }
        Readiness::from_checks(checks)
    }

    fn config(&self) -> serde_json::Value {
        self.running()
            .map_or(serde_json::Value::Null, |c| config_json(&c))
    }

    fn check(&self, yaml: &[u8]) -> ConfigCheck {
        let epoch = self.mapper.lock().ok().map(|m| m.sequencer().epoch());
        let (Some(running), Some(epoch)) = (self.running(), epoch) else {
            return invalid_check(ApiError::new(500, "internal", "state poisoned"));
        };
        let started = self.status.started;
        match prepare_reload(&running, yaml, &self.state_dir, epoch, started) {
            Ok(prepared) => {
                let Lists {
                    added,
                    removed,
                    restarted,
                    unchanged,
                } = prepared.changes.lists();
                ConfigCheck {
                    added,
                    removed,
                    restarted,
                    unchanged,
                    ..ConfigCheck::default()
                }
            }
            Err(e) if e.code == "reload_refused" => ConfigCheck {
                refused: Some(e.message),
                restart_only: restart_only(&running, yaml, &self.state_dir, epoch, started),
                ..ConfigCheck::default()
            },
            Err(e) => invalid_check(e),
        }
    }

    async fn browse(&self, connection: &str) -> Result<BrowseResult, ApiError> {
        let config = self
            .running()
            .ok_or_else(|| ApiError::new(500, "internal", "no config"))?;
        let conn = config
            .connections
            .iter()
            .find(|c| c.id.as_str() == connection)
            .ok_or_else(|| ApiError::not_found("connection"))?;
        self.rate_limit(&format!("browse:{connection}"))?;
        let (_busy, conn) = self.start_saved(conn)?;
        let conn = &conn;
        let connector = temporary(&config.node, conn, &point_specs(conn))
            .map_err(|e| ApiError::new(500, "internal", e.to_string()))?;
        browse_once(conn, connector).await
    }

    async fn identity(&self, connection: &str) -> Result<IdentityResult, ApiError> {
        let config = self
            .running()
            .ok_or_else(|| ApiError::new(500, "internal", "no config"))?;
        let conn = config
            .connections
            .iter()
            .find(|c| c.id.as_str() == connection)
            .ok_or_else(|| ApiError::not_found("connection"))?;
        self.rate_limit(&format!("identity:{connection}"))?;
        let (_busy, conn) = self.start_saved(conn)?;
        let conn = &conn;
        let connector = temporary(&config.node, conn, &point_specs(conn))
            .map_err(|e| ApiError::new(500, "internal", e.to_string()))?;
        identify_once(conn, connector).await
    }

    async fn test_read(
        &self,
        connection: &str,
        points: Vec<String>,
    ) -> Result<TestReadResult, ApiError> {
        let config = self
            .running()
            .ok_or_else(|| ApiError::new(500, "internal", "no config"))?;
        let conn = config
            .connections
            .iter()
            .find(|c| c.id.as_str() == connection)
            .ok_or_else(|| ApiError::not_found("connection"))?;
        self.rate_limit(connection)?;
        let (_busy, conn) = self.start_saved(conn)?;
        let conn = &conn;
        let selected = select(conn, &points)?;
        let all = point_specs(conn);
        let specs: Vec<_> = selected.iter().map(|&i| all[i].clone()).collect();
        let connector = temporary(&config.node, conn, &specs)
            .map_err(|e| ApiError::new(500, "internal", e.to_string()))?;
        read_once(conn, connector, &selected, &specs).await
    }

    async fn test_read_draft(
        &self,
        yaml: String,
        connection: String,
        points: Vec<String>,
    ) -> Result<TestReadResult, ApiError> {
        let (guard, running) = self.start_draft()?;
        detached(guard, async move {
            let (conn, selected, specs, connector) = prepare(move || {
                let (node, conn) = draft_connection(&running, &yaml, &connection)?;
                let selected = select(&conn, &points)?;
                let all = point_specs(&conn);
                let specs: Vec<_> = selected.iter().map(|&i| all[i].clone()).collect();
                let connector = temporary(&node, &conn, &specs)
                    .map_err(|e| draft_invalid(e.to_string(), Vec::new()))?;
                Ok((conn, selected, specs, connector))
            })
            .await?;
            read_once(&conn, connector, &selected, &specs).await
        })
        .await
    }

    async fn browse_draft(
        &self,
        yaml: String,
        connection: String,
    ) -> Result<BrowseResult, ApiError> {
        let (guard, running) = self.start_draft()?;
        detached(guard, async move {
            let (conn, connector) = prepare(move || {
                let (node, conn) = draft_connection(&running, &yaml, &connection)?;
                let connector = temporary(&node, &conn, &point_specs(&conn))
                    .map_err(|e| draft_invalid(e.to_string(), Vec::new()))?;
                Ok((conn, connector))
            })
            .await?;
            browse_once(&conn, connector).await
        })
        .await
    }

    fn secrets(&self) -> Result<SecretList, ApiError> {
        self.secrets.list()
    }

    fn put_secret(&self, name: &str, value: &Secret) -> Result<(), ApiError> {
        self.secrets.put(name, value)
    }

    async fn reload(&self, actor: &str) -> Result<ReloadResult, ApiError> {
        // One reload at a time (ADR-0011): a second request does not queue.
        if self.reload_busy.swap(true, Ordering::SeqCst) {
            return Err(ApiError::new(
                409,
                "reload_busy",
                "another reload is running",
            ));
        }
        let _guard = BusyGuard(Arc::clone(&self.reload_busy));
        let (reply, answer) = oneshot::channel();
        self.reloads
            .send(ReloadRequest {
                actor: actor.to_owned(),
                reply,
            })
            .await
            .map_err(|_| ApiError::new(503, "internal", "the daemon is shutting down"))?;
        answer
            .await
            .map_err(|_| ApiError::new(503, "internal", "the daemon is shutting down"))?
    }
}

/// A check of a file a reload would not accept. Problems without a place in the file (secrets,
/// queues, connector addresses) have an empty path.
fn invalid_check(e: ApiError) -> ConfigCheck {
    let mut diagnostics = e.diagnostics;
    if diagnostics.is_empty() {
        diagnostics.push(DiagnosticReport {
            path: String::new(),
            line: None,
            column: None,
            message: e.message,
        });
    }
    ConfigCheck {
        diagnostics,
        ..ConfigCheck::default()
    }
}

/// Diagnostics of a failed parse, for a 422 answer.
pub(crate) fn diagnostics(e: &heptgon_config::ConfigError) -> Vec<DiagnosticReport> {
    e.diagnostics
        .iter()
        .map(|d| DiagnosticReport {
            path: d.path.clone(),
            line: d.line,
            column: d.column,
            message: d.message.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use heptgon_core::value::DataType;

    use super::*;
    use crate::pipeline::build_plan;

    const YAML: &str = "\
node: { id: edge-01, enterprise: e, site: s, hierarchy: [line, asset] }
sinks:
  - { id: j, type: mqtt-json, url: 'mqtts://b:8883', username: u, password: '${env:BROKER_SECRET_NAME}', queue: { overflow: drop_oldest } }
connections:
  - id: c1
    connector: sim
    asset: l1/a1
    points:
      - { path: speed, address: 'ramp:min=0,max=10,period_s=1', type: float64, unit: rpm }
      - { path: n, address: 'counter', type: int32 }
      - { path: broken, address: 'sine:fault=bad', type: float64 }
";

    fn backend() -> Backend {
        backend_for(YAML)
    }

    fn backend_for(yaml: &str) -> Backend {
        let config = Arc::new(Config::parse(yaml).unwrap());
        let status = Arc::new(DaemonStatus::new("edge-01".into(), "ab".into()));
        let (tx, _rx) = mpsc::channel(1);
        let plan = build_plan(&config).unwrap();
        let mapper = Arc::new(Mutex::new(Mapper::new(&plan).unwrap()));
        Backend::new(status, config, tx, mapper, std::env::temp_dir())
    }

    fn feed(b: &Backend, slot: usize, value: Value) {
        let reading = Reading::good(value, None);
        b.mapper
            .lock()
            .unwrap()
            .map(slot, reading, UtcTime::now(), Instant::now())
            .unwrap();
    }

    fn query(q: &str, offset: usize, limit: usize) -> ValuesQuery {
        ValuesQuery {
            q: q.into(),
            offset,
            limit,
        }
    }

    fn names(page: &ConnectionValues) -> Vec<&str> {
        page.values.iter().map(|v| v.point.as_str()).collect()
    }

    #[test]
    fn values_are_paged_filtered_and_in_config_order() {
        let b = backend();
        feed(&b, 1, Value::I64(5));
        let all = b.values("c1", &ValuesQuery::default()).unwrap();
        assert_eq!(names(&all), ["speed", "n", "broken"]);
        assert_eq!((all.connection.as_str(), all.total), ("c1", 3));
        assert_eq!(all.values[0].topic, "e/s/l1/a1/data/speed");
        assert_eq!(all.values[0].unit.as_deref(), Some("rpm"));
        assert_eq!(all.values[0].data_type, "float64");
        // Never read: everything about a reading is empty.
        assert_eq!(all.values[0].quality, None);
        assert_eq!(all.values[0].read_ts, None);
        let read = &all.values[1];
        assert_eq!(read.value.as_deref(), Some("5"));
        assert_eq!(read.quality.as_deref(), Some("good"));
        assert!(read.value_ts.is_some() && !read.truncated);
        assert!(read.read_ts.as_ref().unwrap() <= &all.now);

        let page = b.values("c1", &query("", 1, 1)).unwrap();
        assert_eq!((page.total, names(&page)), (3, vec!["n"]));
        let past = b.values("c1", &query("", 9, 1)).unwrap();
        assert_eq!((past.total, past.values.len()), (3, 0));
        // By path and by address, ignoring case.
        let by_path = b.values("c1", &query("SPE", 0, 200)).unwrap();
        assert_eq!(names(&by_path), ["speed"]);
        let by_address = b.values("c1", &query("Fault=Bad", 0, 200)).unwrap();
        assert_eq!((by_address.total, names(&by_address)), (1, vec!["broken"]));
        let e = b.values("zz", &ValuesQuery::default()).unwrap_err();
        assert_eq!((e.status, e.code), (404, "not_found"));
    }

    #[test]
    fn the_status_counts_the_points_as_the_values_list_shows_them() {
        let b = backend();
        b.status.register_connection("c1", 3);
        let agree = || {
            let values = b.values("c1", &ValuesQuery::default()).unwrap().values;
            let of = |q: Option<&str>| values.iter().filter(|v| v.quality.as_deref() == q).count();
            let connection = b.report().connections.remove(0);
            let now = connection.points_now.unwrap();
            assert_eq!(connection.points, now.total());
            assert_eq!(
                [now.good, now.uncertain, now.bad, now.unread],
                [
                    of(Some("good")),
                    of(Some("uncertain")),
                    of(Some("bad")),
                    of(None)
                ]
            );
            [now.good, now.uncertain, now.bad, now.unread]
        };
        assert_eq!(agree(), [0, 0, 0, 3]);
        feed(&b, 0, Value::F64(1.0));
        feed(&b, 1, Value::String("x".into()));
        assert_eq!(agree(), [1, 0, 1, 1]);
        feed(&b, 0, Value::F64(f64::NAN));
        feed(&b, 1, Value::I64(1));
        assert_eq!(agree(), [1, 1, 0, 1]);
    }

    const WIDE: &str = "\
node: { id: edge-01, enterprise: e, site: s }
sinks: [{ id: j, type: mqtt-json, url: 'mqtt://b', queue: { overflow: drop_oldest } }]
connections:
  - id: c1
    connector: sim
    asset: a1
    points:
      - { path: big, address: counter, type: uint64 }
      - { path: text, address: counter, type: string }
      - { path: when, address: counter, type: datetime }
      - { path: ratio, address: counter, type: float64 }
      - { path: raw, address: counter, type: bytes }
      - { path: doc, address: counter, type: json }
      - { path: nums, address: counter, type: 'array<int32>' }
      - { path: words, address: counter, type: 'array<string>' }
";

    #[test]
    fn a_uint64_keeps_all_digits() {
        let b = backend_for(WIDE);
        feed(&b, 0, Value::U64(u64::MAX));
        let page = b.values("c1", &ValuesQuery::default()).unwrap();
        assert_eq!(
            page.values[0].value.as_deref(),
            Some("18446744073709551615")
        );
    }

    #[test]
    fn a_long_string_is_cut_at_256_characters_on_a_character_boundary() {
        let b = backend_for(WIDE);
        feed(&b, 1, Value::String("é".repeat(1000)));
        let page = b.values("c1", &ValuesQuery::default()).unwrap();
        let text = page.values[1].value.as_deref().unwrap();
        assert_eq!(text, "é".repeat(256));
        assert!(page.values[1].truncated);
    }

    #[test]
    fn text_like_values_are_plain_text_without_json_quotes_or_escapes() {
        let b = backend_for(WIDE);
        let odd = "say \"hi\"\n<b>x</b> \\";
        let when = UtcTime::from_unix_nanos(1_700_000_000_000_000_000).unwrap();
        feed(&b, 1, Value::String(odd.into()));
        feed(&b, 2, Value::DateTime(when));
        feed(&b, 3, Value::F64(f64::NAN));
        feed(&b, 4, Value::Bytes(b"abc".to_vec()));
        let page = b.values("c1", &ValuesQuery::default()).unwrap();
        let text = |i: usize| page.values[i].value.as_deref().unwrap();
        assert_eq!(text(1), odd);
        assert_eq!(text(2), "2023-11-14T22:13:20.000Z");
        assert_eq!(text(3), "NaN");
        assert_eq!(text(4), "YWJj");
        assert!(page.values.iter().all(|v| !v.truncated));
    }

    fn array(item: DataType, items: Vec<Value>) -> Value {
        Value::Array(ArrayValue::new(item, items).unwrap())
    }

    /// Long JSON and arrays, with multi-byte and escaped text across the cut.
    fn long_values() -> [(usize, Value); 4] {
        let object = serde_json::json!({ "é😀\"\n": "😀".repeat(2000), "z": [1, 2, 3] });
        let many = serde_json::json!(vec![serde_json::json!({ "a": "é" }); 10_000]);
        let nums = (0..10_000).map(Value::I32).collect();
        let words = vec![Value::String("\"é".repeat(2000)); 40];
        [
            (5, Value::Json(object)),
            (5, Value::Json(many)),
            (6, array(DataType::Int32, nums)),
            (7, array(DataType::String, words)),
        ]
    }

    #[test]
    fn long_json_and_arrays_show_the_first_256_characters_of_their_text() {
        for (slot, value) in long_values() {
            let full = encode_value(&value);
            let b = backend_for(WIDE);
            feed(&b, slot, value);
            let page = b.values("c1", &ValuesQuery::default()).unwrap();
            let want: String = full.chars().take(256).collect();
            assert_eq!(page.values[slot].value.as_deref(), Some(want.as_str()));
            assert!(page.values[slot].truncated);
        }
    }

    #[test]
    fn short_json_and_arrays_are_complete() {
        let b = backend_for(WIDE);
        let words = vec![Value::String("a".into()), Value::String("b".into())];
        feed(&b, 5, Value::Json(serde_json::json!({ "k": [1, "é"] })));
        feed(&b, 6, array(DataType::Int32, vec![]));
        feed(&b, 7, array(DataType::String, words));
        let page = b.values("c1", &ValuesQuery::default()).unwrap();
        let text = |i: usize| page.values[i].value.as_deref().unwrap();
        assert_eq!(text(5), r#"{"k":[1,"é"]}"#);
        assert_eq!(text(6), "[]");
        assert_eq!(text(7), r#"["a","b"]"#);
        assert!(page.values.iter().all(|v| !v.truncated));
    }

    #[test]
    fn what_is_copied_under_the_mapper_lock_does_not_grow_with_the_value() {
        for (slot, value) in long_values() {
            let b = backend_for(WIDE);
            feed(&b, slot, value);
            let mapper = b.mapper.lock().unwrap();
            let id = b.running().unwrap().connections[0]
                .point_id(&b.running().unwrap().connections[0].points[slot]);
            match preview(mapper.last(&id).unwrap()).value.unwrap() {
                Value::String(json) => assert!(json.len() <= 4 * 257, "{}", json.len()),
                Value::Array(a) => {
                    assert!(a.items().len() <= 257);
                    for item in a.items() {
                        if let Value::String(s) = item {
                            assert!(s.chars().count() <= 257);
                        }
                    }
                }
                other => panic!("copied as {:?}", other.data_type()),
            }
        }
    }

    #[test]
    fn long_bytes_are_cut_at_256_characters_of_base64() {
        let b = backend_for(WIDE);
        feed(&b, 4, Value::Bytes(vec![0; 100_000]));
        let page = b.values("c1", &ValuesQuery::default()).unwrap();
        assert_eq!(
            page.values[4].value.as_deref(),
            Some("A".repeat(256).as_str())
        );
        assert!(page.values[4].truncated);
    }

    #[test]
    fn the_config_view_shows_secret_references_never_values() {
        let b = backend();
        let text = b.config().to_string();
        assert!(text.contains("${env:BROKER_SECRET_NAME}"), "{text}");
        assert!(text.contains("\"username\":\"u\""));
        assert!(!text.to_lowercase().contains("secret_value"));
        assert!(text.contains("drop_oldest"));
        assert!(
            text.contains("\"topic\":\"e/s/l1/a1/data/speed\""),
            "{text}"
        );
    }

    #[test]
    fn the_config_view_names_the_real_connector_of_each_connection() {
        let yaml = format!(
            "{YAML}  - id: c2
    connector: modbus
    asset: l1/a2
    modbus: {{ transport: tcp, host: 10.0.0.5, unit_id: 1, byte_order: big, word_order: big, address_base: 1 }}
    points:
      - {{ path: t, address: 'hr:1', type: int16 }}
"
        );
        let view = config_json(&Config::parse(&yaml).unwrap());
        assert_eq!(view["connections"][0]["connector"], "sim");
        assert_eq!(view["connections"][1]["connector"], "modbus");
    }

    #[tokio::test]
    async fn a_test_read_returns_values_and_publishes_nothing() {
        let b = backend();
        let r = b
            .test_read("c1", vec!["speed".into(), "broken".into()])
            .await
            .unwrap();
        assert_eq!(r.connection, "c1");
        assert_eq!(r.results.len(), 2);
        assert_eq!(
            (r.results[0].point.as_str(), r.results[0].quality.as_str()),
            ("speed", "good")
        );
        assert!(r.results[0].value.is_some());
        assert_eq!(r.results[1].quality, "bad");
        assert!(r.results[1].value.is_none());
        // The running metrics were not touched.
        assert!(b.status.report().connections.is_empty());
    }

    #[tokio::test]
    async fn a_test_read_is_rate_limited_and_validates_points() {
        let b = backend();
        assert!(b.test_read("c1", vec![]).await.is_ok());
        let e = b.test_read("c1", vec![]).await.unwrap_err();
        assert_eq!((e.status, e.code), (429, "rate_limited"));
        let e = b.test_read("zz", vec![]).await.unwrap_err();
        assert_eq!(e.status, 404);
        tokio::time::sleep(TEST_READ_GAP + Duration::from_millis(50)).await;
        let e = b.test_read("c1", vec!["nope".into()]).await.unwrap_err();
        assert_eq!((e.status, e.code), (400, "invalid_request"));
        tokio::time::sleep(TEST_READ_GAP + Duration::from_millis(50)).await;
        let all = b.test_read("c1", vec![]).await.unwrap();
        assert_eq!(
            all.results.len(),
            3,
            "empty request reads every point (up to 50)"
        );
    }

    const DRAFT: &str = "\
node: { id: edge-01, enterprise: e, site: s }
sinks: [{ id: j, type: mqtt-json, url: 'mqtt://b', queue: { overflow: drop_oldest } }]
connections:
  - id: c1
    connector: sim
    asset: a1
    points: [{ path: fresh, address: counter, type: int32 }]
";

    /// Past the rate limit of drafts.
    async fn gap() {
        tokio::time::sleep(TEST_READ_GAP + Duration::from_millis(50)).await;
    }

    async fn draft_read(b: &Backend, yaml: &str, id: &str) -> Result<TestReadResult, ApiError> {
        b.test_read_draft(yaml.to_owned(), id.to_owned(), vec![])
            .await
    }

    #[tokio::test]
    async fn a_draft_is_read_and_nothing_running_is_touched() {
        let b = backend();
        let r = draft_read(&b, DRAFT, "c1").await.unwrap();
        assert_eq!(r.connection, "c1");
        assert_eq!(
            (r.results[0].point.as_str(), r.results[0].quality.as_str()),
            ("fresh", "good")
        );
        assert!(r.results[0].value.is_some());
        // The running connection of the same id has read nothing and keeps its points.
        let running = b.values("c1", &ValuesQuery::default()).unwrap();
        assert_eq!(running.total, 3);
        assert!(running.values.iter().all(|v| v.quality.is_none()));
        assert!(b.status.report().connections.is_empty());
        // The running connection may still be tested at once.
        assert!(b.test_read("c1", vec![]).await.is_ok());
    }

    #[tokio::test]
    async fn drafts_run_one_at_a_time_and_once_a_second() {
        let b = backend();
        draft_read(&b, DRAFT, "c1").await.unwrap();
        let e = draft_read(&b, DRAFT, "c1").await.unwrap_err();
        assert_eq!((e.status, e.code), (429, "rate_limited"));
        let e = b.browse_draft(DRAFT.into(), "c1".into()).await.unwrap_err();
        assert_eq!(e.status, 429);
        gap().await;
        b.draft_busy.store(true, Ordering::SeqCst);
        let e = draft_read(&b, DRAFT, "c1").await.unwrap_err();
        assert_eq!(e.status, 429);
        assert!(e.message.contains("running"), "{}", e.message);
        b.draft_busy.store(false, Ordering::SeqCst);
        draft_read(&b, DRAFT, "c1").await.unwrap();
        assert!(!b.draft_busy.load(Ordering::SeqCst), "released");
    }

    #[tokio::test]
    async fn a_bad_draft_is_answered_like_the_other_calls() {
        let b = backend();
        let e = draft_read(&b, "node: [", "c1").await.unwrap_err();
        assert_eq!((e.status, e.code), (422, "reload_invalid"));
        assert!(!e.diagnostics.is_empty());
        gap().await;
        let e = draft_read(&b, DRAFT, "zz").await.unwrap_err();
        assert_eq!((e.status, e.code), (404, "not_found"));
        gap().await;
        let e = b
            .test_read_draft(DRAFT.into(), "c1".into(), vec!["speed".into()])
            .await
            .unwrap_err();
        assert_eq!((e.status, e.code), (400, "invalid_request"));
        gap().await;
        let odd = DRAFT.replace("address: counter", "address: nonsense");
        let e = draft_read(&b, &odd, "c1").await.unwrap_err();
        assert_eq!((e.status, e.code), (422, "reload_invalid"));
        assert_eq!(e.diagnostics.len(), 1);
        gap().await;
        let e = b.browse_draft(DRAFT.into(), "c1".into()).await.unwrap_err();
        assert_eq!((e.status, e.code), (501, "not_supported"));
    }

    fn mqtt_draft(port: u16, extra: &str, timeout_ms: u64) -> String {
        format!(
            "\
node: {{ id: edge-01, enterprise: e, site: s }}
sinks: [{{ id: j, type: mqtt-json, url: 'mqtt://b', queue: {{ overflow: drop_oldest }} }}]
connections:
  - id: c1
    connector: mqtt
    asset: a1
    timeout_ms: {timeout_ms}
    mqtt: {{ url: 'mqtt://127.0.0.1:{port}'{extra} }}
    points: [{{ path: t, address: 'plant/t', type: float64 }}]
"
        )
    }

    #[tokio::test]
    async fn a_failed_or_silent_connect_is_bounded_and_names_no_secret() {
        use std::os::unix::fs::PermissionsExt as _;
        let secret = std::env::temp_dir().join(format!("heptgon-draft-{}", std::process::id()));
        std::fs::write(&secret, "hunter2-value").unwrap();
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
        let login = format!(", username: u, password: '${{file:{}}}'", secret.display());
        let b = backend();
        // Nothing listens on port 1; the other port accepts and then says nothing.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let silent_port = silent.local_addr().unwrap().port();
        for port in [1, silent_port] {
            let began = Instant::now();
            let e = draft_read(&b, &mqtt_draft(port, &login, 200), "c1")
                .await
                .unwrap_err();
            assert_eq!((e.status, e.code), (502, "source_error"));
            assert_eq!(e.message, "connect failed");
            assert!(e.diagnostics.is_empty());
            assert!(began.elapsed() < Duration::from_secs(3));
            gap().await;
        }
        std::fs::remove_file(secret).unwrap();
    }

    #[test]
    fn a_draft_connection_has_its_timeout_capped() {
        let running = Config::parse(YAML).unwrap();
        for (asked, got) in [
            (60_000, DRAFT_TIMEOUT_CAP),
            (200, Duration::from_millis(200)),
        ] {
            let (_, conn) = draft_connection(&running, &mqtt_draft(1, "", asked), "c1").unwrap();
            assert_eq!(conn.schedule.timeout, got);
        }
    }

    #[test]
    fn a_test_never_takes_the_mqtt_client_id_of_the_running_connection() {
        for (extra, start) in [
            ("", "heptgon-edge-01-c1-test-"),
            (", client_id: line-7", "line-7-test-"),
        ] {
            let config = Config::parse(&mqtt_draft(1, extra, 1000)).unwrap();
            let id = || {
                let conn = apart(&config.node, &config.connections[0]).unwrap();
                conn.mqtt.unwrap().client_id.unwrap()
            };
            let first = id();
            assert!(first.starts_with(start), "{first}");
            assert_ne!(first, id());
        }
        for (extra, start) in [
            ("", "heptgon-edge-01-c1-ingest-test-"),
            (", client_id: line-7", "line-7-test-"),
        ] {
            let yaml = format!(
                "\
node: {{ id: edge-01, enterprise: e, site: s, hierarchy: [line, asset] }}
sinks:
  - {{ id: a, type: mqtt-json, url: 'mqtt://h:1883', queue: {{ overflow: drop_oldest }} }}
connections:
  - id: c1
    connector: sparkplug
    asset: l1/a1
    sparkplug: {{ url: 'mqtt://h:1883', group_id: g, edge_node_id: n{extra} }}
    points: [ {{ path: x, address: d/x, type: float64 }} ]
"
            );
            let config = Config::parse(&yaml).unwrap();
            let conn = apart(&config.node, &config.connections[0]).unwrap();
            let id = conn.sparkplug.unwrap().client_id.unwrap_or_default();
            assert!(id.starts_with(start), "{id}");
        }
    }

    #[test]
    fn a_draft_may_not_open_a_serial_port_that_is_running() {
        let rtu = |id: &str| {
            format!(
                "{DRAFT}  - id: {id}
    connector: modbus
    asset: a2
    modbus: {{ transport: rtu, device: /dev/ttyUSB7, baud: 9600, parity: none, stop_bits: 1, unit_id: 1, byte_order: big, word_order: big, address_base: 1 }}
    points: [{{ path: r, address: 'hr:1', type: int16 }}]
"
            )
        };
        let idle = Config::parse(DRAFT).unwrap();
        assert!(draft_connection(&idle, &rtu("m2"), "m2").is_ok());
        let busy = Config::parse(&rtu("m1")).unwrap();
        let e = draft_connection(&busy, &rtu("m2"), "m2").unwrap_err();
        assert_eq!((e.status, e.code), (422, "reload_invalid"));
        assert!(e.message.contains("'m1'"), "{}", e.message);
    }

    #[test]
    fn a_browse_answer_has_at_most_10000_nodes() {
        let node = heptgon_connector_sdk::BrowseNode {
            address: "ns=2;i=1".into(),
            name: "n".into(),
            data_type: None,
        };
        assert_eq!(entries(vec![node; MAX_BROWSE_NODES + 1]).len(), 10_000);
    }

    #[test]
    fn readiness_follows_sinks_and_queue_health() {
        let b = backend();
        let (tx, rx) = tokio::sync::watch::channel(heptgon_sink_json::sink::SinkStatus::default());
        b.status.register_sink("j", rx, (0, 0));
        // Not connected, queue fine: ready (the node is queueing).
        assert!(b.readiness().ready);
        tx.send_modify(|s| s.queue.degraded = true);
        let r = b.readiness();
        assert!(!r.ready);
        assert_eq!(r.checks[1].name, "sink:j");
        tx.send_modify(|s| s.connected = true);
        assert!(
            b.readiness().ready,
            "connected is ready even if a write failed once"
        );
    }
}
