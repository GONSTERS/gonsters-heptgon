//! Localhost management API (FR-M04, FR-M05, FR-M06, ADR-0012). The contract is
//! `schemas/api/openapi.yaml`; [`ROUTES`] lists what the router serves and a test compares the two.
//!
//! The token is random, written to a `0600` file at start-up, compared in constant time and
//! never logged. `/healthz` and `/readyz` need no token. TLS and remote exposure are Phase 4.
//! The caller binds the listener, and `heptgon-config` only allows loopback addresses. There is
//! no endpoint that writes to a source (FR-M07).

use std::future::Future;
use std::io;
use std::path::Path;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::rejection::{BytesRejection, PathRejection, QueryRejection};
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use heptgon_config::MAX_CONFIG_BYTES;
use heptgon_config::secret::Secret;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;

/// One connection, as shown by `heptgonctl status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionReport {
    /// Connection id.
    pub id: String,
    /// `disconnected`, `connecting`, `online`, `degraded`, `retrying` or `stopped`.
    pub state: String,
    /// When the state was entered (RFC 3339).
    pub since: String,
    /// A stable error code, if the state came from an error.
    pub error_code: Option<String>,
    /// Number of configured points.
    pub points: usize,
    /// When the current outage started (RFC 3339): set while `disconnected`, `connecting` or
    /// `retrying`, and kept across reconnect attempts.
    #[serde(default)]
    pub down_since: Option<String>,
    /// Read calls finished.
    #[serde(default)]
    pub reads: u64,
    /// Failed read calls by error code.
    #[serde(default)]
    pub read_errors: std::collections::BTreeMap<String, u64>,
    /// Samples produced by quality.
    #[serde(default)]
    pub samples: SampleCounts,
    /// The points by the quality they have now; `None` from a daemon that does not tell it.
    #[serde(default)]
    pub points_now: Option<PointsNow>,
}

/// Points of a connection by the quality of their last reading, as in [`ConnectionValues`].
/// Together they are all configured points.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointsNow {
    /// Good points.
    pub good: usize,
    /// Uncertain points, for example stale ones.
    pub uncertain: usize,
    /// Bad points.
    pub bad: usize,
    /// Points without a reading since the daemon started or their connection was changed.
    pub unread: usize,
}

impl PointsNow {
    /// All points.
    #[must_use]
    pub fn total(&self) -> usize {
        self.good + self.uncertain + self.bad + self.unread
    }
}

/// Samples of a connection by quality.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleCounts {
    /// Good samples.
    pub good: u64,
    /// Uncertain samples.
    pub uncertain: u64,
    /// Bad samples.
    pub bad: u64,
}

/// One sink, as shown by `heptgonctl status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SinkReport {
    /// Sink id.
    pub id: String,
    /// Sink type: `mqtt-json` or `mqtt-sparkplug`.
    #[serde(default)]
    pub kind: String,
    /// Connected to the broker.
    pub connected: bool,
    /// How often the broker connection was (re)established.
    pub connects: u64,
    /// Messages handed to the MQTT client.
    pub published: u64,
    /// Queue records the broker acknowledged.
    #[serde(default)]
    pub acked: u64,
    /// Records the broker refused.
    #[serde(default)]
    pub rejected: u64,
    /// The last connection problem. Never contains credentials.
    pub last_error: Option<String>,
    /// When the sink was last lost, or registered if it never connected (RFC 3339).
    #[serde(default)]
    pub down_since: Option<String>,
    /// The sink's queue.
    #[serde(default)]
    pub queue: QueueReport,
    /// Sparkplug B state. Only for `mqtt-sparkplug` sinks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sparkplug: Option<SparkplugReport>,
}

/// What only a Sparkplug B sink has to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SparkplugReport {
    /// `bdSeq` of the current MQTT connection.
    pub bd_seq: u64,
    /// NBIRTH messages sent (first birth and rebirths).
    pub births: u64,
    /// Rebirth commands carried out.
    pub rebirths_accepted: u64,
    /// Rebirth commands ignored because the last one was too recent.
    pub rebirths_rate_limited: u64,
    /// Rebirth commands ignored because the births were not out yet.
    pub rebirths_not_ready: u64,
    /// Commands ignored: every non-rebirth NCMD metric, every DCMD (FR-S07).
    pub ignored_commands: u64,
    /// Samples dropped because their device, metric or type is not known to the node.
    pub unmapped: u64,
    /// What the primary host announced. `None`: no host configured or none seen yet.
    pub host_online: Option<bool>,
    /// Connected, and waiting for the primary host before sending births.
    pub awaiting_host: bool,
}

/// A sink's queue, as shown by the API.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueReport {
    /// Records waiting.
    pub depth: u64,
    /// Bytes stored.
    pub bytes: u64,
    /// Age of the oldest record in milliseconds.
    pub oldest_age_ms: Option<u64>,
    /// Records dropped by reason (`size`, `age`, `full`, `io_error`, `memory_full`).
    pub dropped: std::collections::BTreeMap<String, u64>,
    /// Damaged records or segments skipped.
    pub corrupt_records: u64,
    /// A backlog is being delivered as replay.
    pub replaying: bool,
    /// Configured size limit of the queue in bytes.
    #[serde(default)]
    pub max_bytes: u64,
    /// Configured age limit of a record in seconds.
    #[serde(default)]
    pub max_age_s: u64,
}

/// One readiness check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    /// What was checked.
    pub name: String,
    /// The result.
    pub ok: bool,
    /// Why not, if it failed.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub detail: Option<String>,
}

/// The answer of `GET /readyz`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Readiness {
    /// Every check passed.
    pub ready: bool,
    /// The checks.
    pub checks: Vec<Check>,
}

impl Readiness {
    /// Builds the answer from its checks.
    #[must_use]
    pub fn from_checks(checks: Vec<Check>) -> Self {
        Self {
            ready: checks.iter().all(|c| c.ok),
            checks,
        }
    }
}

/// The body of `POST /v1/connections/{id}/test-read`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestReadRequest {
    /// Point paths. Empty means the first 50.
    #[serde(default)]
    pub points: Vec<String>,
}

/// One point of a test read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestReading {
    /// Point path.
    pub point: String,
    /// `good`, `uncertain` or `bad`.
    pub quality: String,
    /// Why the quality is not good.
    pub reason: Option<String>,
    /// The value, if any.
    pub value: Option<serde_json::Value>,
}

/// The answer of a test read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestReadResult {
    /// Connection id.
    pub connection: String,
    /// One entry per point.
    pub results: Vec<TestReading>,
}

/// One node found by a browse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowseEntry {
    /// The text to put in a point's `address`.
    pub address: String,
    /// A human-readable name.
    pub name: String,
    /// The data type, when the source tells it.
    pub data_type: Option<String>,
}

/// The answer of a browse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowseResult {
    /// Connection id.
    pub connection: String,
    /// The nodes, variables only.
    pub nodes: Vec<BrowseEntry>,
}

/// What a source says it is. Text from the device: treat it as untrusted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityResult {
    /// Connection id.
    pub connection: String,
    /// Manufacturer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// Model, product name or order number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Firmware or software version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware: Option<String>,
    /// Serial number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    /// The name somebody gave the device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// What a reload changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReloadResult {
    /// `applied` or `unchanged`.
    pub result: String,
    /// Ids added.
    pub added: Vec<String>,
    /// Ids removed.
    pub removed: Vec<String>,
    /// Ids restarted.
    pub restarted: Vec<String>,
    /// Ids not touched.
    pub unchanged: Vec<String>,
    /// SHA-256 of the config file before.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub config_sha256_before: Option<String>,
    /// SHA-256 of the config file after.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub config_sha256_after: Option<String>,
}

/// A problem found in a config file, for a 422 answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticReport {
    /// YAML path.
    pub path: String,
    /// 1-based line.
    pub line: Option<u64>,
    /// 1-based column.
    pub column: Option<u64>,
    /// What is wrong.
    pub message: String,
}

/// The answer of `POST /v1/config/check`: what a reload of the sent text would do. Nothing is
/// applied.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigCheck {
    /// Why the file is invalid (a reload would answer `reload_invalid`). Empty if it is valid.
    pub diagnostics: Vec<DiagnosticReport>,
    /// Why a reload would be refused (`reload_refused`).
    pub refused: Option<String>,
    /// Refused only for `node.enterprise`, `node.site` or `node.hierarchy`: the file is good
    /// for a restart of the daemon.
    #[serde(default)]
    pub restart_only: bool,
    /// Ids a reload would add. All four lists are empty if the file is invalid or refused.
    pub added: Vec<String>,
    /// Ids it would remove.
    pub removed: Vec<String>,
    /// Ids it would restart.
    pub restarted: Vec<String>,
    /// Ids it would not touch.
    pub unchanged: Vec<String>,
}

/// The answer of `GET /v1/secrets`: names only, never values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretList {
    /// Absolute directory of the store: `${file:<dir>/<name>}` refers to a secret.
    pub dir: String,
    /// The names, sorted.
    pub names: Vec<String>,
}

/// Whether `name` may name a secret: `[a-z0-9_-]{1,64}`, so it cannot leave the store.
#[must_use]
pub fn valid_secret_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Largest body of `PUT /v1/secrets/{name}`: room for the longest value with every byte escaped.
const MAX_SECRET_BODY_BYTES: usize = 32 * 1024;

/// An API failure, shown as `{"error", "code"}` with the matching status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    /// HTTP status.
    pub status: u16,
    /// Stable code (see ADR-0012).
    pub code: &'static str,
    /// Text for people. Never contains secrets.
    pub message: String,
    /// Config problems, for `reload_invalid`.
    pub diagnostics: Vec<DiagnosticReport>,
}

impl ApiError {
    /// An error without diagnostics.
    #[must_use]
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            diagnostics: Vec::new(),
        }
    }

    /// 404.
    #[must_use]
    pub fn not_found(what: &str) -> Self {
        Self::new(404, "not_found", format!("no such {what}"))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut body = serde_json::json!({ "error": self.message, "code": self.code });
        if !self.diagnostics.is_empty() {
            body["diagnostics"] = serde_json::json!(self.diagnostics);
        }
        (status, axum::Json(body)).into_response()
    }
}

/// The answer of `GET /v1/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// `ok` if every sink is connected and every connection is online, else `degraded`.
    pub status: String,
    /// Node id.
    pub node: String,
    /// Daemon version.
    pub version: String,
    /// Daemon epoch (ADR-0007).
    pub epoch: String,
    /// When the daemon started (RFC 3339).
    pub started: String,
    /// The daemon's time of this answer (RFC 3339), for computing ages.
    #[serde(default)]
    pub now: String,
    /// The connections.
    pub connections: Vec<ConnectionReport>,
    /// The sinks.
    pub sinks: Vec<SinkReport>,
}

impl Report {
    /// The overall verdict for the given parts.
    #[must_use]
    pub fn verdict(connections: &[ConnectionReport], sinks: &[SinkReport]) -> String {
        let healthy =
            connections.iter().all(|c| c.state == "online") && sinks.iter().all(|s| s.connected);
        if healthy { "ok" } else { "degraded" }.to_owned()
    }
}

/// Something that happened, as kept in the daemon's recent events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventRecord {
    /// Counts up from 1 within one daemon epoch.
    pub id: u64,
    /// When it was recorded (RFC 3339).
    pub ts: String,
    /// `started`, `connection`, `sink` or `reload`.
    pub kind: String,
    /// Connection or sink id; the node id for `started` and `reload`.
    pub target: String,
    /// Connection: `online`, `degraded`, `down`, `stopped` or `removed`. Sink: `connected`,
    /// `disconnected` or `removed`. Reload: `applied` or `failed`.
    pub state: Option<String>,
    /// A stable error code. Never free text.
    pub code: Option<String>,
}

/// The answer of `GET /v1/events`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventPage {
    /// Daemon epoch: when it changes, event ids start again.
    pub epoch: String,
    /// The daemon's time of this answer (RFC 3339).
    pub now: String,
    /// Id of the oldest event still kept, 0 if there is none.
    pub oldest: u64,
    /// The events after the asked id, oldest first.
    pub events: Vec<EventRecord>,
}

/// The latest state of one alarm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmEntry {
    /// The connection that reported it.
    pub connection: String,
    /// What raised it.
    pub source: String,
    /// Name of the condition, if it is one.
    pub condition: Option<String>,
    /// Text of the device.
    pub message: String,
    /// 1 to 1000.
    pub severity: u16,
    /// Whether it is active, if the source says so.
    pub active: Option<bool>,
    /// Whether it is acknowledged, if the source says so.
    pub acked: Option<bool>,
    /// Time of the source (RFC 3339).
    pub ts: Option<String>,
    /// Time of the gateway (RFC 3339).
    pub ets: String,
}

/// The answer of `GET /v1/alarms`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmPage {
    /// Active first, then the newest first.
    pub alarms: Vec<AlarmEntry>,
}

/// How well one point was read since the gateway started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityPoint {
    /// Connection id.
    pub connection: String,
    /// Asset and point path.
    pub point: String,
    /// Readings of the point.
    pub readings: u64,
    /// Of them uncertain.
    pub uncertain: u64,
    /// Of them bad.
    pub bad: u64,
    /// Times it was marked stale.
    pub stale: u64,
    /// Times it turned bad.
    pub outages: u64,
}

/// The answer of `GET /v1/quality`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityReport {
    /// When the counting began (RFC 3339).
    pub since: String,
    /// Every point that runs.
    pub points: Vec<QualityPoint>,
}

/// The query of `GET /v1/events`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct EventsQuery {
    /// Return events with a larger id.
    pub after: u64,
}

/// The query of `GET /v1/connections/{id}/values`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ValuesQuery {
    /// Keep points whose path or address contains this, ignoring case.
    pub q: String,
    /// Matches to skip.
    pub offset: usize,
    /// Most matches to return, 1 to [`MAX_VALUES_LIMIT`].
    pub limit: usize,
}

impl Default for ValuesQuery {
    fn default() -> Self {
        Self {
            q: String::new(),
            offset: 0,
            limit: 200,
        }
    }
}

/// Largest page of the values list.
pub const MAX_VALUES_LIMIT: usize = 500;

/// The answer of `GET /v1/connections/{id}/values`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionValues {
    /// Connection id.
    pub connection: String,
    /// The daemon's time of this answer (RFC 3339), for computing ages.
    pub now: String,
    /// Number of matches before paging.
    pub total: usize,
    /// One page of points, in config order.
    pub values: Vec<PointValue>,
}

/// One point and what it last read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointValue {
    /// Point path.
    pub point: String,
    /// JSON UNS data topic.
    pub topic: String,
    /// Source address.
    pub address: String,
    /// Declared data type.
    pub data_type: String,
    /// Engineering unit.
    pub unit: Option<String>,
    /// The last value as text: strings, bytes (base64), times and non-finite numbers bare, other
    /// types as in the data payload. Kept when the quality turns bad.
    pub value: Option<String>,
    /// `value` was cut because it was too long.
    pub truncated: bool,
    /// Edge time of `value` (RFC 3339).
    pub value_ts: Option<String>,
    /// Source time of `value` (RFC 3339).
    pub source_ts: Option<String>,
    /// `good`, `uncertain` or `bad`; missing if the point was never read.
    pub quality: Option<String>,
    /// Why the quality is not good.
    pub reason: Option<String>,
    /// Edge time of the last reading, good or not (RFC 3339).
    pub read_ts: Option<String>,
}

/// Where the API gets its data and how it acts. The daemon implements it.
pub trait StatusSource: Send + Sync + 'static {
    /// The current status.
    fn report(&self) -> Report;
    /// The recent events with an id larger than `after`.
    fn events(&self, after: u64) -> EventPage;
    /// The latest state of the alarms the sources reported since the daemon started.
    fn alarms(&self) -> AlarmPage;
    /// How well each point was read.
    fn quality(&self) -> QualityReport;
    /// The Prometheus text page for `GET /metrics`.
    fn metrics(&self) -> String;
    /// Readiness checks.
    fn readiness(&self) -> Readiness;
    /// The running config as JSON, secrets as references only.
    fn config(&self) -> serde_json::Value;
    /// What a reload of `yaml` would answer. Applies, records and counts nothing.
    fn check(&self, yaml: &[u8]) -> ConfigCheck;
    /// One page of a connection's points and their last readings. `404` for an unknown
    /// connection.
    fn values(&self, connection: &str, query: &ValuesQuery) -> Result<ConnectionValues, ApiError>;
    /// The nodes of the source, through a temporary connector. Read-only. `501` when the connector
    /// cannot browse, `404` for an unknown connection.
    fn browse(
        &self,
        connection: &str,
    ) -> impl Future<Output = Result<BrowseResult, ApiError>> + Send;
    /// What the source says it is, through a temporary connector. Read-only. `501` when the
    /// connector cannot tell, `404` for an unknown connection.
    fn identity(
        &self,
        connection: &str,
    ) -> impl Future<Output = Result<IdentityResult, ApiError>> + Send;
    /// One read of `points` through a temporary connector. Read-only, not published.
    fn test_read(
        &self,
        connection: &str,
        points: Vec<String>,
    ) -> impl Future<Output = Result<TestReadResult, ApiError>> + Send;
    /// [`Self::test_read`] with one connection of `yaml`, a config that is not saved: `422` for
    /// an invalid one, `429` while another draft is tested.
    fn test_read_draft(
        &self,
        yaml: String,
        connection: String,
        points: Vec<String>,
    ) -> impl Future<Output = Result<TestReadResult, ApiError>> + Send;
    /// [`Self::browse`] with one connection of `yaml`, as [`Self::test_read_draft`].
    fn browse_draft(
        &self,
        yaml: String,
        connection: String,
    ) -> impl Future<Output = Result<BrowseResult, ApiError>> + Send;
    /// The names in the secret store.
    fn secrets(&self) -> Result<SecretList, ApiError>;
    /// Creates or replaces a secret of the store. `400` for a bad name or value.
    fn put_secret(&self, name: &str, value: &Secret) -> Result<(), ApiError>;
    /// Reloads the config file. `actor` is for the audit event.
    fn reload(&self, actor: &str) -> impl Future<Output = Result<ReloadResult, ApiError>> + Send;
}

/// `(method, path)` of every route, as in `openapi.yaml`.
pub const ROUTES: &[(&str, &str)] = &[
    ("get", "/healthz"),
    ("get", "/readyz"),
    ("get", "/v1/proof"),
    ("get", "/metrics"),
    ("get", "/v1/status"),
    ("get", "/v1/connections"),
    ("get", "/v1/connections/{id}"),
    ("post", "/v1/connections/{id}/test-read"),
    ("get", "/v1/connections/{id}/browse"),
    ("get", "/v1/connections/{id}/identity"),
    ("get", "/v1/connections/{id}/values"),
    ("get", "/v1/sinks"),
    ("get", "/v1/sinks/{id}"),
    ("get", "/v1/events"),
    ("get", "/v1/alarms"),
    ("get", "/v1/config"),
    ("post", "/v1/config/check"),
    ("post", "/v1/config/test-read"),
    ("post", "/v1/config/browse"),
    ("post", "/v1/reload"),
    ("get", "/v1/secrets"),
    ("put", "/v1/secrets/{name}"),
];

/// The bearer tokens of the API.
pub struct Tokens {
    /// Opens every route.
    pub api: String,
    /// Opens `GET /metrics` only.
    pub metrics: Option<String>,
}

impl From<String> for Tokens {
    fn from(api: String) -> Self {
        Self { api, metrics: None }
    }
}

struct App<S> {
    token: String,
    metrics_token: Option<String>,
    source: Arc<S>,
    /// When the last refusal was logged, and how many were not since.
    refused: Mutex<(Option<Instant>, u64)>,
    checking: Arc<Semaphore>,
}

impl<S> App<S> {
    /// One audit line a second for refused requests: anyone on this machine can cause them.
    fn denied(&self) {
        let Ok(mut refused) = self.refused.lock() else {
            return;
        };
        if refused
            .0
            .is_some_and(|at| at.elapsed() < Duration::from_secs(1))
        {
            refused.1 += 1;
            return;
        }
        let left_out = refused.1;
        *refused = (Some(Instant::now()), 0);
        tracing::warn!(target: "audit", action = "auth", result = "denied", left_out, "audit");
    }
}

/// A fresh random token: 32 bytes as 64 hex digits.
///
/// # Errors
/// Returns an error if the operating system has no random source.
pub fn generate_token() -> io::Result<String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Writes `token` to `path` with `mode`, replacing an older file or symlink.
///
/// # Errors
/// Returns an error if the file cannot be written.
pub fn write_token_file(path: &Path, token: &str, mode: u32) -> io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    // Remove first, so an old file with looser permissions is never reused.
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)?;
    // The umask narrows the mode given at creation; this sets it exactly.
    file.set_permissions(std::fs::Permissions::from_mode(mode))?;
    file.write_all(token.as_bytes())?;
    file.write_all(b"\n")
}

fn authorized(headers: &HeaderMap, token: &str) -> bool {
    let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let Some(given) = value.strip_prefix("Bearer ") else {
        return false;
    };
    given.as_bytes().ct_eq(token.as_bytes()).into()
}

async fn healthz() -> impl IntoResponse {
    axum::Json(serde_json::json!({ "status": "ok" }))
}

#[derive(Deserialize)]
struct Nonce {
    nonce: String,
}

/// Open: it shows that this process holds the token, without telling anything about it. A client
/// asks before it sends the token, on the same connection.
async fn proof<S: StatusSource>(
    State(app): State<Arc<App<S>>>,
    Query(Nonce { nonce }): Query<Nonce>,
) -> Response {
    match heptgon_config::api_proof::proof(&app.token, &nonce) {
        Some(proof) => axum::Json(serde_json::json!({ "proof": proof })).into_response(),
        None => StatusCode::BAD_REQUEST.into_response(),
    }
}

/// A short id of the token for audit events: first 8 hex digits of its SHA-256.
fn token_id(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    let hex: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("token:{hex}")
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
        axum::Json(
            serde_json::json!({ "error": "missing or invalid token", "code": "unauthorized" }),
        ),
    )
        .into_response()
}

/// Records one management event for the audit trail (a separate `audit` target, FR-M04).
/// `actor` is the short token id, never the token. Nothing from the request body goes in.
fn audit(actor: &str, action: &str, target: &str, result: &str) {
    tracing::info!(
        target: "audit",
        actor = %actor,
        action = %action,
        target = %target,
        result = %result,
        "audit"
    );
}

/// Checks the token, then runs `f`. A refused request is audited too.
macro_rules! guarded {
    ($app:expr, $headers:expr, $body:expr) => {{
        if !authorized(&$headers, &$app.token) {
            $app.denied();
            return unauthorized();
        }
        $body
    }};
}

/// Open, so without the token it does not tell the names of the sinks.
async fn readyz<S: StatusSource>(State(app): State<Arc<App<S>>>, headers: HeaderMap) -> Response {
    let mut r = app.source.readiness();
    if !authorized(&headers, &app.token) {
        for check in &mut r.checks {
            if let Some(kind) = check.name.find(':') {
                check.name.truncate(kind);
            }
        }
    }
    let code = if r.ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (code, axum::Json(r)).into_response()
}

/// Whether `headers` may read the metrics: the API token, or the token for the metrics.
fn reads_metrics<S>(app: &App<S>, headers: &HeaderMap) -> bool {
    authorized(headers, &app.token)
        || app
            .metrics_token
            .as_deref()
            .is_some_and(|token| authorized(headers, token))
}

async fn metrics<S: StatusSource>(State(app): State<Arc<App<S>>>, headers: HeaderMap) -> Response {
    if !reads_metrics(&app, &headers) {
        app.denied();
        return unauthorized();
    }
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        app.source.metrics(),
    )
        .into_response()
}

async fn status<S: StatusSource>(State(app): State<Arc<App<S>>>, headers: HeaderMap) -> Response {
    guarded!(
        app,
        headers,
        axum::Json(app.source.report()).into_response()
    )
}

async fn connections<S: StatusSource>(
    State(app): State<Arc<App<S>>>,
    headers: HeaderMap,
) -> Response {
    guarded!(
        app,
        headers,
        axum::Json(app.source.report().connections).into_response()
    )
}

async fn connection<S: StatusSource>(
    State(app): State<Arc<App<S>>>,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
) -> Response {
    guarded!(app, headers, {
        match app
            .source
            .report()
            .connections
            .into_iter()
            .find(|c| c.id == id)
        {
            Some(c) => axum::Json(c).into_response(),
            None => ApiError::not_found("connection").into_response(),
        }
    })
}

async fn values<S: StatusSource>(
    State(app): State<Arc<App<S>>>,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
    query: Result<Query<ValuesQuery>, QueryRejection>,
) -> Response {
    guarded!(app, headers, {
        let result = match query {
            Ok(Query(q)) if (1..=MAX_VALUES_LIMIT).contains(&q.limit) => app.source.values(&id, &q),
            _ => Err(ApiError::new(
                400,
                "invalid_request",
                format!("offset must be a number and limit 1 to {MAX_VALUES_LIMIT}"),
            )),
        };
        match result {
            Ok(r) => axum::Json(r).into_response(),
            Err(e) => e.into_response(),
        }
    })
}

async fn alarms<S: StatusSource>(State(app): State<Arc<App<S>>>, headers: HeaderMap) -> Response {
    guarded!(
        app,
        headers,
        axum::Json(app.source.alarms()).into_response()
    )
}

async fn quality<S: StatusSource>(State(app): State<Arc<App<S>>>, headers: HeaderMap) -> Response {
    guarded!(
        app,
        headers,
        axum::Json(app.source.quality()).into_response()
    )
}

async fn events<S: StatusSource>(
    State(app): State<Arc<App<S>>>,
    headers: HeaderMap,
    query: Result<Query<EventsQuery>, QueryRejection>,
) -> Response {
    guarded!(app, headers, {
        match query {
            Ok(Query(q)) => axum::Json(app.source.events(q.after)).into_response(),
            Err(_) => {
                ApiError::new(400, "invalid_request", "after must be a number").into_response()
            }
        }
    })
}

async fn browse<S: StatusSource>(
    State(app): State<Arc<App<S>>>,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
) -> Response {
    guarded!(app, headers, {
        let result = app.source.browse(&id).await;
        audit(
            &token_id(&app.token),
            "browse",
            &id,
            if result.is_ok() { "ok" } else { "failed" },
        );
        match result {
            Ok(r) => axum::Json(r).into_response(),
            Err(e) => e.into_response(),
        }
    })
}

async fn identity<S: StatusSource>(
    State(app): State<Arc<App<S>>>,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
) -> Response {
    guarded!(app, headers, {
        let result = app.source.identity(&id).await;
        audit(
            &token_id(&app.token),
            "identity",
            &id,
            if result.is_ok() { "ok" } else { "failed" },
        );
        match result {
            Ok(r) => axum::Json(r).into_response(),
            Err(e) => e.into_response(),
        }
    })
}

async fn sinks<S: StatusSource>(State(app): State<Arc<App<S>>>, headers: HeaderMap) -> Response {
    guarded!(
        app,
        headers,
        axum::Json(app.source.report().sinks).into_response()
    )
}

async fn sink<S: StatusSource>(
    State(app): State<Arc<App<S>>>,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
) -> Response {
    guarded!(app, headers, {
        match app.source.report().sinks.into_iter().find(|c| c.id == id) {
            Some(c) => axum::Json(c).into_response(),
            None => ApiError::not_found("sink").into_response(),
        }
    })
}

async fn config<S: StatusSource>(State(app): State<Arc<App<S>>>, headers: HeaderMap) -> Response {
    guarded!(app, headers, {
        audit(&token_id(&app.token), "config-view", "", "ok");
        axum::Json(app.source.config()).into_response()
    })
}

async fn config_check<S: StatusSource>(
    State(app): State<Arc<App<S>>>,
    headers: HeaderMap,
    body: Result<axum::body::Bytes, BytesRejection>,
) -> Response {
    guarded!(app, headers, {
        let actor = token_id(&app.token);
        match body {
            Ok(body) => {
                // It parses the file and reads the files it names: not on an async worker.
                let source = Arc::clone(&app.source);
                // One at a time. A caller that gives up leaves the queue; a check that has
                // started keeps its turn until it ends.
                let turn = Arc::clone(&app.checking).acquire_owned().await;
                let check = tokio::task::spawn_blocking(move || {
                    let _turn = turn;
                    source.check(&body)
                })
                .await;
                let ok = check
                    .as_ref()
                    .is_ok_and(|c| c.diagnostics.is_empty() && c.refused.is_none());
                audit(&actor, "config-check", "", if ok { "ok" } else { "failed" });
                match check {
                    Ok(check) => axum::Json(check).into_response(),
                    Err(_) => {
                        ApiError::new(500, "internal", "the check did not finish").into_response()
                    }
                }
            }
            Err(rejection) => {
                audit(&actor, "config-check", "", "failed");
                let status = rejection.status();
                let message = if status == StatusCode::PAYLOAD_TOO_LARGE {
                    format!("the body must be at most {MAX_CONFIG_BYTES} bytes")
                } else {
                    "cannot read the body".to_owned()
                };
                ApiError::new(status.as_u16(), "invalid_request", message).into_response()
            }
        }
    })
}

async fn secrets<S: StatusSource>(State(app): State<Arc<App<S>>>, headers: HeaderMap) -> Response {
    guarded!(app, headers, {
        let source = Arc::clone(&app.source);
        // It reads a directory: not on an async worker.
        let listed = tokio::task::spawn_blocking(move || source.secrets())
            .await
            .unwrap_or_else(|_| Err(ApiError::new(500, "internal", "the list did not finish")));
        match listed {
            Ok(r) => axum::Json(r).into_response(),
            Err(e) => e.into_response(),
        }
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PutSecret {
    value: String,
}

async fn put_secret<S: StatusSource>(
    State(app): State<Arc<App<S>>>,
    headers: HeaderMap,
    name: Result<UrlPath<String>, PathRejection>,
    body: Result<axum::body::Bytes, BytesRejection>,
) -> Response {
    guarded!(app, headers, {
        let name = name.map_or_else(|_| String::new(), |UrlPath(n)| n);
        // A refused name is not logged: it may be anything, even a value sent to the wrong place.
        let target = if valid_secret_name(&name) {
            name.clone()
        } else {
            String::new()
        };
        // Fixed texts only: a parser's message can quote the body.
        let value = match body {
            Ok(body) => serde_json::from_slice::<PutSecret>(&body)
                .map(|b| Secret::new(b.value))
                .map_err(|_| {
                    ApiError::new(400, "invalid_request", "body must be {\"value\": \"...\"}")
                }),
            Err(rejection) => Err(ApiError::new(
                rejection.status().as_u16(),
                "invalid_request",
                "cannot read the body",
            )),
        };
        let result = match value {
            Ok(value) => {
                let source = Arc::clone(&app.source);
                // It writes and syncs files: not on an async worker.
                tokio::task::spawn_blocking(move || source.put_secret(&name, &value))
                    .await
                    .unwrap_or_else(|_| {
                        Err(ApiError::new(500, "internal", "the write did not finish"))
                    })
            }
            Err(e) => Err(e),
        };
        audit(
            &token_id(&app.token),
            "secret-set",
            &target,
            if result.is_ok() { "ok" } else { "failed" },
        );
        match result {
            Ok(()) => StatusCode::NO_CONTENT.into_response(),
            Err(e) => e.into_response(),
        }
    })
}

/// Most points one test read may ask for.
pub const MAX_TEST_READ_POINTS: usize = 50;

async fn test_read<S: StatusSource>(
    State(app): State<Arc<App<S>>>,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
    body: axum::body::Bytes,
) -> Response {
    guarded!(app, headers, {
        let request: TestReadRequest = if body.is_empty() {
            TestReadRequest::default()
        } else {
            match serde_json::from_slice(&body) {
                Ok(r) => r,
                Err(_) => {
                    return ApiError::new(
                        400,
                        "invalid_request",
                        "body must be {\"points\": [...]}",
                    )
                    .into_response();
                }
            }
        };
        if request.points.len() > MAX_TEST_READ_POINTS {
            return ApiError::new(
                400,
                "invalid_request",
                format!("at most {MAX_TEST_READ_POINTS} points per test read"),
            )
            .into_response();
        }
        let actor = token_id(&app.token);
        let result = app.source.test_read(&id, request.points).await;
        tracing::info!(
            target: "audit",
            actor = %actor,
            action = "test-read",
            target = %id,
            result = if result.is_ok() { "ok" } else { "failed" },
            "audit"
        );
        match result {
            Ok(r) => axum::Json(r).into_response(),
            Err(e) => e.into_response(),
        }
    })
}

/// Largest body of the draft calls: a config of [`MAX_CONFIG_BYTES`] with its line breaks and
/// quotes escaped, and the rest.
const MAX_DRAFT_BODY_BYTES: usize = 2 * 1024 * 1024 + 16 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftTestRead {
    yaml: String,
    connection: String,
    #[serde(default)]
    points: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftBrowse {
    yaml: String,
    connection: String,
}

/// The body of a draft call. Fixed texts only: a parser's message can quote the body.
fn draft_body<T: serde::de::DeserializeOwned>(
    body: Result<axum::body::Bytes, BytesRejection>,
    shape: &str,
) -> Result<T, ApiError> {
    let body = body.map_err(|rejection| {
        ApiError::new(
            rejection.status().as_u16(),
            "invalid_request",
            "cannot read the body",
        )
    })?;
    serde_json::from_slice(&body)
        .map_err(|_| ApiError::new(400, "invalid_request", format!("body must be {shape}")))
}

/// A connection id from a request body as an audit target: empty unless it looks like one.
fn audit_target(id: &str) -> &str {
    let named = id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if named { id } else { "" }
}

fn answer<T: Serialize>(
    app_token: &str,
    action: &str,
    id: &str,
    r: Result<T, ApiError>,
) -> Response {
    audit(
        &token_id(app_token),
        action,
        audit_target(id),
        if r.is_ok() { "ok" } else { "failed" },
    );
    match r {
        Ok(r) => axum::Json(r).into_response(),
        Err(e) => e.into_response(),
    }
}

async fn draft_test_read<S: StatusSource>(
    State(app): State<Arc<App<S>>>,
    headers: HeaderMap,
    body: Result<axum::body::Bytes, BytesRejection>,
) -> Response {
    guarded!(app, headers, {
        let shape = "{\"yaml\": \"...\", \"connection\": \"...\", \"points\": [...]}";
        let mut id = String::new();
        let result = match draft_body::<DraftTestRead>(body, shape) {
            Ok(r) if r.points.len() > MAX_TEST_READ_POINTS => Err(ApiError::new(
                400,
                "invalid_request",
                format!("at most {MAX_TEST_READ_POINTS} points per test read"),
            )),
            Ok(r) => {
                id.clone_from(&r.connection);
                app.source
                    .test_read_draft(r.yaml, r.connection, r.points)
                    .await
            }
            Err(e) => Err(e),
        };
        answer(&app.token, "draft-test-read", &id, result)
    })
}

async fn draft_browse<S: StatusSource>(
    State(app): State<Arc<App<S>>>,
    headers: HeaderMap,
    body: Result<axum::body::Bytes, BytesRejection>,
) -> Response {
    guarded!(app, headers, {
        let shape = "{\"yaml\": \"...\", \"connection\": \"...\"}";
        let mut id = String::new();
        let result = match draft_body::<DraftBrowse>(body, shape) {
            Ok(r) => {
                id.clone_from(&r.connection);
                app.source.browse_draft(r.yaml, r.connection).await
            }
            Err(e) => Err(e),
        };
        answer(&app.token, "draft-browse", &id, result)
    })
}

async fn reload<S: StatusSource>(State(app): State<Arc<App<S>>>, headers: HeaderMap) -> Response {
    guarded!(app, headers, {
        let actor = token_id(&app.token);
        match app.source.reload(&actor).await {
            Ok(r) => axum::Json(r).into_response(),
            Err(e) => e.into_response(),
        }
    })
}

/// Open connections at once. All clients are on this machine.
const MAX_CONNECTIONS: usize = 64;
/// Time for a request head, also between two requests of one connection.
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);

/// Refuses a request without the token before its body is read.
async fn token_first<S: StatusSource>(
    State(app): State<Arc<App<S>>>,
    request: Request,
    next: Next,
) -> Response {
    let allowed = if request.uri().path() == "/metrics" {
        reads_metrics(&app, request.headers())
    } else {
        authorized(request.headers(), &app.token)
    };
    if !allowed {
        app.denied();
        return unauthorized();
    }
    next.run(request).await
}

/// The router, for tests and for [`serve`].
pub fn router<S: StatusSource>(tokens: impl Into<Tokens>, source: Arc<S>) -> Router {
    let tokens = tokens.into();
    let app = Arc::new(App {
        token: tokens.api,
        metrics_token: tokens.metrics,
        source,
        refused: Mutex::new((None, 0)),
        checking: Arc::new(Semaphore::new(1)),
    });
    Router::new()
        .route("/metrics", get(metrics::<S>))
        .route("/v1/status", get(status::<S>))
        .route("/v1/connections", get(connections::<S>))
        .route("/v1/connections/{id}", get(connection::<S>))
        .route("/v1/connections/{id}/test-read", post(test_read::<S>))
        .route("/v1/connections/{id}/browse", get(browse::<S>))
        .route("/v1/connections/{id}/identity", get(identity::<S>))
        .route("/v1/connections/{id}/values", get(values::<S>))
        .route("/v1/sinks", get(sinks::<S>))
        .route("/v1/sinks/{id}", get(sink::<S>))
        .route("/v1/events", get(events::<S>))
        .route("/v1/alarms", get(alarms::<S>))
        .route("/v1/quality", get(quality::<S>))
        .route("/v1/config", get(config::<S>))
        .route(
            "/v1/config/check",
            post(config_check::<S>).layer(DefaultBodyLimit::max(
                usize::try_from(MAX_CONFIG_BYTES).unwrap_or(usize::MAX),
            )),
        )
        .route(
            "/v1/config/test-read",
            post(draft_test_read::<S>).layer(DefaultBodyLimit::max(MAX_DRAFT_BODY_BYTES)),
        )
        .route(
            "/v1/config/browse",
            post(draft_browse::<S>).layer(DefaultBodyLimit::max(MAX_DRAFT_BODY_BYTES)),
        )
        .route("/v1/reload", post(reload::<S>))
        .route("/v1/secrets", get(secrets::<S>))
        .route(
            "/v1/secrets/{name}",
            put(put_secret::<S>).layer(DefaultBodyLimit::max(MAX_SECRET_BODY_BYTES)),
        )
        .route_layer(from_fn_with_state(Arc::clone(&app), token_first::<S>))
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz::<S>))
        .route("/v1/proof", get(proof::<S>))
        .with_state(app)
}

/// Serves the API on `listener` until `shutdown` completes.
///
/// # Errors
/// Returns an error if the server fails.
pub async fn serve<S: StatusSource>(
    listener: TcpListener,
    tokens: impl Into<Tokens>,
    source: Arc<S>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let app = router(tokens, source);
    let (stopping, stopped) = watch::channel(false);
    let mut connections = JoinSet::new();
    let mut shutdown = pin!(shutdown);
    loop {
        tokio::select! {
            // In this order, so that a connection that has ended does not count for a new one.
            biased;
            () = &mut shutdown => break,
            Some(_) = connections.join_next() => {}
            accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => {
                match accepted {
                    Ok((stream, _)) => {
                        connections.spawn(serve_connection(stream, app.clone(), stopped.clone()));
                    }
                    // Out of descriptors, for example: wait instead of spinning.
                    Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                }
            }
        }
    }
    drop(listener);
    let _ = stopping.send(true);
    while connections.join_next().await.is_some() {}
    Ok(())
}

async fn serve_connection(stream: TcpStream, app: Router, mut stopped: watch::Receiver<bool>) {
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_TIMEOUT)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(app));
    let mut connection = pin!(connection);
    let stopping = async {
        let _ = stopped.changed().await;
    };
    tokio::select! {
        _ = connection.as_mut() => return,
        () = stopping => connection.as_mut().graceful_shutdown(),
    }
    let _ = connection.await;
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    #[derive(Default)]
    struct Fixed {
        not_ready: bool,
    }

    impl StatusSource for Fixed {
        fn secrets(&self) -> Result<SecretList, ApiError> {
            Ok(SecretList {
                dir: "/s".into(),
                names: vec!["a".into()],
            })
        }
        fn put_secret(&self, name: &str, value: &Secret) -> Result<(), ApiError> {
            match valid_secret_name(name) && value.expose() != "no" {
                true => Ok(()),
                false => Err(ApiError::new(400, "invalid_request", "refused")),
            }
        }
        fn values(
            &self,
            connection: &str,
            query: &ValuesQuery,
        ) -> Result<ConnectionValues, ApiError> {
            if connection != "c1" {
                return Err(ApiError::not_found("connection"));
            }
            Ok(ConnectionValues {
                connection: connection.to_owned(),
                now: format!("{}|{}|{}", query.q, query.offset, query.limit),
                total: 0,
                values: vec![],
            })
        }
        fn events(&self, after: u64) -> EventPage {
            EventPage {
                epoch: "9f3c2a1b4d5e6f70".into(),
                now: format!("after={after}"),
                oldest: 0,
                events: vec![],
            }
        }
        fn alarms(&self) -> AlarmPage {
            AlarmPage { alarms: vec![] }
        }
        fn quality(&self) -> QualityReport {
            QualityReport {
                since: String::new(),
                points: vec![],
            }
        }
        fn metrics(&self) -> String {
            "# TYPE x gauge\nx 1\n".into()
        }
        fn readiness(&self) -> Readiness {
            let check = |name: &str| Check {
                name: name.into(),
                ok: !self.not_ready,
                detail: None,
            };
            Readiness::from_checks(vec![check("config"), check("sink:secret-customer")])
        }
        fn config(&self) -> serde_json::Value {
            serde_json::json!({ "node": { "id": "edge-01" } })
        }
        async fn identity(&self, connection: &str) -> Result<IdentityResult, ApiError> {
            match connection {
                "c1" => Ok(IdentityResult {
                    connection: "c1".into(),
                    model: Some("PLC-1".into()),
                    ..IdentityResult::default()
                }),
                _ => Err(ApiError::not_found("connection")),
            }
        }
        async fn browse(&self, connection: &str) -> Result<BrowseResult, ApiError> {
            match connection {
                "c1" => Ok(BrowseResult {
                    connection: "c1".into(),
                    nodes: vec![BrowseEntry {
                        address: "ns=2;s=Temp".into(),
                        name: "Temp".into(),
                        data_type: None,
                    }],
                }),
                "nobrowse" => Err(ApiError::new(
                    501,
                    "not_supported",
                    "browse is not supported",
                )),
                _ => Err(ApiError::not_found("connection")),
            }
        }
        async fn test_read(
            &self,
            connection: &str,
            points: Vec<String>,
        ) -> Result<TestReadResult, ApiError> {
            if connection != "c1" {
                return Err(ApiError::not_found("connection"));
            }
            Ok(TestReadResult {
                connection: connection.to_owned(),
                results: points
                    .into_iter()
                    .map(|p| TestReading {
                        point: p,
                        quality: "good".into(),
                        reason: None,
                        value: Some(serde_json::json!(1)),
                    })
                    .collect(),
            })
        }
        async fn test_read_draft(
            &self,
            yaml: String,
            connection: String,
            points: Vec<String>,
        ) -> Result<TestReadResult, ApiError> {
            let mut r = self.test_read("c1", points).await?;
            r.connection = format!("{connection}:{}", yaml.len());
            Ok(r)
        }
        async fn browse_draft(
            &self,
            yaml: String,
            connection: String,
        ) -> Result<BrowseResult, ApiError> {
            if yaml == "bad" {
                let mut e = ApiError::new(422, "reload_invalid", "invalid");
                e.diagnostics.push(DiagnosticReport {
                    path: "node".into(),
                    line: Some(1),
                    column: None,
                    message: "missing".into(),
                });
                return Err(e);
            }
            self.browse(&connection).await
        }
        async fn reload(&self, _actor: &str) -> Result<ReloadResult, ApiError> {
            Err(ApiError::new(
                409,
                "reload_busy",
                "another reload is running",
            ))
        }
        fn check(&self, yaml: &[u8]) -> ConfigCheck {
            if yaml == b"thread" {
                return ConfigCheck {
                    refused: Some(format!("{:?}", std::thread::current().id())),
                    ..ConfigCheck::default()
                };
            }
            ConfigCheck {
                refused: Some(format!("{} bytes", yaml.len())),
                ..ConfigCheck::default()
            }
        }
        fn report(&self) -> Report {
            Report {
                status: "ok".into(),
                node: "edge-01".into(),
                version: "0.1.0".into(),
                epoch: "9f3c2a1b4d5e6f70".into(),
                started: "2026-12-19T00:00:00.000Z".into(),
                now: "2026-12-19T00:00:01.000Z".into(),
                connections: vec![],
                sinks: vec![],
            }
        }
    }

    async fn get_raw(
        addr: std::net::SocketAddr,
        path: &str,
        auth: Option<&str>,
    ) -> (u16, String, String) {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let auth = auth
            .map(|t| format!("Authorization: {t}\r\n"))
            .unwrap_or_default();
        s.write_all(
            format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{auth}\r\n").as_bytes(),
        )
        .await
        .unwrap();
        let mut buf = String::new();
        s.read_to_string(&mut buf).await.unwrap();
        let (head, body) = buf.split_once("\r\n\r\n").unwrap();
        let code = head.split(' ').nth(1).unwrap().parse().unwrap();
        (code, head.to_lowercase(), body.to_owned())
    }

    async fn post_raw(
        addr: std::net::SocketAddr,
        path: &str,
        auth: Option<&str>,
        body: &str,
    ) -> (u16, String, String) {
        send_raw(addr, "POST", path, auth, body).await
    }

    async fn send_raw(
        addr: std::net::SocketAddr,
        method: &str,
        path: &str,
        auth: Option<&str>,
        body: &str,
    ) -> (u16, String, String) {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let auth = auth
            .map(|t| format!("Authorization: {t}\r\n"))
            .unwrap_or_default();
        s.write_all(
            format!(
                "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut buf = String::new();
        s.read_to_string(&mut buf).await.unwrap();
        let (head, body) = buf.split_once("\r\n\r\n").unwrap();
        let code = head.split(' ').nth(1).unwrap().parse().unwrap();
        (code, head.to_lowercase(), body.to_owned())
    }

    async fn start(token: &str) -> (std::net::SocketAddr, tokio::sync::oneshot::Sender<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(serve(
            listener,
            token.to_owned(),
            Arc::new(Fixed::default()),
            async move {
                let _ = rx.await;
            },
        ));
        (addr, tx)
    }

    #[test]
    fn the_router_and_openapi_yaml_agree() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../schemas/api/openapi.yaml"
        ))
        .unwrap();
        let doc: serde_json::Value = serde_saphyr::from_str(&text).unwrap();
        let mut declared: Vec<(String, String)> = doc["paths"]
            .as_object()
            .unwrap()
            .iter()
            .flat_map(|(path, item)| {
                item.as_object()
                    .unwrap()
                    .keys()
                    .filter(|k| ["get", "post", "put", "patch", "delete"].contains(&k.as_str()))
                    .map(|m| (m.clone(), path.clone()))
                    .collect::<Vec<_>>()
            })
            .collect();
        let mut served: Vec<(String, String)> = ROUTES
            .iter()
            .map(|(m, p)| ((*m).to_owned(), (*p).to_owned()))
            .collect();
        declared.sort();
        served.sort();
        assert_eq!(declared, served);
        // No write or control method exists anywhere (FR-M07). The only PUT keeps a secret of the
        // daemon itself (FR-U06).
        assert!(declared.iter().all(|(m, p)| {
            m == "get" || m == "post" || (m == "put" && p == "/v1/secrets/{name}")
        }));
        assert!(
            declared.iter().filter(|(m, _)| m == "post").all(|(_, p)| {
                p == "/v1/reload"
                    || p == "/v1/config/check"
                    || p == "/v1/config/browse"
                    || p.ends_with("/test-read")
            }),
            "the only POST routes are reload, config check, test-read and browse of a draft"
        );
    }

    #[tokio::test]
    async fn a_config_check_does_not_run_on_an_async_worker() {
        let (addr, _stop) = start("secret").await;
        let (_, _, body) =
            post_raw(addr, "/v1/config/check", Some("Bearer secret"), "thread").await;
        let check: ConfigCheck = serde_json::from_str(&body).unwrap();
        // This test's runtime has one worker: the current thread.
        let worker = format!("{:?}", std::thread::current().id());
        assert_ne!(check.refused, Some(worker));
    }

    #[tokio::test]
    async fn a_broken_body_is_not_called_too_large() {
        let (addr, _stop) = start("secret").await;
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(
            b"POST /v1/config/check HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\
              Authorization: Bearer secret\r\nContent-Length: 10\r\n\r\nab",
        )
        .await
        .unwrap();
        s.shutdown().await.unwrap();
        let mut answer = String::new();
        s.read_to_string(&mut answer).await.unwrap();
        assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
        assert!(!answer.contains("at most"), "{answer}");
    }

    #[tokio::test]
    async fn a_config_check_takes_a_body_up_to_the_config_limit() {
        let (addr, _stop) = start("secret").await;
        let auth = Some("Bearer secret");
        let max = usize::try_from(heptgon_config::MAX_CONFIG_BYTES).unwrap();
        let (code, _, body) = post_raw(addr, "/v1/config/check", auth, &"x".repeat(max)).await;
        assert_eq!(code, 200, "{body}");
        let check: ConfigCheck = serde_json::from_str(&body).unwrap();
        assert_eq!(check.refused, Some(format!("{max} bytes")));
        let (code, _, _) = post_raw(addr, "/v1/config/check", auth, &"x".repeat(max + 1)).await;
        assert_eq!(code, 413);
        let (code, _, _) = post_raw(addr, "/v1/config/check", None, "a: 1").await;
        assert_eq!(code, 401);
    }

    #[tokio::test]
    async fn a_request_without_the_token_is_refused_before_its_body() {
        let (addr, _stop) = start("secret").await;
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        // The body never comes: the answer must not wait for it.
        s.write_all(b"POST /v1/config/check HTTP/1.1\r\nHost: x\r\nContent-Length: 100\r\n\r\n")
            .await
            .unwrap();
        let mut start = [0u8; 12];
        let read = s.read_exact(&mut start);
        tokio::time::timeout(std::time::Duration::from_secs(5), read)
            .await
            .expect("an answer without the body")
            .unwrap();
        assert_eq!(&start, b"HTTP/1.1 401");
    }

    #[tokio::test]
    async fn every_route_but_the_probes_needs_the_token() {
        let (addr, _stop) = start("secret").await;
        for (method, path) in ROUTES {
            let path = path.replace("{id}", "c1").replace("{name}", "a");
            let method = method.to_uppercase();
            let (code, _, _) = send_raw(addr, &method, &path, None, "").await;
            let open = ["/healthz", "/readyz", "/v1/proof"].contains(&path.as_str());
            assert_eq!(code == 401, !open, "{method} {path} -> {code}");
        }
    }

    #[tokio::test]
    async fn secrets_are_listed_and_set_with_a_bounded_body() {
        let (addr, _stop) = start("t").await;
        let a = Some("Bearer t");
        let (code, _, body) = get_raw(addr, "/v1/secrets", a).await;
        assert_eq!(
            (code, body.as_str()),
            (200, r#"{"dir":"/s","names":["a"]}"#)
        );
        let put = |path: &'static str, auth, body: String| async move {
            send_raw(addr, "PUT", path, auth, &body).await
        };
        let ok = put("/v1/secrets/a", a, r#"{"value":"v"}"#.into()).await;
        assert_eq!((ok.0, ok.2.as_str()), (204, ""));
        // Every byte of the longest value may be written as a six character escape.
        let long = format!(r#"{{"value":"{}"}}"#, "\\u0061".repeat(4096));
        assert_eq!(put("/v1/secrets/a", a, long).await.0, 204);
        let huge = format!(r#"{{"value":"{}"}}"#, "x".repeat(MAX_SECRET_BODY_BYTES));
        let (code, _, body) = put("/v1/secrets/a", a, huge).await;
        assert_eq!(code, 413);
        assert!(body.contains("invalid_request"), "{body}");
        for bad in ["", "v", r#"{"value":1}"#, r#"{"value":"no"}"#] {
            let (code, _, body) = put("/v1/secrets/a", a, bad.into()).await;
            assert_eq!(code, 400, "{bad}");
            assert!(body.contains("invalid_request"), "{body}");
        }
        // A path that is not UTF-8 is refused only after the token check.
        assert_eq!(put("/v1/secrets/%FF", None, String::new()).await.0, 401);
        assert_eq!(put("/v1/secrets/%FF", a, String::new()).await.0, 400);
    }

    #[tokio::test]
    async fn a_draft_is_read_and_browsed_from_a_bounded_json_body() {
        let (addr, _stop) = start("t").await;
        let a = Some("Bearer t");
        let body = r#"{"yaml":"a: 1","connection":"c1","points":["p"]}"#;
        let (code, _, answer) = post_raw(addr, "/v1/config/test-read", a, body).await;
        assert_eq!(code, 200, "{answer}");
        let r: TestReadResult = serde_json::from_str(&answer).unwrap();
        assert_eq!((r.connection.as_str(), r.results.len()), ("c1:4", 1));
        let body = r#"{"yaml":"a: 1","connection":"c1"}"#;
        let (code, _, answer) = post_raw(addr, "/v1/config/browse", a, body).await;
        assert_eq!(code, 200, "{answer}");
        let body = r#"{"yaml":"bad","connection":"c1"}"#;
        let (code, _, answer) = post_raw(addr, "/v1/config/browse", a, body).await;
        assert_eq!(code, 422);
        assert!(answer.contains("\"diagnostics\""), "{answer}");

        let many = format!(
            r#"{{"yaml":"a","connection":"c1","points":{:?}}}"#,
            vec!["p"; MAX_TEST_READ_POINTS + 1]
        );
        for path in ["/v1/config/test-read", "/v1/config/browse"] {
            for bad in [
                "",
                "hunter2",
                r#"{"yaml":"hunter2"}"#,
                r#"{"yaml":1,"connection":"c1"}"#,
                r#"{"yaml":"a","connection":"c1","hunter2":1}"#,
                many.as_str(),
            ] {
                let (code, _, answer) = post_raw(addr, path, a, bad).await;
                assert_eq!(code, 400, "{path} {bad}: {answer}");
                assert!(answer.contains("invalid_request"), "{answer}");
                assert!(!answer.contains("hunter2"), "{answer}");
            }
            let huge = "x".repeat(MAX_DRAFT_BODY_BYTES + 1);
            assert_eq!(post_raw(addr, path, a, &huge).await.0, 413, "{path}");
            assert_eq!(post_raw(addr, path, None, "{}").await.0, 401, "{path}");
        }
    }

    #[test]
    fn only_a_name_like_text_is_an_audit_target() {
        assert_eq!(audit_target("line1.plc_a-2"), "line1.plc_a-2");
        for odd in ["", "a b", "a\nb", "${env:X}", &"a".repeat(65)] {
            assert_eq!(audit_target(odd), "", "{odd:?}");
        }
    }

    #[tokio::test]
    async fn readyz_is_open_and_503_when_not_ready() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(
            listener,
            "t".to_owned(),
            Arc::new(Fixed { not_ready: true }),
            std::future::pending(),
        ));
        let (code, _, body) = get_raw(addr, "/readyz", None).await;
        assert_eq!(code, 503);
        let r: Readiness = serde_json::from_str(&body).unwrap();
        assert!(!r.ready && r.checks[0].name == "config");
        // Any local program can ask, so the names of the sinks are only for the token.
        assert!(!body.contains("secret-customer"), "{body}");
        assert_eq!(r.checks[1].name, "sink");
        let (code, _, body) = get_raw(addr, "/readyz", Some("Bearer t")).await;
        assert_eq!(code, 503);
        assert!(body.contains("sink:secret-customer"), "{body}");
    }

    #[tokio::test]
    async fn connections_sinks_config_browse_and_not_found() {
        let (addr, _stop) = start("t").await;
        let a = Some("Bearer t");
        assert_eq!(get_raw(addr, "/v1/connections", a).await.0, 200);
        assert_eq!(get_raw(addr, "/v1/connections/zz", a).await.0, 404);
        assert_eq!(get_raw(addr, "/v1/sinks", a).await.0, 200);
        assert_eq!(get_raw(addr, "/v1/sinks/zz", a).await.0, 404);
        let (code, _, body) = get_raw(addr, "/v1/config", a).await;
        assert_eq!(code, 200);
        assert!(body.contains("edge-01"));
        let (code, _, body) = get_raw(addr, "/v1/connections/c1/browse", a).await;
        assert_eq!(code, 200);
        let r: BrowseResult = serde_json::from_str(&body).unwrap();
        assert_eq!(r.nodes[0].address, "ns=2;s=Temp");
        let (code, _, body) = get_raw(addr, "/v1/connections/nobrowse/browse", a).await;
        assert_eq!(code, 501);
        assert!(body.contains("not_supported"));
        assert_eq!(get_raw(addr, "/v1/connections/zz/browse", a).await.0, 404);
        assert_eq!(
            get_raw(addr, "/v1/connections/c1/browse", None).await.0,
            401
        );
    }

    #[tokio::test]
    async fn test_read_validates_its_body_and_reload_reports_errors() {
        let (addr, _stop) = start("t").await;
        let a = Some("Bearer t");
        let (code, _, body) = post_raw(
            addr,
            "/v1/connections/c1/test-read",
            a,
            r#"{"points":["a","b"]}"#,
        )
        .await;
        assert_eq!(code, 200);
        let r: TestReadResult = serde_json::from_str(&body).unwrap();
        assert_eq!(r.results.len(), 2);
        let (code, _, _) = post_raw(addr, "/v1/connections/c1/test-read", a, "not json").await;
        assert_eq!(code, 400);
        let many = serde_json::json!({ "points": vec!["p"; 51] }).to_string();
        let (code, _, _) = post_raw(addr, "/v1/connections/c1/test-read", a, &many).await;
        assert_eq!(code, 400);
        assert_eq!(
            post_raw(addr, "/v1/connections/zz/test-read", a, "")
                .await
                .0,
            404
        );
        let (code, _, body) = post_raw(addr, "/v1/reload", a, "").await;
        assert_eq!(code, 409);
        assert!(body.contains("reload_busy"));
    }

    #[tokio::test]
    async fn events_need_the_token_and_take_after() {
        let (addr, _stop) = start("t0ken").await;
        let (code, _, _) = get_raw(addr, "/v1/events", None).await;
        assert_eq!(code, 401);
        for (path, after) in [("/v1/events", "after=0"), ("/v1/events?after=7", "after=7")] {
            let (code, _, body) = get_raw(addr, path, Some("Bearer t0ken")).await;
            assert_eq!(code, 200, "{body}");
            assert!(body.contains(after), "{body}");
        }
        let (code, _, body) = get_raw(addr, "/v1/events?after=x", Some("Bearer t0ken")).await;
        assert_eq!(code, 400);
        assert!(body.contains("invalid_request"), "{body}");
    }

    #[tokio::test]
    async fn values_need_the_token() {
        let (addr, _stop) = start("t").await;
        for path in [
            "/v1/connections/c1/values",
            "/v1/connections/c1/values?limit=0",
        ] {
            assert_eq!(get_raw(addr, path, None).await.0, 401, "{path}");
        }
    }

    #[tokio::test]
    async fn values_check_the_query_and_report_errors_as_json() {
        let (addr, _stop) = start("t").await;
        let a = Some("Bearer t");
        for (query, seen) in [
            ("", "|0|200"),
            ("?q=a%20b&offset=3&limit=1", "a b|3|1"),
            ("?limit=500", "|0|500"),
        ] {
            let path = format!("/v1/connections/c1/values{query}");
            let (code, _, body) = get_raw(addr, &path, a).await;
            assert_eq!(code, 200, "{query}");
            let r: ConnectionValues = serde_json::from_str(&body).unwrap();
            assert_eq!(r.now, seen);
        }
        for query in ["?limit=0", "?limit=501", "?limit=x", "?offset=-1"] {
            let path = format!("/v1/connections/c1/values{query}");
            let (code, _, body) = get_raw(addr, &path, a).await;
            assert_eq!(code, 400, "{query}");
            let e: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(e["code"], "invalid_request", "{query}");
        }
        assert_eq!(get_raw(addr, "/v1/connections/zz/values", a).await.0, 404);
    }

    #[test]
    fn token_ids_do_not_reveal_the_token() {
        let id = token_id("secret");
        assert!(id.starts_with("token:") && id.len() == "token:".len() + 8);
        assert!(!id.contains("secret"));
        assert_eq!(id, token_id("secret"));
        assert_ne!(id, token_id("secre"));
    }

    #[tokio::test]
    async fn healthz_needs_no_token() {
        let (addr, _stop) = start("secret").await;
        let (code, _, body) = get_raw(addr, "/healthz", None).await;
        assert_eq!((code, body.as_str()), (200, r#"{"status":"ok"}"#));
    }

    #[tokio::test]
    async fn status_requires_the_exact_bearer_token() {
        let (addr, _stop) = start("secret").await;
        for auth in [
            None,
            Some("Bearer wrong"),
            Some("Bearer secre"),
            Some("Bearer secret2"),
            Some("secret"),
            Some("Basic secret"),
        ] {
            let (code, head, body) = get_raw(addr, "/v1/status", auth).await;
            assert_eq!(code, 401, "{auth:?}");
            assert!(head.contains("www-authenticate: bearer"));
            assert!(!body.contains("secret"));
        }
        let (code, _, body) = get_raw(addr, "/v1/status", Some("Bearer secret")).await;
        assert_eq!(code, 200);
        let report: Report = serde_json::from_str(&body).unwrap();
        assert_eq!(
            (report.node.as_str(), report.status.as_str()),
            ("edge-01", "ok")
        );
    }

    #[tokio::test]
    async fn metrics_need_the_token_and_use_the_text_format() {
        let (addr, _stop) = start("secret").await;
        let (code, _, _) = get_raw(addr, "/metrics", None).await;
        assert_eq!(code, 401);
        let (code, head, body) = get_raw(addr, "/metrics", Some("Bearer secret")).await;
        assert_eq!(code, 200);
        assert!(
            head.contains("content-type: text/plain; version=0.0.4"),
            "{head}"
        );
        assert_eq!(body, "# TYPE x gauge\nx 1\n");
    }

    #[tokio::test]
    async fn the_metrics_token_opens_the_metrics_and_nothing_else() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let tokens = Tokens {
            api: "secret".into(),
            metrics: Some("only-metrics".into()),
        };
        let (_stop, stopped) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(serve(listener, tokens, Arc::new(Fixed::default()), async {
            let _ = stopped.await;
        }));
        let metrics = Some("Bearer only-metrics");
        assert_eq!(get_raw(addr, "/metrics", metrics).await.0, 200);
        let api = Some("Bearer secret");
        assert_eq!(get_raw(addr, "/metrics", api).await.0, 200);
        for path in ["/v1/status", "/v1/config", "/v1/secrets", "/v1/events"] {
            assert_eq!(get_raw(addr, path, metrics).await.0, 401, "{path}");
        }
        assert_eq!(post_raw(addr, "/v1/reload", metrics, "").await.0, 401);
        let (_, _, body) = get_raw(addr, "/readyz", metrics).await;
        assert!(!body.contains("secret-customer"), "{body}");
    }

    #[tokio::test]
    async fn unknown_paths_and_methods_are_rejected() {
        let (addr, _stop) = start("t").await;
        assert_eq!(get_raw(addr, "/v1/nothing", Some("Bearer t")).await.0, 404);
        assert_eq!(get_raw(addr, "/", None).await.0, 404);
        // A write method on a read route is refused.
        let (code, _, _) = post_raw(addr, "/v1/status", Some("Bearer t"), "").await;
        assert_eq!(code, 405);
    }

    #[test]
    fn tokens_are_random_hex_and_the_file_is_private() {
        let a = generate_token().unwrap();
        let b = generate_token().unwrap();
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);

        let dir = std::env::temp_dir().join(format!("heptgon-api-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("token");
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_token_file(&path, &a, 0o600).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), a);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_symlink_at_the_path_is_replaced_not_followed() {
        let dir = std::env::temp_dir().join(format!("heptgon-api-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (target, path) = (dir.join("target"), dir.join("token"));
        std::fs::write(&target, "untouched").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        write_token_file(&path, "fresh", 0o640).unwrap();
        let meta = std::fs::symlink_metadata(&path).unwrap();
        assert!(meta.is_file());
        assert_eq!(meta.permissions().mode() & 0o777, 0o640);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "fresh\n");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_connection_of_an_older_daemon_has_no_points_by_quality() {
        let mut json = serde_json::json!({
            "id": "c", "state": "online", "since": "t", "error_code": null, "points": 3,
        });
        let old: ConnectionReport = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(old.points_now, None);
        json["points_now"] =
            serde_json::json!({ "good": 1, "uncertain": 0, "bad": 0, "unread": 2 });
        let new: ConnectionReport = serde_json::from_value(json).unwrap();
        assert_eq!(new.points_now.unwrap().total(), 3);
    }

    #[test]
    fn verdict_is_degraded_unless_everything_is_up() {
        let online = ConnectionReport {
            id: "c".into(),
            state: "online".into(),
            since: String::new(),
            error_code: None,
            points: 1,
            down_since: None,
            reads: 0,
            read_errors: Default::default(),
            samples: SampleCounts::default(),
            points_now: None,
        };
        let retry = ConnectionReport {
            state: "retrying".into(),
            ..online.clone()
        };
        let up = SinkReport {
            id: "s".into(),
            kind: "mqtt-json".into(),
            sparkplug: None,
            connected: true,
            connects: 1,
            published: 0,
            acked: 0,
            rejected: 0,
            last_error: None,
            down_since: None,
            queue: QueueReport::default(),
        };
        let down = SinkReport {
            connected: false,
            ..up.clone()
        };
        assert_eq!(
            Report::verdict(std::slice::from_ref(&online), std::slice::from_ref(&up)),
            "ok"
        );
        assert_eq!(Report::verdict(&[retry], &[up]), "degraded");
        assert_eq!(Report::verdict(&[online], &[down]), "degraded");
    }
}
