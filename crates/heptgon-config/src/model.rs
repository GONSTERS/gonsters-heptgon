//! The validated configuration. Every value here has passed all checks in [`Config::parse`](crate::Config::parse).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use heptgon_core::hierarchy::{AssetPath, Hierarchy, PointId, PointPath};
use heptgon_core::names::Segment;
use heptgon_core::topic::Namespace;
use heptgon_core::value::DataType;

use crate::secret::SecretRef;

/// Smallest accepted polling interval.
pub const MIN_INTERVAL_MS: u32 = 10;
/// Largest accepted polling interval (one hour).
pub const MAX_INTERVAL_MS: u32 = 3_600_000;
/// Default polling interval when neither the point nor its connection sets one.
pub const DEFAULT_INTERVAL_MS: u32 = 1_000;

/// A complete, validated configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// This node.
    pub node: NodeConfig,
    /// The sinks, in file order.
    pub sinks: Vec<SinkConfig>,
    /// The southbound connections, in file order.
    pub connections: Vec<ConnectionConfig>,
}

impl Config {
    /// The topic namespace for this node.
    #[must_use]
    pub fn namespace(&self) -> Namespace {
        Namespace::new(
            self.node.enterprise.clone(),
            self.node.site.clone(),
            self.node.hierarchy.clone(),
        )
    }
}

/// Settings of this node.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeConfig {
    /// Node id, used in status topics and logs.
    pub id: Segment,
    /// Enterprise level of the namespace.
    pub enterprise: Segment,
    /// Site level of the namespace.
    pub site: Segment,
    /// The levels below the site, ending in `asset`.
    pub hierarchy: Hierarchy,
    /// Management API settings.
    pub api: ApiConfig,
}

/// Management API settings (FR-M04). The API only listens on a loopback address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiConfig {
    /// Listen address. Always loopback.
    pub bind: SocketAddr,
    /// Where the API token is written. `None` selects the default location.
    pub token_file: Option<PathBuf>,
}

impl ApiConfig {
    /// Where the API token file is: `token_file`, else `$STATE_DIRECTORY/api-token` (set by
    /// systemd), else `./heptgon-api-token`.
    #[must_use]
    pub fn token_path(&self) -> PathBuf {
        if let Some(path) = &self.token_file {
            return path.clone();
        }
        match std::env::var("STATE_DIRECTORY") {
            // systemd may list several directories separated by ':'.
            Ok(dirs) if !dirs.is_empty() => {
                let first = dirs.split(':').next().unwrap_or_default();
                PathBuf::from(first).join("api-token")
            }
            _ => PathBuf::from("heptgon-api-token"),
        }
    }
}

/// The kind of sink. The two are separate sinks with separate queues and encoders (FR-S06).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinkKind {
    /// JSON UNS over MQTT.
    MqttJson,
    /// Sparkplug B v3.0 over MQTT.
    MqttSparkplug,
}

/// MQTT protocol version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MqttVersion {
    /// MQTT 3.1.1.
    V311,
    /// MQTT 5.
    V5,
}

/// Broker address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerUrl {
    /// Host name or IP address, without brackets.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// `true` for `mqtts://`.
    pub tls: bool,
}

/// One sink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinkConfig {
    /// Unique sink id.
    pub id: Segment,
    /// Sink kind.
    pub kind: SinkKind,
    /// Broker address.
    pub url: BrokerUrl,
    /// MQTT protocol version.
    pub mqtt_version: MqttVersion,
    /// Publish QoS, 0 to 2.
    pub qos: u8,
    /// MQTT client id. `None` means `heptgon-<node id>-<sink id>`.
    pub client_id: Option<String>,
    /// Broker user name.
    pub username: Option<String>,
    /// Broker password reference. Resolve it only when connecting.
    pub password: Option<SecretRef>,
    /// PEM file with the CA certificates that verify the broker.
    pub ca_file: Option<PathBuf>,
    /// Publish `data` messages retained (default `true`). `meta` and status are always retained.
    pub retain: bool,
    /// Seconds between node status heartbeats (default 30).
    pub heartbeat_s: u32,
    /// Add the connector name and address to `meta` payloads (default `false`).
    pub include_source_mapping: bool,
    /// The durable queue in front of this sink (FR-R01, FR-S06).
    pub queue: QueueSettings,
    /// Sparkplug identity and behaviour. `Some` exactly when `kind` is [`SinkKind::MqttSparkplug`].
    pub sparkplug: Option<SparkplugSettings>,
}

/// Settings only the Sparkplug B sink has (FR-S02, FR-S05, FR-S07).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SparkplugSettings {
    /// Sparkplug group id. Default `<enterprise>-<site>`.
    pub group_id: String,
    /// Sparkplug edge node id. Default the node id.
    pub edge_node_id: String,
    /// The primary host to wait for. `None`: do not wait.
    pub primary_host_id: Option<String>,
    /// At most one rebirth per this time.
    pub rebirth_min_interval: Duration,
}

/// Default time between rebirths a host may cause, in seconds.
pub const DEFAULT_REBIRTH_MIN_INTERVAL_S: u32 = 5;

/// What happens when a queue is full.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowPolicy {
    /// Drop the oldest records, keep the newest state.
    DropOldest,
    /// Reject new records, keep what is queued.
    DropNewest,
}

/// How often the queue forces data to disk (FR-R05).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsyncPolicy {
    /// After every append. Nothing acknowledged is lost on power loss.
    Always,
    /// At most this often. Up to this interval of records can be lost on power loss.
    Interval(Duration),
    /// Never explicitly. The operating system decides.
    Never,
}

/// Queue limits and delivery settings of one sink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueSettings {
    /// Directory of this queue. `None` selects `<state dir>/queues/<sink id>`.
    pub dir: Option<PathBuf>,
    /// Upper bound of stored bytes.
    pub max_bytes: u64,
    /// Records older than this are dropped.
    pub max_age: Duration,
    /// Policy when a limit is hit. Always chosen by the operator.
    pub overflow: OverflowPolicy,
    /// Durability policy.
    pub fsync: FsyncPolicy,
    /// Records handed to the MQTT client and not yet acknowledged.
    pub inflight: u32,
    /// Replay records per second, `0` for no limit. Live records are never limited.
    pub replay_max_msgs_per_s: u32,
}

/// Default queue size limit: 256 MiB.
pub const DEFAULT_QUEUE_BYTES: u64 = 256 * 1024 * 1024;
/// Smallest queue size limit: 64 KiB.
pub const MIN_QUEUE_BYTES: u64 = 64 * 1024;
/// Default maximum record age: 24 hours.
pub const DEFAULT_QUEUE_AGE_S: u64 = 24 * 3600;
/// Default fsync interval.
pub const DEFAULT_FSYNC_INTERVAL_MS: u32 = 1000;
/// Default delivery window.
pub const DEFAULT_INFLIGHT: u32 = 32;
/// Default replay rate.
pub const DEFAULT_REPLAY_MAX_MSGS_PER_S: u32 = 1000;

/// Default node status heartbeat.
pub const DEFAULT_HEARTBEAT_S: u32 = 30;

/// The connector that reads a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectorKind {
    /// The built-in simulator.
    Sim,
}

/// One southbound connection and its points.
#[derive(Debug, Clone, PartialEq)]
pub struct ConnectionConfig {
    /// Unique connection id.
    pub id: Segment,
    /// Connector kind.
    pub connector: ConnectorKind,
    /// The asset all its points belong to.
    pub asset: AssetPath,
    /// Default polling interval.
    pub interval: Duration,
    /// How reads are scheduled.
    pub schedule: ScheduleSettings,
    /// Simulator settings (the only connector in Phase 1).
    pub sim: SimSettings,
    /// The points, in file order.
    pub points: Vec<PointConfig>,
}

/// Poll scheduling of one connection (FR-C03).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduleSettings {
    /// Longest wait for one read call.
    pub timeout: Duration,
    /// Read calls running at the same time.
    pub max_inflight: u32,
    /// Read calls per second, `None` for no limit.
    pub max_reads_per_s: Option<u32>,
    /// Points per read call when the connector supports batches.
    pub max_batch: u32,
    /// First reads are spread over this time. `None` means the polling interval of each point.
    pub start_jitter: Option<Duration>,
}

/// Default read timeout.
pub const DEFAULT_TIMEOUT_MS: u32 = 5_000;
/// Default batch size.
pub const DEFAULT_MAX_BATCH: u32 = 100;

impl Default for ScheduleSettings {
    fn default() -> Self {
        Self {
            timeout: Duration::from_millis(u64::from(DEFAULT_TIMEOUT_MS)),
            max_inflight: 1,
            max_reads_per_s: None,
            max_batch: DEFAULT_MAX_BATCH,
            start_jitter: None,
        }
    }
}

/// A repeating fault: active for the last `duration` of every `every`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaultWindow {
    /// Length of one cycle.
    pub every: Duration,
    /// How long the fault lasts. Shorter than `every`.
    pub duration: Duration,
}

/// Settings of the simulator connector, including fault injection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimSettings {
    /// Seed of the `random` signal.
    pub seed: u64,
    /// Add source timestamps to readings.
    pub source_timestamps: bool,
    /// Drop the link periodically.
    pub disconnect: Option<FaultWindow>,
    /// Hang reads periodically.
    pub read_timeout: Option<FaultWindow>,
}

impl Default for SimSettings {
    fn default() -> Self {
        Self {
            seed: 1,
            source_timestamps: true,
            disconnect: None,
            read_timeout: None,
        }
    }
}

/// One point of a connection.
#[derive(Debug, Clone, PartialEq)]
pub struct PointConfig {
    /// Path below the asset.
    pub path: PointPath,
    /// Connector-specific address.
    pub address: String,
    /// The declared type. Values are converted to it exactly or the sample is marked bad.
    pub data_type: DataType,
    /// Engineering unit, for example `rpm`.
    pub unit: Option<String>,
    /// Polling interval of this point.
    pub interval: Duration,
    /// Free text for the `meta` payload.
    pub description: Option<String>,
    /// Expected value range for the `meta` payload. Informational: values are not clipped.
    pub range: Option<Range>,
    /// Value transforms of this point (FR-D05, FR-D06).
    pub transform: TransformSettings,
}

/// Optional transforms, applied in the order scale, bit, deadband (ADR-0007 order of `seq`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TransformSettings {
    /// `value * factor + offset`.
    pub scale: Option<Scale>,
    /// Suppress changes smaller than the band.
    pub deadband: Option<Deadband>,
    /// Republish an unchanged value after this long.
    pub heartbeat: Option<Duration>,
    /// Mark the point stale when the source is silent for this long.
    pub stale_after: Option<Duration>,
    /// Extract this bit of an integer as `bool`.
    pub bit: Option<u8>,
}

/// Linear scaling.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scale {
    /// Multiplier. Finite and not zero.
    pub factor: f64,
    /// Added after the multiplication. Finite.
    pub offset: f64,
}

/// A change threshold.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Deadband {
    /// Absolute change in the unit of the point.
    Abs(f64),
    /// Change as a percentage of the last published value.
    Percent(f64),
}

/// An informational value range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range {
    /// Lower bound, if any.
    pub min: Option<f64>,
    /// Upper bound, if any.
    pub max: Option<f64>,
}

impl ConnectionConfig {
    /// The id of `point` in this connection.
    #[must_use]
    pub fn point_id(&self, point: &PointConfig) -> PointId {
        PointId::new(self.asset.clone(), point.path.clone())
    }
}
