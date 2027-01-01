//! The YAML shape, as written by operators. Converted and checked by [`crate::load`].

use schemars::JsonSchema;
use serde::Deserialize;
use serde_saphyr::Spanned;
use std::collections::BTreeMap;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawConfig {
    pub(crate) node: RawNode,
    #[serde(default)]
    pub(crate) sinks: Vec<RawSink>,
    #[serde(default)]
    pub(crate) connections: Vec<RawConnection>,
    /// Named point lists that connections reuse (ADR-0034).
    #[serde(default)]
    pub(crate) templates: BTreeMap<String, RawTemplate>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawTemplate {
    /// `{name}` in `path`, `address` and `description` is replaced by the connection's parameter.
    pub(crate) points: Vec<RawPoint>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawNode {
    #[schemars(with = "String")]
    pub(crate) id: Spanned<String>,
    #[schemars(with = "String")]
    pub(crate) enterprise: Spanned<String>,
    #[schemars(with = "String")]
    pub(crate) site: Spanned<String>,
    #[serde(default)]
    #[schemars(with = "Option<Vec<String>>")]
    pub(crate) hierarchy: Option<Spanned<Vec<String>>>,
    #[serde(default)]
    pub(crate) api: Option<RawApi>,
    /// Clock checks (FR-R08).
    #[serde(default)]
    pub(crate) time: Option<RawTime>,
    /// Warm standby: read the devices only while another gateway is away.
    #[serde(default)]
    pub(crate) standby: Option<RawStandby>,
    /// A webhook that is told about problems.
    #[serde(default)]
    pub(crate) notify: Option<RawNotify>,
    /// Allows points that are computed by a script.
    #[serde(default)]
    pub(crate) allow_scripts: bool,
}

/// Where problems of the gateway are reported.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawNotify {
    /// Webhook: `https://host/path`, or `http://` on a trusted network.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) url: Option<Spanned<String>>,
    /// Sent to the webhook as a bearer token; only with `https` or to this host.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) token: Option<Spanned<String>>,
    #[serde(default)]
    pub(crate) email: Option<RawEmail>,
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) ca_file: Option<Spanned<String>>,
    /// Seconds a connection or output must be down: 10 to 86400, default 60.
    #[serde(default)]
    pub(crate) after_s: Option<u64>,
}

/// The mail server that sends each problem.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawEmail {
    /// `smtps://host:465` (TLS) or `smtp://host:587` (STARTTLS).
    #[schemars(with = "String")]
    pub(crate) url: Spanned<String>,
    #[serde(default)]
    pub(crate) username: Option<String>,
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) password: Option<Spanned<String>>,
    pub(crate) from: String,
    pub(crate) to: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawTime {
    /// NTP server to compare the clock with, `host` or `host:port`. Not set: no request is made.
    #[serde(default)]
    pub(crate) ntp_server: Option<String>,
    /// Difference to the NTP server that is warned about, in milliseconds (default 500).
    #[serde(default)]
    pub(crate) max_offset_ms: Option<u64>,
    /// Time between two questions to the server, in seconds (default 300).
    #[serde(default)]
    pub(crate) interval_s: Option<u64>,
    /// Difference of source time and gateway time that is warned about, in seconds (default 60).
    #[serde(default)]
    pub(crate) max_source_offset_s: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawStandby {
    /// Node id of the active gateway, with the same enterprise and site.
    #[schemars(with = "String")]
    pub(crate) of: Spanned<String>,
    /// Seconds without the active gateway before this one takes over: 10 to 3600, default 30.
    #[serde(default)]
    pub(crate) takeover_after_s: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawApi {
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) bind: Option<Spanned<String>>,
    #[serde(default)]
    pub(crate) token_file: Option<String>,
    #[serde(default)]
    pub(crate) metrics_token_file: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawSink {
    #[schemars(with = "String")]
    pub(crate) id: Spanned<String>,
    #[serde(rename = "type")]
    #[schemars(with = "String")]
    pub(crate) kind: Spanned<String>,
    #[schemars(with = "String")]
    pub(crate) url: Spanned<String>,
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) mqtt_version: Option<Spanned<String>>,
    #[serde(default)]
    #[schemars(with = "Option<u8>")]
    pub(crate) qos: Option<Spanned<u8>>,
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) client_id: Option<Spanned<String>>,
    #[serde(default)]
    pub(crate) username: Option<String>,
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    #[schemars(extend("x-secret" = true))]
    pub(crate) password: Option<Spanned<String>>,
    /// Send the password to another host over `mqtt://`, without TLS. Default false.
    #[serde(default)]
    pub(crate) allow_password_without_tls: Option<bool>,
    #[serde(default)]
    pub(crate) ca_file: Option<String>,
    /// PEM certificate (with any intermediates) that the client shows the broker. Needs
    /// `client_key_file` and an `mqtts://` URL.
    #[serde(default)]
    pub(crate) client_cert_file: Option<String>,
    /// PEM private key of that certificate, not encrypted.
    #[serde(default)]
    pub(crate) client_key_file: Option<String>,
    #[serde(default)]
    pub(crate) retain: Option<bool>,
    /// `mqtt-json` only: after a reconnect, publish the last values again as retained messages
    /// (default `true`). `false` on an active gateway that has a standby, so that it does not
    /// replace what the standby published meanwhile.
    #[serde(default)]
    pub(crate) retained_refresh: Option<bool>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) heartbeat_s: Option<Spanned<u32>>,
    #[serde(default)]
    pub(crate) include_source_mapping: Option<bool>,
    /// `kafka` only: an existing topic (default `heptgon`).
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) topic: Option<Spanned<String>>,
    /// `kafka` only: `plain` (default), `scram-sha-256` or `scram-sha-512`.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) sasl: Option<Spanned<String>>,
    /// `postgresql` and `mssql` only: `table` or `schema.table` (default `heptgon_samples`).
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) table: Option<Spanned<String>>,
    /// `amqp` only: an existing exchange (default `amq.topic`).
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) exchange: Option<Spanned<String>>,
    /// `opcua-server` only: PEM or DER certificate of the server. Its subject alternative names
    /// must hold `application_uri`.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) server_cert_file: Option<Spanned<String>>,
    /// `opcua-server` only: the RSA private key of that certificate, PEM, not encrypted.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) server_key_file: Option<Spanned<String>>,
    /// `opcua-server` only: default `urn:heptgon:<node id>`.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) application_uri: Option<Spanned<String>>,
    /// `file` only: `csv` (default) or `parquet`.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) format: Option<Spanned<String>>,
    /// `file` only: a file is finished this many seconds after its first sample, 10 to 86400
    /// (default 300).
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) rotate_s: Option<Spanned<u32>>,
    /// `file` with `s3://` only: the region the request is signed for, like `eu-central-1`.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) region: Option<Spanned<String>>,
    /// `file` with `s3://` only: another server with the S3 API, like `https://minio.plant:9000`.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) s3_endpoint: Option<Spanned<String>>,
    /// `http-push`, `influxdb`, `postgresql`, `mssql`, `kafka`, `amqp` and `opcua-server`: most messages in one request or statement,
    /// 1 to 1000 (default 100 for `http-push`, else 500).
    #[serde(default)]
    #[schemars(with = "Option<u16>")]
    pub(crate) batch_max: Option<Spanned<u16>>,
    /// `mqtt-sparkplug` only: group id (default `<enterprise>-<site>`).
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) group_id: Option<Spanned<String>>,
    /// `mqtt-sparkplug` only: edge node id (default the node id).
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) edge_node_id: Option<Spanned<String>>,
    /// `mqtt-sparkplug` only: wait for this primary host before the births.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) primary_host_id: Option<Spanned<String>>,
    /// `mqtt-sparkplug` only: at most one rebirth per this many seconds (default 5).
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) rebirth_min_interval_s: Option<Spanned<u32>>,
    /// Required: the overflow policy must be chosen, there is no silent default (Q-P2-2).
    #[serde(default)]
    pub(crate) queue: Option<RawQueue>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawQueue {
    #[serde(default)]
    pub(crate) dir: Option<String>,
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) max_bytes: Option<Spanned<String>>,
    #[serde(default)]
    #[schemars(with = "Option<u64>")]
    pub(crate) max_age_s: Option<Spanned<u64>>,
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) overflow: Option<Spanned<String>>,
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) fsync: Option<Spanned<String>>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) fsync_interval_ms: Option<Spanned<u32>>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) inflight: Option<Spanned<u32>>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) replay_max_msgs_per_s: Option<Spanned<u32>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawConnection {
    #[schemars(with = "String")]
    pub(crate) id: Spanned<String>,
    #[schemars(with = "String")]
    pub(crate) connector: Spanned<String>,
    #[schemars(with = "String")]
    pub(crate) asset: Spanned<String>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) interval_ms: Option<Spanned<u32>>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) timeout_ms: Option<Spanned<u32>>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) max_inflight: Option<Spanned<u32>>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) max_reads_per_s: Option<Spanned<u32>>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) max_batch: Option<Spanned<u32>>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) start_jitter_ms: Option<Spanned<u32>>,
    #[serde(default)]
    pub(crate) sim: Option<RawSim>,
    /// `modbus` connections only (ADR-0016).
    #[serde(default)]
    pub(crate) modbus: Option<RawModbus>,
    /// `mqtt` connections only.
    #[serde(default)]
    pub(crate) mqtt: Option<RawMqttIngest>,
    /// `sparkplug` connections only (ingest).
    #[serde(default)]
    pub(crate) sparkplug: Option<RawSparkplugIngest>,
    /// `plugin` connections only.
    #[serde(default)]
    pub(crate) plugin: Option<RawPlugin>,
    /// Programs that compute points of this connection from other points (FR-D14, experimental).
    #[serde(default)]
    pub(crate) processors: Vec<RawProcessor>,
    /// `opcua` connections only.
    #[serde(default)]
    pub(crate) opcua: Option<RawOpcUa>,
    /// `s7` connections only.
    #[serde(default)]
    pub(crate) s7: Option<RawS7>,
    /// `slmp` connections only.
    #[serde(default)]
    pub(crate) slmp: Option<RawSlmp>,
    /// `fins` connections only.
    #[serde(default)]
    pub(crate) fins: Option<RawFins>,
    /// `eip` connections only.
    #[serde(default)]
    pub(crate) eip: Option<RawEip>,
    /// `ads` connections only.
    #[serde(default)]
    pub(crate) ads: Option<RawAds>,
    /// `iec104` connections only.
    #[serde(default)]
    pub(crate) iec104: Option<RawIec104>,
    /// `knx` connections only.
    #[serde(default)]
    pub(crate) knx: Option<RawKnx>,
    /// `bacnet` connections only.
    #[serde(default)]
    pub(crate) bacnet: Option<RawBacnet>,
    /// `snmp` connections only.
    #[serde(default)]
    pub(crate) snmp: Option<RawSnmp>,
    /// `dnp3` connections only.
    #[serde(default)]
    pub(crate) dnp3: Option<RawDnp3>,
    /// `mtconnect` connections only.
    #[serde(default)]
    pub(crate) mtconnect: Option<RawMtconnect>,
    /// `hostlink` connections only.
    #[serde(default)]
    pub(crate) hostlink: Option<RawHostlink>,
    /// `mewtocol` connections only.
    #[serde(default)]
    pub(crate) mewtocol: Option<RawMewtocol>,
    /// `mbus` connections only.
    #[serde(default)]
    pub(crate) mbus: Option<RawMbus>,
    /// `http` connections only.
    #[serde(default)]
    pub(crate) http: Option<RawHttp>,
    /// `file` connections only.
    #[serde(default)]
    pub(crate) file: Option<RawFile>,
    #[serde(default)]
    pub(crate) points: Vec<RawPoint>,
    /// Template whose points are added to this connection.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) template: Option<Spanned<String>>,
    /// Values for the `{name}` placeholders of the template.
    #[serde(default)]
    pub(crate) params: BTreeMap<String, String>,
}

/// Modbus TCP or RTU. `byte_order`, `word_order` and `address_base` have no default on purpose.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawModbus {
    /// `tcp` or `rtu`.
    pub(crate) transport: Option<String>,
    /// TCP: host name or address.
    #[serde(default)]
    pub(crate) host: Option<String>,
    /// TCP: port (default 502).
    #[serde(default)]
    pub(crate) port: Option<u16>,
    /// RTU: serial device, for example `/dev/ttyUSB0`.
    #[serde(default)]
    pub(crate) device: Option<String>,
    /// RTU: baud rate (default 19200).
    #[serde(default)]
    pub(crate) baud: Option<u32>,
    /// RTU: `none`, `even` or `odd` (default `even`).
    #[serde(default)]
    pub(crate) parity: Option<String>,
    /// RTU: 1 or 2 (default 1).
    #[serde(default)]
    pub(crate) stop_bits: Option<u8>,
    /// Slave address 0 to 247 (default 1).
    #[serde(default)]
    pub(crate) unit_id: Option<u8>,
    /// Bytes inside a 16 bit register: `big` or `little`. Required.
    #[serde(default)]
    pub(crate) byte_order: Option<String>,
    /// Registers inside a 32 or 64 bit value: `big` (high word first) or `little`. Required.
    #[serde(default)]
    pub(crate) word_order: Option<String>,
    /// Whether address 1 in the device manual is wire address 0 or 1: `0` or `1`. Required.
    #[serde(default)]
    pub(crate) address_base: Option<u8>,
    /// Most registers in one request, 1 to 125 (default 125).
    #[serde(default)]
    pub(crate) max_registers_per_read: Option<u16>,
    /// Most coils in one request, 1 to 2000 (default 2000).
    #[serde(default)]
    pub(crate) max_coils_per_read: Option<u16>,
    /// Registers between two points that are still read in one request (default 0).
    #[serde(default)]
    pub(crate) max_gap: Option<u16>,
}

/// Sparkplug B ingest of one edge node. Point addresses are `metric` or `device|metric`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawSparkplugIngest {
    /// `mqtt://host:1883` or `mqtts://host:8883`.
    pub(crate) url: Option<String>,
    /// `3.1.1` or `5` (default `3.1.1`).
    #[serde(default)]
    pub(crate) mqtt_version: Option<String>,
    #[serde(default)]
    pub(crate) client_id: Option<String>,
    #[serde(default)]
    pub(crate) username: Option<String>,
    /// `${env:NAME}` or `${file:/path}`.
    #[serde(default)]
    #[schemars(extend("x-secret" = true))]
    pub(crate) password: Option<String>,
    #[serde(default)]
    pub(crate) ca_file: Option<String>,
    /// Send the password to another host over `mqtt://`, without TLS. Default false.
    #[serde(default)]
    pub(crate) allow_password_without_tls: Option<bool>,
    /// PEM certificate (with any intermediates) that the client shows the broker. Needs
    /// `client_key_file` and an `mqtts://` URL.
    #[serde(default)]
    pub(crate) client_cert_file: Option<String>,
    /// PEM private key of that certificate, not encrypted.
    #[serde(default)]
    pub(crate) client_key_file: Option<String>,
    /// Group id of the edge node to read.
    pub(crate) group_id: Option<String>,
    /// Edge node id to read.
    pub(crate) edge_node_id: Option<String>,
}

/// An out-of-process plugin (experimental). Point addresses are those of the plugin.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawPlugin {
    /// Absolute path of the program, inside the plugin directory.
    pub(crate) path: Option<String>,
    /// SHA-256 of the program, 64 hex characters.
    #[serde(default)]
    pub(crate) sha256: Option<String>,
    /// Passed to the plugin as it is.
    #[serde(default)]
    pub(crate) settings: Option<BTreeMap<String, String>>,
    /// Name to `${env:NAME}` or `${file:/path}`.
    #[serde(default)]
    #[schemars(extend("x-secret" = true))]
    pub(crate) secrets: Option<BTreeMap<String, String>>,
}

/// A processor plugin (ADR-0046): it computes `outputs` from `inputs`.
#[derive(Debug, Deserialize, JsonSchema, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawProcessor {
    #[schemars(with = "String")]
    pub(crate) id: Spanned<String>,
    /// Absolute path of the program, inside the plugin directory.
    #[schemars(with = "String")]
    pub(crate) path: Spanned<String>,
    /// SHA-256 of the program, 64 hex characters.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) sha256: Option<Spanned<String>>,
    /// Passed to the program as it is.
    #[serde(default)]
    pub(crate) settings: Option<BTreeMap<String, String>>,
    /// Time between two calls, 100 to 3600000 (default 1000).
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) interval_ms: Option<Spanned<u32>>,
    /// 1 to 256 points, as `<path>` or `<connection>:<path>`.
    #[schemars(with = "Vec<String>")]
    pub(crate) inputs: Spanned<Vec<String>>,
    /// 1 to 64 points that the program computes.
    pub(crate) outputs: Vec<RawOutput>,
}

#[derive(Debug, Deserialize, JsonSchema, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawOutput {
    #[schemars(with = "String")]
    pub(crate) path: Spanned<String>,
    #[serde(rename = "type")]
    #[schemars(with = "String")]
    pub(crate) data_type: Spanned<String>,
    #[serde(default)]
    pub(crate) unit: Option<String>,
    #[serde(default)]
    pub(crate) description: Option<String>,
}

/// MQTT ingest. The topics to subscribe to come from the point addresses.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawMqttIngest {
    /// `mqtt://host:1883` or `mqtts://host:8883`.
    pub(crate) url: Option<String>,
    /// `3.1.1` or `5` (default `3.1.1`).
    #[serde(default)]
    pub(crate) mqtt_version: Option<String>,
    /// 0 or 1 (default 1).
    #[serde(default)]
    pub(crate) qos: Option<u8>,
    #[serde(default)]
    pub(crate) client_id: Option<String>,
    #[serde(default)]
    pub(crate) username: Option<String>,
    /// `${env:NAME}` or `${file:/path}`.
    #[serde(default)]
    #[schemars(extend("x-secret" = true))]
    pub(crate) password: Option<String>,
    #[serde(default)]
    pub(crate) ca_file: Option<String>,
    /// Send the password to another host over `mqtt://`, without TLS. Default false.
    #[serde(default)]
    pub(crate) allow_password_without_tls: Option<bool>,
    /// PEM certificate (with any intermediates) that the client shows the broker. Needs
    /// `client_key_file` and an `mqtts://` URL.
    #[serde(default)]
    pub(crate) client_cert_file: Option<String>,
    /// PEM private key of that certificate, not encrypted.
    #[serde(default)]
    pub(crate) client_key_file: Option<String>,
    /// Allow topics in the namespace of Heptgon's own sinks (loop risk). Default false.
    #[serde(default)]
    pub(crate) allow_own_namespace: Option<bool>,
}

/// OPC UA client.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawOpcUa {
    /// `opc.tcp://host:4840/path`.
    pub(crate) endpoint: Option<String>,
    /// `none`, `basic256sha256`, `aes128sha256rsaoaep` or `aes256sha256rsapss` (default `none`).
    #[serde(default)]
    pub(crate) security_policy: Option<String>,
    /// `none`, `sign` or `sign_and_encrypt` (default `none`).
    #[serde(default)]
    pub(crate) security_mode: Option<String>,
    /// `anonymous`, `user` or `certificate` (default `anonymous`).
    #[serde(default)]
    pub(crate) auth: Option<String>,
    #[serde(default)]
    pub(crate) username: Option<String>,
    /// `${env:NAME}` or `${file:/path}`.
    #[serde(default)]
    #[schemars(extend("x-secret" = true))]
    pub(crate) password: Option<String>,
    /// Directory of trusted server certificates.
    #[serde(default)]
    pub(crate) trust_store: Option<String>,
    #[serde(default)]
    pub(crate) client_certificate: Option<String>,
    #[serde(default)]
    pub(crate) private_key: Option<String>,
    /// URI of this client; the client certificate must contain it (default `urn:heptgon:client`).
    #[serde(default)]
    pub(crate) application_uri: Option<String>,
    /// Sampling interval of monitored items (default 1000).
    #[serde(default)]
    pub(crate) sampling_ms: Option<u32>,
    /// Publishing interval of the subscription (default 1000).
    #[serde(default)]
    pub(crate) publishing_ms: Option<u32>,
    /// Queue size of each monitored item (default 1).
    #[serde(default)]
    pub(crate) queue_size: Option<u32>,
    /// Publish alarms and events of the server (FR-C10). Off without this block.
    #[serde(default)]
    pub(crate) alarms: Option<RawOpcUaAlarms>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawOpcUaAlarms {
    /// Node id of the object whose events are taken (default `i=2253`, the server).
    #[serde(default)]
    pub(crate) node: Option<String>,
    /// 1 to 1000; events below are left out (default 1).
    #[serde(default)]
    pub(crate) min_severity: Option<u16>,
}

/// Mitsubishi MELSEC over SLMP (MC protocol 3E, binary).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawSlmp {
    pub(crate) host: Option<String>,
    /// The port opened in the device's Ethernet settings. No default.
    #[serde(default)]
    pub(crate) port: Option<u16>,
    /// Network number (default 0).
    #[serde(default)]
    pub(crate) network: Option<u8>,
    /// Station (PC) number (default 255).
    #[serde(default)]
    pub(crate) station: Option<u8>,
    /// Destination module I/O number (default 1023, the CPU).
    #[serde(default)]
    pub(crate) module_io: Option<u16>,
    /// Numbering of X and Y: `hex` (default) or `octal` (iQ-F).
    #[serde(default)]
    pub(crate) xy_radix: Option<String>,
}

/// Omron FINS.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawFins {
    pub(crate) host: Option<String>,
    /// Default 9600.
    #[serde(default)]
    pub(crate) port: Option<u16>,
    /// `tcp` (default) or `udp`.
    #[serde(default)]
    pub(crate) transport: Option<String>,
    /// Destination network number (default 0).
    #[serde(default)]
    pub(crate) dest_network: Option<u8>,
    /// Destination node (default: from the TCP handshake or the IP address).
    #[serde(default)]
    pub(crate) dest_node: Option<u8>,
    /// Destination unit (default 0, the CPU).
    #[serde(default)]
    pub(crate) dest_unit: Option<u8>,
    /// Own node (default: assigned by the PLC or from the IP address).
    #[serde(default)]
    pub(crate) source_node: Option<u8>,
}

/// EtherNet/IP (CIP) tag reads.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawEip {
    pub(crate) host: Option<String>,
    /// Default 44818.
    #[serde(default)]
    pub(crate) port: Option<u16>,
    /// CPU slot behind a `ControlLogix` Ethernet module, usually 0. Leave out otherwise.
    #[serde(default)]
    pub(crate) slot: Option<u8>,
}

/// Beckhoff TwinCAT over ADS.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawAds {
    pub(crate) host: Option<String>,
    /// Default 48898.
    #[serde(default)]
    pub(crate) port: Option<u16>,
    /// AMS net id of the PLC, such as `5.12.34.56.1.1`.
    pub(crate) target_net_id: Option<String>,
    /// Default 851 (first `TwinCAT` 3 runtime); 801 for `TwinCAT` 2.
    #[serde(default)]
    pub(crate) target_port: Option<u16>,
    /// Own AMS net id as entered in the PLC's route (default: own IPv4 address and `.1.1`).
    #[serde(default)]
    pub(crate) source_net_id: Option<String>,
}

/// IEC 60870-5-104 controlled station.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawIec104 {
    pub(crate) host: Option<String>,
    /// Default 2404.
    #[serde(default)]
    pub(crate) port: Option<u16>,
    /// Common (ASDU) address of the station, 1 to 65534.
    #[serde(default)]
    pub(crate) common_address: Option<u16>,
}

/// KNXnet/IP interface, used for tunnelling.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawKnx {
    pub(crate) host: Option<String>,
    /// UDP port. Default 3671.
    #[serde(default)]
    pub(crate) port: Option<u16>,
    /// Ask the bus once for each group address after connecting. Default false: listen only.
    #[serde(default)]
    pub(crate) read_at_start: Option<bool>,
}

/// BACnet/IP device.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawBacnet {
    pub(crate) host: Option<String>,
    /// Default 47808.
    #[serde(default)]
    pub(crate) port: Option<u16>,
}

/// SNMP agent (GET only).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawSnmp {
    pub(crate) host: Option<String>,
    /// Default 161.
    #[serde(default)]
    pub(crate) port: Option<u16>,
    /// `v3` (default) or `v2c`.
    #[serde(default)]
    pub(crate) version: Option<String>,
    /// `v2c` only: a secret reference.
    #[serde(default)]
    #[schemars(extend("x-secret" = true))]
    pub(crate) community: Option<String>,
    /// `v3` user name.
    #[serde(default)]
    pub(crate) username: Option<String>,
    /// `sha256` (default) or `sha1`.
    #[serde(default)]
    pub(crate) auth_protocol: Option<String>,
    /// `v3`: a secret reference.
    #[serde(default)]
    #[schemars(extend("x-secret" = true))]
    pub(crate) auth_password: Option<String>,
    /// `v3` with encryption: a secret reference.
    #[serde(default)]
    #[schemars(extend("x-secret" = true))]
    pub(crate) priv_password: Option<String>,
}

/// DNP3 outstation (read only).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawDnp3 {
    pub(crate) host: Option<String>,
    /// Default 20000.
    #[serde(default)]
    pub(crate) port: Option<u16>,
    /// 0 to 65519.
    pub(crate) outstation_address: Option<u16>,
    /// Default 1.
    #[serde(default)]
    pub(crate) master_address: Option<u16>,
    /// Serial device, for example `/dev/ttyUSB0`, instead of `host` and `port`.
    #[serde(default)]
    pub(crate) device: Option<String>,
    /// Serial: baud rate (default 9600).
    #[serde(default)]
    pub(crate) baud: Option<u32>,
    /// Serial: `none`, `even` or `odd` (default `none`).
    #[serde(default)]
    pub(crate) parity: Option<String>,
    /// Serial: 1 or 2 (default 1).
    #[serde(default)]
    pub(crate) stop_bits: Option<u8>,
}

/// MTConnect agent (GET only).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawMtconnect {
    pub(crate) host: Option<String>,
    /// Default 5000.
    #[serde(default)]
    pub(crate) port: Option<u16>,
    #[serde(default)]
    pub(crate) device: Option<String>,
}

/// Keyence KV Host Link.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawHostlink {
    pub(crate) host: Option<String>,
    /// Default 8501.
    #[serde(default)]
    pub(crate) port: Option<u16>,
    /// Serial device, for example `/dev/ttyUSB0`, instead of `host` and `port`.
    #[serde(default)]
    pub(crate) device: Option<String>,
    /// Serial: baud rate (default 9600).
    #[serde(default)]
    pub(crate) baud: Option<u32>,
    /// Serial: `none`, `even` or `odd` (default `even`).
    #[serde(default)]
    pub(crate) parity: Option<String>,
    /// Serial: 1 or 2 (default 1).
    #[serde(default)]
    pub(crate) stop_bits: Option<u8>,
}

/// Panasonic MEWTOCOL-COM over TCP (read only).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawMewtocol {
    pub(crate) host: Option<String>,
    pub(crate) port: Option<u16>,
    /// Default 1.
    #[serde(default)]
    pub(crate) station: Option<u8>,
    /// Serial device, for example `/dev/ttyUSB0`, instead of `host` and `port`.
    #[serde(default)]
    pub(crate) device: Option<String>,
    /// Serial: baud rate (default 9600).
    #[serde(default)]
    pub(crate) baud: Option<u32>,
    /// Serial: `none`, `even` or `odd` (default `odd`).
    #[serde(default)]
    pub(crate) parity: Option<String>,
    /// Serial: 1 or 2 (default 1).
    #[serde(default)]
    pub(crate) stop_bits: Option<u8>,
}

/// HTTP polling of a JSON document (`GET` only).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawHttp {
    pub(crate) url: Option<String>,
    #[serde(default)]
    pub(crate) ca_file: Option<String>,
    /// Secret reference.
    #[serde(default)]
    #[schemars(extend("x-secret" = true))]
    pub(crate) bearer_token: Option<String>,
    #[serde(default)]
    pub(crate) username: Option<String>,
    /// Secret reference.
    #[serde(default)]
    #[schemars(extend("x-secret" = true))]
    pub(crate) password: Option<String>,
}

/// A file under the ingest directory (read only).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawFile {
    /// Relative path that ends in `.csv` or `.json`.
    pub(crate) name: Option<String>,
    /// Plays a recording back: a CSV of the file output.
    #[serde(default)]
    pub(crate) replay: bool,
}

/// M-Bus meters behind a TCP gateway (read only).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawMbus {
    pub(crate) host: Option<String>,
    /// Gateways differ: there is no default.
    pub(crate) port: Option<u16>,
    /// Serial device, for example `/dev/ttyUSB0`, instead of `host` and `port`.
    #[serde(default)]
    pub(crate) device: Option<String>,
    /// Serial: baud rate (default 2400).
    #[serde(default)]
    pub(crate) baud: Option<u32>,
    /// Serial: `none`, `even` or `odd` (default `even`).
    #[serde(default)]
    pub(crate) parity: Option<String>,
    /// Serial: 1 or 2 (default 1).
    #[serde(default)]
    pub(crate) stop_bits: Option<u8>,
}

/// Siemens S7 over ISO-on-TCP.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawS7 {
    pub(crate) host: Option<String>,
    /// Default 102.
    #[serde(default)]
    pub(crate) port: Option<u16>,
    /// Default 0.
    #[serde(default)]
    pub(crate) rack: Option<u8>,
    /// Default 1.
    #[serde(default)]
    pub(crate) slot: Option<u8>,
    /// Requested PDU size, 240 to 960 (default 480).
    #[serde(default)]
    pub(crate) pdu_size: Option<u16>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawSim {
    #[serde(default)]
    pub(crate) seed: Option<u64>,
    #[serde(default)]
    pub(crate) source_timestamps: Option<bool>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) disconnect_every_s: Option<Spanned<u32>>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) disconnect_for_s: Option<Spanned<u32>>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) read_timeout_every_s: Option<Spanned<u32>>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) read_timeout_for_s: Option<Spanned<u32>>,
}

#[derive(Debug, Deserialize, JsonSchema, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawPoint {
    #[schemars(with = "String")]
    pub(crate) path: Spanned<String>,
    /// A named group of signals. It is put before `path`, so it is a level of the topic.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) dataset: Option<Spanned<String>>,
    /// Required, except for a derived point.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) address: Option<Spanned<String>>,
    #[serde(rename = "type")]
    #[schemars(with = "String")]
    pub(crate) data_type: Spanned<String>,
    #[serde(default)]
    pub(crate) unit: Option<String>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) interval_ms: Option<Spanned<u32>>,
    #[serde(default)]
    pub(crate) description: Option<String>,
    #[serde(default)]
    pub(crate) range: Option<RawRange>,
    #[serde(default)]
    pub(crate) scale: Option<RawScale>,
    #[serde(default)]
    pub(crate) deadband: Option<RawDeadband>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) heartbeat_s: Option<Spanned<u32>>,
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) stale_after_s: Option<Spanned<u32>>,
    #[serde(default)]
    #[schemars(with = "Option<u8>")]
    pub(crate) bit: Option<Spanned<u8>>,
    /// Computes the point from other points of the connection (FR-D07).
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) expression: Option<Spanned<String>>,
    /// Computes the point over time windows of another point of the connection (FR-D07).
    #[serde(default)]
    pub(crate) aggregate: Option<RawAggregate>,
    /// Smooths a point of the connection, or gives how fast it changes (FR-D12).
    #[serde(default)]
    pub(crate) filter: Option<RawFilter>,
    /// Takes the value of another point of the connection when a trigger changes (FR-D10).
    #[serde(default)]
    pub(crate) sample: Option<RawSample>,
    /// Computes the point with a script from other points. Needs `node.allow_scripts`.
    #[serde(default)]
    pub(crate) script: Option<RawScript>,
    /// OEE or downtime of a machine, from its signals.
    #[serde(default)]
    pub(crate) oee: Option<RawOee>,
    /// Alarms when the value is above `high` or below `low` (FR-C10).
    #[serde(default)]
    pub(crate) alarm: Option<RawLimits>,
}

/// OEE and downtime (ADR-0059). Each input is `<path>` or `<connection>:<path>`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawOee {
    /// True or not zero while the machine produces.
    #[schemars(with = "String")]
    pub(crate) running: Spanned<String>,
    /// A counter of all parts.
    #[schemars(with = "String")]
    pub(crate) total: Spanned<String>,
    /// A counter of good parts.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) good: Option<Spanned<String>>,
    /// When this changes, for example the number of the shift, everything starts at zero.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) reset: Option<Spanned<String>>,
    /// Seconds that one part takes at full speed.
    pub(crate) ideal_cycle_s: f64,
    /// `oee`, `availability`, `performance`, `quality`, `run_s`, `down_s` or `stops`.
    #[schemars(with = "String")]
    pub(crate) value: Spanned<String>,
}

/// A point computed by a script (ADR-0058).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawScript {
    /// The name the script uses, and the point: `<path>` or `<connection>:<path>`.
    pub(crate) inputs: std::collections::BTreeMap<String, String>,
    /// The script.
    #[schemars(with = "String")]
    pub(crate) code: Spanned<String>,
}

/// The alarm limits of a numeric point.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawLimits {
    #[serde(default)]
    pub(crate) high: Option<f64>,
    #[serde(default)]
    pub(crate) low: Option<f64>,
    #[serde(default)]
    pub(crate) hysteresis: Option<f64>,
    #[serde(default)]
    pub(crate) severity: Option<u16>,
}

#[derive(Debug, Deserialize, JsonSchema, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawSample {
    /// Path of the point whose value is taken.
    #[schemars(with = "String")]
    pub(crate) of: Spanned<String>,
    /// Path of the trigger point, a bool or a number.
    #[schemars(with = "String")]
    pub(crate) on: Spanned<String>,
    /// `rising` (default), `falling` or `change`.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub(crate) edge: Option<Spanned<String>>,
}

#[derive(Debug, Deserialize, JsonSchema, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawAggregate {
    #[schemars(with = "String")]
    pub(crate) of: Spanned<String>,
    /// `min`, `max`, `mean`, `count`, `stddev`, `rms`, `range` or `delta`.
    #[schemars(with = "String")]
    pub(crate) function: Spanned<String>,
    #[schemars(with = "u32")]
    pub(crate) window_s: Spanned<u32>,
}

#[derive(Debug, Deserialize, JsonSchema, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawFilter {
    #[schemars(with = "String")]
    pub(crate) of: Spanned<String>,
    /// `lowpass`, `mean`, `median` or `rate`.
    #[schemars(with = "String")]
    pub(crate) function: Spanned<String>,
    /// Readings that `mean` and `median` use.
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) samples: Option<Spanned<u32>>,
    /// Time constant of `lowpass` in seconds.
    #[serde(default)]
    #[schemars(with = "Option<u32>")]
    pub(crate) tau_s: Option<Spanned<u32>>,
}

#[derive(Debug, Deserialize, JsonSchema, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawScale {
    #[serde(default)]
    pub(crate) factor: Option<f64>,
    #[serde(default)]
    pub(crate) offset: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawDeadband {
    #[serde(default)]
    pub(crate) abs: Option<f64>,
    #[serde(default)]
    pub(crate) percent: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawRange {
    #[serde(default)]
    pub(crate) min: Option<f64>,
    #[serde(default)]
    pub(crate) max: Option<f64>,
}
