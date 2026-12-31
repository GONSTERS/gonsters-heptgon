//! The validated configuration. Every value here has passed all checks in [`Config::parse`](crate::Config::parse).

use std::collections::BTreeMap;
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
    /// Clock checks (FR-R08).
    pub time: TimeConfig,
    /// Warm standby of another gateway. `None`: this one always reads.
    pub standby: Option<StandbyConfig>,
    /// Who is told about problems. `None`: nobody.
    pub notify: Option<NotifySettings>,
    /// Whether points may be computed by a script (ADR-0058).
    pub allow_scripts: bool,
}

/// Where problems of the gateway are reported (NFR-06).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifySettings {
    /// An HTTP endpoint that gets each problem as JSON.
    pub webhook: Option<WebhookSettings>,
    /// A mail server that sends each problem.
    pub email: Option<EmailSettings>,
    /// CA file for the TLS of both.
    pub ca_file: Option<PathBuf>,
    /// How long a connection or output must be down before it is reported.
    pub after: Duration,
}

/// The webhook of [`NotifySettings`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookSettings {
    /// Server of the webhook.
    pub url: BrokerUrl,
    /// Path and query of the webhook.
    pub path: String,
    /// Bearer token.
    pub token: Option<SecretRef>,
}

/// The mail server of [`NotifySettings`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailSettings {
    /// Mail server.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// How the connection is protected.
    pub security: SmtpSecurity,
    /// User name and password of `AUTH PLAIN`.
    pub login: Option<(String, SecretRef)>,
    /// Sender address.
    pub from: String,
    /// Receivers, at least one.
    pub to: Vec<String>,
}

/// How a connection to a mail server is protected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtpSecurity {
    /// TLS from the first byte (`smtps://`).
    Tls,
    /// `STARTTLS`, and nothing else is sent without it (`smtp://`).
    StartTls,
    /// Not protected: only to this host.
    Plain,
}

/// What the gateway and source clocks are compared with (FR-R08).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeConfig {
    /// NTP server as `host:port`; `None` makes no request.
    pub ntp_server: Option<String>,
    /// Difference to the NTP server that is warned about.
    pub max_offset_ms: u64,
    /// Time between two questions to the server.
    pub interval_s: u64,
    /// Difference of source time and gateway time that is warned about.
    pub max_source_offset_s: u64,
}

/// The gateway that this one stands by for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandbyConfig {
    /// Its node id.
    pub of: Segment,
    /// How long it has to be away before this one takes over.
    pub takeover_after: Duration,
}

/// Management API settings (FR-M04). The API only listens on a loopback address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiConfig {
    /// Listen address. Always loopback.
    pub bind: SocketAddr,
    /// Where the API token is written. `None` selects the default location.
    pub token_file: Option<PathBuf>,
    /// A file with a second token that opens `GET /metrics` only, written by the administrator.
    pub metrics_token_file: Option<PathBuf>,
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
    /// JSON UNS messages in HTTPS POST requests.
    HttpPush,
    /// Samples as InfluxDB line protocol.
    InfluxDb,
    /// Samples as rows of a PostgreSQL or TimescaleDB table.
    Postgres,
    /// Samples as rows of a Microsoft SQL Server or Azure SQL table.
    Mssql,
    /// Samples as CSV or Parquet files, in a folder or in S3.
    File,
    /// The messages of JSON UNS to an AMQP 0-9-1 exchange, as of RabbitMQ.
    Amqp,
    /// JSON UNS messages as records of a Kafka topic.
    Kafka,
    /// A read-only OPC UA server with the last value of each point.
    OpcUaServer,
}

impl SinkKind {
    /// `true` for the two kinds that publish to an MQTT broker.
    #[must_use]
    pub const fn is_mqtt(self) -> bool {
        matches!(self, Self::MqttJson | Self::MqttSparkplug)
    }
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

impl BrokerUrl {
    /// `true` if a password sent to this broker can be read on the network.
    #[must_use]
    pub fn leaks_passwords(&self) -> bool {
        !self.tls && !is_this_host(&self.host)
    }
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
    /// PEM client certificate for mutual TLS.
    pub client_cert_file: Option<PathBuf>,
    /// PEM private key of the client certificate.
    pub client_key_file: Option<PathBuf>,
    /// Publish `data` messages retained (default `true`). `meta` and status are always retained.
    pub retain: bool,
    /// Publish the last values again as retained messages after a reconnect (default `true`).
    pub retained_refresh: bool,
    /// Seconds between node status heartbeats (default 30).
    pub heartbeat_s: u32,
    /// Add the connector name and address to `meta` payloads (default `false`).
    pub include_source_mapping: bool,
    /// The durable queue in front of this sink (FR-R01, FR-S06).
    pub queue: QueueSettings,
    /// Sparkplug identity and behaviour. `Some` exactly when `kind` is [`SinkKind::MqttSparkplug`].
    pub sparkplug: Option<SparkplugSettings>,
    /// Request settings. `Some` exactly for [`SinkKind::HttpPush`] and [`SinkKind::InfluxDb`].
    pub http: Option<HttpPushSettings>,
    /// Table settings. `Some` exactly for [`SinkKind::Postgres`] and [`SinkKind::Mssql`].
    pub database: Option<DatabaseSettings>,
    /// Topic settings. `Some` exactly for [`SinkKind::Kafka`].
    pub kafka: Option<KafkaSettings>,
    /// File settings. `Some` exactly for [`SinkKind::File`].
    pub file: Option<FileSinkSettings>,
    /// Exchange settings. `Some` exactly for [`SinkKind::Amqp`].
    pub amqp: Option<AmqpSettings>,
    /// Server settings. `Some` exactly for [`SinkKind::OpcUaServer`].
    pub opcua_server: Option<OpcUaServerSettings>,
}

/// Settings only the OPC UA server has. The URL is the address it listens on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpcUaServerSettings {
    /// Certificate of the server, PEM or DER.
    pub certificate: PathBuf,
    /// Its RSA private key, PEM.
    pub private_key: PathBuf,
    /// Application URI, which the certificate names (default `urn:heptgon:<node id>`).
    pub application_uri: String,
    /// Most messages applied together (default 500).
    pub batch_max: u16,
}

/// Settings only the AMQP output has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmqpSettings {
    /// Virtual host.
    pub vhost: String,
    /// Exchange to publish to. It must exist.
    pub exchange: String,
    /// Most messages that wait for their confirmation together (default 500).
    pub batch_max: u16,
}

/// Settings only the file output has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSinkSettings {
    /// Parquet instead of CSV.
    pub parquet: bool,
    /// How long after its first sample a file is finished.
    pub rotate: Duration,
    /// Where the files go.
    pub target: FileSinkTarget,
}

/// Where the file output stores its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileSinkTarget {
    /// An absolute folder.
    Folder(PathBuf),
    /// A bucket; the server is the URL of the output.
    S3 {
        /// Region of the signature.
        region: String,
        /// Bucket name.
        bucket: String,
        /// Folder inside the bucket, may be empty.
        prefix: String,
    },
}

/// How a Kafka login is shown to the broker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaslMechanism {
    /// `plain`.
    Plain,
    /// `scram-sha-256`.
    ScramSha256,
    /// `scram-sha-512`.
    ScramSha512,
}

/// Settings only the Kafka output has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KafkaSettings {
    /// Topic to produce to. It must exist.
    pub topic: String,
    /// Used when a user name is set (default `plain`).
    pub sasl: SaslMechanism,
    /// Most records in one request (default 500).
    pub batch_max: u16,
}

/// Settings only the PostgreSQL output has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseSettings {
    /// Database name.
    pub name: String,
    /// `table` or `schema.table` to insert into.
    pub table: String,
    /// Most rows in one statement (default 500).
    pub batch_max: u16,
}

/// Settings only the HTTPS push sink has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpPushSettings {
    /// Path and query of the URL, starting with `/`.
    pub path: String,
    /// Most messages in one request (default 100).
    pub batch_max: u16,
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
pub const DEFAULT_REPLAY_MAX_MSGS_PER_S: u32 = 10_000;

/// Default node status heartbeat.
pub const DEFAULT_HEARTBEAT_S: u32 = 30;

/// The connector that reads a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectorKind {
    /// The built-in simulator.
    Sim,
    /// Modbus TCP or RTU.
    Modbus,
    /// MQTT ingest.
    Mqtt,
    /// OPC UA client.
    OpcUa,
    /// Siemens S7.
    S7,
    /// Mitsubishi MELSEC (SLMP / MC protocol).
    Slmp,
    /// Omron FINS.
    Fins,
    /// EtherNet/IP (CIP).
    Eip,
    /// Beckhoff TwinCAT (ADS).
    Ads,
    /// IEC 60870-5-104.
    Iec104,
    /// KNXnet/IP tunnelling.
    Knx,
    /// BACnet/IP.
    Bacnet,
    /// SNMP.
    Snmp,
    /// DNP3.
    Dnp3,
    /// MTConnect.
    Mtconnect,
    /// M-Bus.
    Mbus,
    /// Keyence KV Host Link.
    Hostlink,
    /// Panasonic MEWTOCOL-COM.
    Mewtocol,
    /// HTTP polling of a JSON document.
    Http,
    /// Values that another program writes to a file.
    File,
    /// Sparkplug B ingest.
    Sparkplug,
    /// An out-of-process plugin.
    Plugin,
}

impl ConnectorKind {
    /// The name used in the config file.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sim => "sim",
            Self::Modbus => "modbus",
            Self::Mqtt => "mqtt",
            Self::Sparkplug => "sparkplug",
            Self::Plugin => "plugin",
            Self::OpcUa => "opcua",
            Self::S7 => "s7",
            Self::Slmp => "slmp",
            Self::Fins => "fins",
            Self::Eip => "eip",
            Self::Ads => "ads",
            Self::Iec104 => "iec104",
            Self::Knx => "knx",
            Self::Bacnet => "bacnet",
            Self::Snmp => "snmp",
            Self::Dnp3 => "dnp3",
            Self::Mtconnect => "mtconnect",
            Self::Mbus => "mbus",
            Self::Hostlink => "hostlink",
            Self::Mewtocol => "mewtocol",
            Self::Http => "http",
            Self::File => "file",
        }
    }
}

/// Byte or word order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endian {
    /// Most significant first.
    Big,
    /// Least significant first.
    Little,
}

/// Serial parity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parity {
    /// No parity bit.
    None,
    /// Even.
    Even,
    /// Odd.
    Odd,
}

/// How Modbus is carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModbusTransport {
    /// Modbus TCP.
    Tcp {
        /// Host name or address.
        host: String,
        /// Port.
        port: u16,
    },
    /// Modbus RTU on a serial device.
    Rtu {
        /// Device path.
        device: String,
        /// Baud rate.
        baud: u32,
        /// Parity.
        parity: Parity,
        /// Stop bits, 1 or 2.
        stop_bits: u8,
    },
}

/// Settings of a Modbus connection (FR-C06).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModbusSettings {
    /// Transport.
    pub transport: ModbusTransport,
    /// Slave address.
    pub unit_id: u8,
    /// Byte order inside a register.
    pub byte_order: Endian,
    /// Register order inside a 32 or 64 bit value.
    pub word_order: Endian,
    /// Address base of the device manual, 0 or 1.
    pub address_base: u8,
    /// Most registers per request.
    pub max_registers_per_read: u16,
    /// Most coils per request.
    pub max_coils_per_read: u16,
    /// Registers that may lie between two points of one request.
    pub max_gap: u16,
}

/// Settings of an MQTT ingest connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MqttIngestSettings {
    /// Broker.
    pub url: BrokerUrl,
    /// Protocol version.
    pub mqtt_version: MqttVersion,
    /// Subscription QoS.
    pub qos: u8,
    /// Client id, if set.
    pub client_id: Option<String>,
    /// User name.
    pub username: Option<String>,
    /// Password reference.
    pub password: Option<SecretRef>,
    /// CA file for `mqtts`.
    pub ca_file: Option<PathBuf>,
    /// PEM client certificate for mutual TLS.
    pub client_cert_file: Option<PathBuf>,
    /// PEM private key of the client certificate.
    pub client_key_file: Option<PathBuf>,
    /// Topic filters taken from the point addresses, without duplicates, in file order.
    pub topics: Vec<String>,
    /// Topics in the namespace of Heptgon's own sinks are allowed.
    pub allow_own_namespace: bool,
}

/// Settings of a Sparkplug B ingest connection: one edge node on one broker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SparkplugIngestSettings {
    /// Broker.
    pub url: BrokerUrl,
    /// Protocol version.
    pub mqtt_version: MqttVersion,
    /// Client id, if set.
    pub client_id: Option<String>,
    /// User name.
    pub username: Option<String>,
    /// Password reference.
    pub password: Option<SecretRef>,
    /// CA file for `mqtts`.
    pub ca_file: Option<PathBuf>,
    /// PEM client certificate for mutual TLS.
    pub client_cert_file: Option<PathBuf>,
    /// PEM private key of the client certificate.
    pub client_key_file: Option<PathBuf>,
    /// Group id of the edge node to read.
    pub group_id: String,
    /// Edge node id to read.
    pub edge_node_id: String,
}

/// Settings of a plugin connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSettings {
    /// Absolute path of the program. The daemon only runs it from its plugin directory.
    pub path: PathBuf,
    /// Pinned SHA-256 of the program, lower case hex.
    pub sha256: Option<String>,
    /// Passed to the plugin.
    pub settings: BTreeMap<String, String>,
    /// Secret references, resolved by the daemon and passed to the plugin.
    pub secrets: BTreeMap<String, SecretRef>,
}

/// A processor plugin of a connection (ADR-0046).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessorSettings {
    /// Unique in its connection.
    pub id: Segment,
    /// Absolute path of the program. The daemon only runs it from its plugin directory.
    pub path: PathBuf,
    /// Pinned SHA-256 of the program, lower case hex.
    pub sha256: Option<String>,
    /// Passed to the program.
    pub settings: BTreeMap<String, String>,
    /// Time between two calls.
    pub interval: Duration,
    /// The points it reads, in this order.
    pub inputs: Vec<InputRef>,
    /// The points it computes, in this order; they are points of the connection too.
    pub outputs: Vec<PointPath>,
}

/// OPC UA message security policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpcUaPolicy {
    /// No security.
    None,
    /// Basic256Sha256.
    Basic256Sha256,
    /// Aes128_Sha256_RsaOaep.
    Aes128Sha256RsaOaep,
    /// Aes256_Sha256_RsaPss.
    Aes256Sha256RsaPss,
}

/// OPC UA message security mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpcUaMode {
    /// Not signed, not encrypted.
    None,
    /// Signed.
    Sign,
    /// Signed and encrypted.
    SignAndEncrypt,
}

/// How an OPC UA session identifies the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpcUaAuth {
    /// Anonymous.
    Anonymous,
    /// User name and password.
    User {
        /// User name.
        username: String,
        /// Password reference.
        password: SecretRef,
    },
    /// The client certificate.
    Certificate,
}

/// Settings of an OPC UA connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpcUaSettings {
    /// Endpoint URL.
    pub endpoint: String,
    /// Security policy.
    pub security_policy: OpcUaPolicy,
    /// Security mode.
    pub security_mode: OpcUaMode,
    /// User identity.
    pub auth: OpcUaAuth,
    /// Directory of trusted server certificates.
    pub trust_store: Option<PathBuf>,
    /// Client certificate file.
    pub client_certificate: Option<PathBuf>,
    /// Client private key file.
    pub private_key: Option<PathBuf>,
    /// URI of this client; the client certificate must contain it.
    pub application_uri: String,
    /// Sampling interval of monitored items.
    pub sampling_ms: u32,
    /// Publishing interval of the subscription.
    pub publishing_ms: u32,
    /// Queue size of a monitored item.
    pub queue_size: u32,
    /// Events taken from the server (FR-C10).
    pub alarms: Option<OpcUaAlarms>,
}

/// Which alarms and events of an OPC UA server are published.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpcUaAlarms {
    /// The object whose events are taken.
    pub node: String,
    /// Events below this severity are left out.
    pub min_severity: u16,
}

/// Settings of an S7 connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S7Settings {
    /// Host name or address.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Rack.
    pub rack: u8,
    /// Slot.
    pub slot: u8,
    /// Requested PDU size.
    pub pdu_size: u16,
}

/// Settings of an SLMP connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlmpSettings {
    /// Host name or address.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Network number.
    pub network: u8,
    /// Station (PC) number.
    pub station: u8,
    /// Destination module I/O number.
    pub module_io: u16,
    /// `X` and `Y` are numbered in octal (iQ-F) instead of hexadecimal.
    pub xy_octal: bool,
}

/// Settings of a FINS connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinsSettings {
    /// Host name or address.
    pub host: String,
    /// Port.
    pub port: u16,
    /// FINS/UDP instead of FINS/TCP.
    pub udp: bool,
    /// Destination network number.
    pub dest_network: u8,
    /// Destination node; derived when not set.
    pub dest_node: Option<u8>,
    /// Destination unit.
    pub dest_unit: u8,
    /// Own node; derived when not set.
    pub source_node: Option<u8>,
}

/// Settings of an EtherNet/IP connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EipSettings {
    /// Host name or address.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Backplane slot of the CPU, when the request must be routed.
    pub slot: Option<u8>,
}

/// Settings of an ADS connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdsSettings {
    /// Host name or address.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// AMS net id of the PLC.
    pub target_net_id: [u8; 6],
    /// ADS port of the PLC runtime.
    pub target_port: u16,
    /// Own AMS net id; derived from the IP address when not set.
    pub source_net_id: Option<[u8; 6]>,
}

/// Settings of a KNX connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnxSettings {
    /// Host name or address of the KNXnet/IP interface.
    pub host: String,
    /// UDP port.
    pub port: u16,
    /// Ask the bus once for each group after connecting.
    pub read_at_start: bool,
}

/// Settings of an IEC 60870-5-104 connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Iec104Settings {
    /// Host name or address.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Common address of the station.
    pub common_address: u16,
}

/// Settings of a BACnet/IP connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacnetSettings {
    /// Host name or address.
    pub host: String,
    /// UDP port.
    pub port: u16,
}

/// Settings of an SNMP connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnmpSettings {
    /// Host name or address.
    pub host: String,
    /// UDP port.
    pub port: u16,
    /// Version and credentials.
    pub security: SnmpSecurity,
}

/// Version and credentials of an SNMP connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnmpSecurity {
    /// SNMPv2c (clear text).
    V2c {
        /// Community string.
        community: SecretRef,
    },
    /// SNMPv3.
    V3 {
        /// User name.
        user: String,
        /// HMAC-SHA-1 instead of HMAC-SHA-256.
        sha1: bool,
        /// Authentication password.
        auth_password: SecretRef,
        /// Privacy (AES-128) password.
        priv_password: Option<SecretRef>,
    },
}

/// A serial line of 8 data bits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialSettings {
    /// Device file.
    pub device: String,
    /// Speed in baud.
    pub baud: u32,
    /// Parity.
    pub parity: Parity,
    /// 1 or 2.
    pub stop_bits: u8,
}

/// Settings of a DNP3 connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dnp3Settings {
    /// Host name or address.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Link address of the outstation.
    pub outstation_address: u16,
    /// Link address of this master.
    pub master_address: u16,
    /// `Some`: a serial line; `host` is then empty and `port` 0.
    pub serial: Option<SerialSettings>,
}

/// Settings of an MTConnect connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MtconnectSettings {
    /// Host name or address of the agent.
    pub host: String,
    /// HTTP port.
    pub port: u16,
    /// Device name, to read one device.
    pub device: Option<String>,
}

/// Settings of a file connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSettings {
    /// Path below the ingest directory of the host.
    pub name: String,
    /// The file is a recording to play back.
    pub replay: bool,
}

/// Settings of an HTTP polling connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpSettings {
    /// URL of the document.
    pub url: String,
    /// CA certificate that signed the server's.
    pub ca_file: Option<PathBuf>,
    /// Credentials, only with `https`.
    pub auth: Option<HttpCredentials>,
}

/// Credentials of an HTTP connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpCredentials {
    /// Bearer token.
    Bearer(SecretRef),
    /// Basic authentication.
    Basic {
        /// User name.
        username: String,
        /// Password.
        password: SecretRef,
    },
}

/// Settings of a Host Link connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostlinkSettings {
    /// Host name or address.
    pub host: String,
    /// Port.
    pub port: u16,
    /// `Some`: a serial line; `host` is then empty and `port` 0.
    pub serial: Option<SerialSettings>,
}

/// Settings of a MEWTOCOL connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MewtocolSettings {
    /// Host name or address.
    pub host: String,
    /// Port.
    pub port: u16,
    /// Station (unit) number, 1 to 99.
    pub station: u8,
    /// `Some`: a serial line; `host` is then empty and `port` 0.
    pub serial: Option<SerialSettings>,
}

/// Settings of an M-Bus connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MbusSettings {
    /// Host name or address of the gateway.
    pub host: String,
    /// TCP port of the gateway.
    pub port: u16,
    /// `Some`: a serial line; `host` is then empty and `port` 0.
    pub serial: Option<SerialSettings>,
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
    /// Simulator settings (for `connector: sim`).
    pub sim: SimSettings,
    /// Settings of `connector: modbus`.
    pub modbus: Option<ModbusSettings>,
    /// Settings of `connector: mqtt`.
    pub mqtt: Option<MqttIngestSettings>,
    /// Settings of `connector: sparkplug`.
    pub sparkplug: Option<SparkplugIngestSettings>,
    /// Programs that compute points of this connection (FR-D14).
    pub processors: Vec<ProcessorSettings>,
    /// Settings of `connector: plugin`.
    pub plugin: Option<PluginSettings>,
    /// Settings of `connector: opcua`.
    pub opcua: Option<OpcUaSettings>,
    /// Settings of `connector: s7`.
    pub s7: Option<S7Settings>,
    /// Settings of `connector: slmp`.
    pub slmp: Option<SlmpSettings>,
    /// Settings of `connector: fins`.
    pub fins: Option<FinsSettings>,
    /// Settings of `connector: eip`.
    pub eip: Option<EipSettings>,
    /// Settings of `connector: ads`.
    pub ads: Option<AdsSettings>,
    /// Settings of `connector: iec104`.
    pub iec104: Option<Iec104Settings>,
    /// Settings of `connector: knx`.
    pub knx: Option<KnxSettings>,
    /// Settings of `connector: bacnet`.
    pub bacnet: Option<BacnetSettings>,
    /// Settings of `connector: snmp`.
    pub snmp: Option<SnmpSettings>,
    /// Settings of `connector: dnp3`.
    pub dnp3: Option<Dnp3Settings>,
    /// Settings of `connector: mtconnect`.
    pub mtconnect: Option<MtconnectSettings>,
    /// Settings of `connector: hostlink`.
    pub hostlink: Option<HostlinkSettings>,
    /// Settings of `connector: mewtocol`.
    pub mewtocol: Option<MewtocolSettings>,
    /// Settings of `connector: mbus`.
    pub mbus: Option<MbusSettings>,
    /// Settings of `connector: http`.
    pub http: Option<HttpSettings>,
    /// Settings of `connector: file`.
    pub file: Option<FileSettings>,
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
    /// Set for a point that is computed and not read (FR-D07). Its `address` describes it.
    pub derived: Option<Derived>,
}

/// How a derived point is computed. Inputs are points of the same connection that are read.
#[derive(Debug, Clone, PartialEq)]
pub enum Derived {
    /// From the last values of the inputs, once every interval of the point.
    Expression {
        /// The expression.
        expr: crate::expression::Expr,
        /// The inputs, in the numbering of the expression.
        inputs: Vec<InputRef>,
    },
    /// Over consecutive time windows of one point.
    Aggregate {
        /// The input.
        of: InputRef,
        /// What is computed.
        function: AggregateFunction,
        /// Length of a window.
        window: Duration,
    },
    /// One point smoothed, or how fast it changes.
    Filter {
        /// The input.
        of: InputRef,
        /// What is computed.
        function: FilterFunction,
    },
    /// Computed by a processor of the connection (FR-D14).
    Processor {
        /// The processor.
        processor: Segment,
        /// Its inputs.
        inputs: Vec<InputRef>,
    },
    /// By a script, from the last values of the inputs, once every interval of the point.
    Script {
        /// The compiled script.
        script: crate::script::Script,
        /// The inputs, in the numbering of the script: by their names.
        inputs: Vec<InputRef>,
    },
    /// How well a machine produces, or how long it stands, since the start or the last reset.
    Oee {
        /// `running`, `total`, then `good` and `reset` when they are given.
        inputs: Vec<InputRef>,
        /// Whether `good` is given. Without it every part is good.
        good: bool,
        /// Whether `reset` is given.
        reset: bool,
        /// Seconds that one part takes at full speed.
        ideal_cycle_s: f64,
        /// Which number the point is.
        value: OeeValue,
    },
    /// The value of one point each time another one changes.
    Sample {
        /// The point whose value is taken.
        of: InputRef,
        /// The trigger.
        on: InputRef,
        /// Which change of the trigger counts.
        edge: Edge,
    },
}

/// The number that an OEE point gives. The ratios are between 0 and 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OeeValue {
    /// Good parts at full speed over the whole time.
    Oee,
    /// Running time over the whole time.
    Availability,
    /// All parts at full speed over the running time.
    Performance,
    /// Good parts over all parts.
    Quality,
    /// Seconds running.
    RunSeconds,
    /// Seconds stopped.
    DownSeconds,
    /// How often it stopped.
    Stops,
}

/// A point that a derived point uses (FR-D11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputRef {
    /// Another connection, or `None` for the one of the derived point.
    pub connection: Option<Segment>,
    /// Path of the point there.
    pub path: PointPath,
}

impl std::fmt::Display for InputRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(connection) = &self.connection {
            write!(f, "{connection}:")?;
        }
        write!(f, "{}", self.path)
    }
}

/// Which change of a trigger takes a sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Edge {
    Rising,
    Falling,
    Change,
}

/// What an aggregate computes over the good values of a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum AggregateFunction {
    Min,
    Max,
    Mean,
    Count,
    /// Standard deviation of the whole window (not of a sample of it).
    StdDev,
    /// Root mean square.
    Rms,
    /// Highest minus lowest.
    Range,
    /// Last minus first.
    Delta,
}

/// What a filter computes from the readings of one point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterFunction {
    /// First-order low-pass with this time constant.
    LowPass {
        /// Time constant.
        tau: Duration,
    },
    /// Mean of the last readings.
    Mean {
        /// How many.
        samples: u16,
    },
    /// Median of the last readings.
    Median {
        /// How many.
        samples: u16,
    },
    /// Change per second between the last two readings.
    Rate,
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
    /// Alarms that the gateway raises on the value (FR-C10).
    pub limits: Option<LimitSettings>,
}

/// High and low alarm limits of a numeric point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LimitSettings {
    /// Alarm above this value.
    pub high: Option<f64>,
    /// Alarm below this value.
    pub low: Option<f64>,
    /// How far back the value must be before the alarm ends. Not negative.
    pub hysteresis: f64,
    /// 1 (lowest) to 1000 (highest).
    pub severity: u16,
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

impl Config {
    /// One line per sink whose replay limit is below the rate at which the configured points
    /// produce samples. Replayed records go first (one FIFO, ADR-0010), so after an outage such a
    /// sink catches up slowly and live data waits behind the backlog.
    #[must_use]
    pub fn replay_warnings(&self) -> Vec<String> {
        let rate: f64 = self
            .connections
            .iter()
            .flat_map(|c| &c.points)
            .map(|p| 1.0 / p.interval.as_secs_f64())
            .sum();
        self.sinks
            .iter()
            .filter(|s| {
                let limit = s.queue.replay_max_msgs_per_s;
                limit != 0 && f64::from(limit) < rate
            })
            .map(|s| {
                format!(
                    "sink '{}': replay_max_msgs_per_s {} is below the configured rate of {rate:.0} samples/s; after an outage live data is delayed",
                    s.id, s.queue.replay_max_msgs_per_s
                )
            })
            .collect()
    }

    /// One warning for each MQTT password that goes to another host without TLS, which
    /// only `allow_password_without_tls` permits.
    #[must_use]
    pub fn plaintext_password_warnings(&self) -> Vec<String> {
        let sinks = self
            .sinks
            .iter()
            .filter(|s| s.kind.is_mqtt() && s.password.is_some())
            .map(|s| (format!("sink '{}'", s.id), &s.url));
        let ingest = self.connections.iter().filter_map(|c| {
            let mqtt = c.mqtt.as_ref().filter(|m| m.password.is_some());
            let sparkplug = c.sparkplug.as_ref().filter(|s| s.password.is_some());
            let url = mqtt.map(|m| &m.url).or_else(|| sparkplug.map(|s| &s.url))?;
            Some((format!("connection '{}'", c.id), url))
        });
        sinks
            .chain(ingest)
            .filter(|(_, url)| url.leaks_passwords())
            .map(|(what, _)| {
                format!("{what}: the MQTT password goes over the network without TLS; use mqtts://")
            })
            .collect()
    }
}

/// `true` if the host is this machine, so the traffic does not leave it.
#[must_use]
pub fn is_this_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}
