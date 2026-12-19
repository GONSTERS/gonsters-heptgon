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

/// The kind of sink. Only the JSON UNS sink exists in Phase 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinkKind {
    /// JSON UNS over MQTT.
    MqttJson,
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
}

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
    /// Simulator settings (the only connector in Phase 1).
    pub sim: SimSettings,
    /// The points, in file order.
    pub points: Vec<PointConfig>,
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
