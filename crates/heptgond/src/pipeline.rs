//! Mapping from raw connector readings to canonical samples (FR-D01..FR-D03).
//!
//! Looks up the point's declared type, converts the value exactly or marks the sample bad,
//! downgrades non-finite floats, and assigns the daemon epoch and per-point sequence number.
//! Transforms (scale, bit, deadband, heartbeat, stale) are in [`crate::transform`].

use std::cell::Cell;
use std::collections::HashMap;
use std::time::Instant;

use heptgon_api::{PointsNow, QualityPoint};
use heptgon_config::Config;
use heptgon_config::model::{
    ConnectorKind, LimitSettings, Parity as ConfigParity, SerialSettings, TransformSettings,
};
use heptgon_connector_ads::{AdsConnector, AdsOptions};
use heptgon_connector_bacnet::{BacnetConnector, BacnetOptions};
use heptgon_connector_dnp3::{Dnp3Connector, Dnp3Options};
use heptgon_connector_eip::{EipConnector, EipOptions};
use heptgon_connector_file::{FileConnector, FileOptions};
use heptgon_connector_fins::{FinsConnector, FinsOptions, Transport as FinsTransport};
use heptgon_connector_hostlink::{HostlinkConnector, HostlinkOptions};
use heptgon_connector_http::{HttpAuth, HttpConnector, HttpOptions};
use heptgon_connector_iec104::{Iec104Connector, Iec104Options};
use heptgon_connector_knx::{KnxConnector, KnxOptions};
use heptgon_connector_mbus::{MbusConnector, MbusOptions};
use heptgon_connector_mewtocol::{MewtocolConnector, MewtocolOptions};
use heptgon_connector_modbus::{Endian, ModbusConnector, ModbusOptions, Parity, Transport};
use heptgon_connector_mqtt::{
    MqttIngestConnector, MqttIngestOptions, Password as MqttPassword, TlsSettings as MqttTls,
    Version::{V5 as MqttVersion5, V311 as MqttVersion311},
};
use heptgon_connector_mtconnect::{MtconnectConnector, MtconnectOptions};
use heptgon_connector_opcua::{
    Alarms, Auth as UaAuth, Mode as UaMode, OpcUaConnector, OpcUaOptions, Policy as UaPolicy,
    Secret as UaSecret,
};
use heptgon_connector_s7::{S7Connector, S7Options};
use heptgon_connector_sdk::{AlarmReport, ConnectorError, PointSpec, Reading};
use heptgon_connector_sim::{SimConnector, SimOptions, Window};
use heptgon_connector_slmp::{SlmpConnector, SlmpOptions, XyRadix};
use heptgon_connector_snmp::{
    AuthProtocol as SnmpAuth, Security as SnmpWire, SnmpConnector, SnmpOptions,
};
use heptgon_connector_sparkplug::{SparkplugIngestConnector, SparkplugIngestOptions};
use heptgon_core::alarm::Alarm;
use heptgon_core::epoch::{EpochError, Sequencer, SequencerError};
use heptgon_core::hierarchy::PointId;
use heptgon_core::names::Segment;
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::sample::{Sample, SampleError, SampleParts, SourceRef};
use heptgon_core::time::UtcTime;
use heptgon_core::value::{DataType, Value};
use heptgon_plugin_host::{PluginConnector, PluginOptions, Processor};
use thiserror::Error;

/// Largest value of a point: text, bytes, JSON or array.
const MAX_VALUE_BYTES: usize = 256 * 1024;

/// Whether `value` is over [`MAX_VALUE_BYTES`]. Stops counting there.
fn is_huge(value: &Value) -> bool {
    /// Takes that many bytes, then fails.
    struct Room(usize);
    impl std::io::Write for Room {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(bytes.len())
                .ok_or(std::io::ErrorKind::FileTooLarge)?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let size = |value: &Value| match value {
        Value::String(text) => text.len(),
        Value::Bytes(bytes) => bytes.len(),
        _ => size_of::<u64>(),
    };
    match value {
        Value::Json(json) => serde_json::to_writer(Room(MAX_VALUE_BYTES), json).is_err(),
        Value::Array(array) => array.items().iter().map(size).sum::<usize>() > MAX_VALUE_BYTES,
        other => size(other) > MAX_VALUE_BYTES,
    }
}

use crate::connectors::AnyConnector;
use crate::derived::{DerivedPoint, Source};
use crate::limits::LimitState;
use crate::processors::ProcessorPlan;
use crate::transform::PointTransform;

/// A connection ready to be supervised.
#[derive(Debug)]
pub(crate) struct ConnectionPlan {
    pub(crate) id: Segment,
    pub(crate) specs: Vec<PointSpec>,
    /// Transforms of each point, in the order of `specs`.
    pub(crate) transforms: Vec<TransformSettings>,
    /// The points that are computed and not read (FR-D07).
    pub(crate) derived: Vec<(PointSpec, TransformSettings, DerivedPoint)>,
    pub(crate) connector: AnyConnector,
    /// The programs that compute points of this connection (FR-D14).
    pub(crate) processors: Vec<ProcessorPlan>,
    /// Scheduling of this connection (FR-C03).
    pub(crate) schedule: heptgon_config::model::ScheduleSettings,
    /// The connection's default polling interval, the default start jitter window.
    pub(crate) interval: std::time::Duration,
}

fn spec(
    conn: &heptgon_config::model::ConnectionConfig,
    p: &heptgon_config::model::PointConfig,
) -> PointSpec {
    PointSpec {
        id: conn.point_id(p),
        address: p.address.clone(),
        data_type: p.data_type.clone(),
        interval: p.interval,
    }
}

/// The specs of the points that a connection reads, in config order. Derived points are not read;
/// the config puts them after the others, so an index here is also an index into `conn.points`.
pub(crate) fn point_specs(conn: &heptgon_config::model::ConnectionConfig) -> Vec<PointSpec> {
    conn.points
        .iter()
        .filter(|p| p.derived.is_none())
        .map(|p| spec(conn, p))
        .collect()
}

/// Builds the connector of one connection for `specs`.
pub(crate) fn build_connector(
    node: &heptgon_config::model::NodeConfig,
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<AnyConnector, ConnectorError> {
    match conn.connector {
        ConnectorKind::Sim => {
            let s = conn.sim;
            let options = SimOptions {
                seed: s.seed,
                source_timestamps: s.source_timestamps,
                disconnect: s.disconnect.map(|w| Window {
                    every: w.every,
                    duration: w.duration,
                }),
                read_timeout: s.read_timeout.map(|w| Window {
                    every: w.every,
                    duration: w.duration,
                }),
            };
            SimConnector::new(options, specs)
                .map(AnyConnector::Sim)
                .map_err(|e| match e {
                    ConnectorError::Config(m) => {
                        ConnectorError::Config(format!("connection '{}': {m}", conn.id))
                    }
                    other => other,
                })
        }
        ConnectorKind::Modbus => build_modbus(conn, specs).map(AnyConnector::Modbus),
        ConnectorKind::Mqtt => build_mqtt(node, conn, specs).map(AnyConnector::Mqtt),
        ConnectorKind::Sparkplug => build_sparkplug(node, conn, specs).map(AnyConnector::Sparkplug),
        ConnectorKind::Plugin => {
            build_plugin(conn, specs).map(|c| AnyConnector::Plugin(Box::new(c)))
        }
        ConnectorKind::OpcUa => build_opcua(conn, specs).map(AnyConnector::OpcUa),
        ConnectorKind::Fins => build_fins(conn, specs).map(AnyConnector::Fins),
        ConnectorKind::Eip => build_eip(conn, specs).map(AnyConnector::Eip),
        ConnectorKind::Ads => build_ads(conn, specs).map(AnyConnector::Ads),
        ConnectorKind::Iec104 => build_iec104(conn, specs).map(AnyConnector::Iec104),
        ConnectorKind::Knx => build_knx(conn, specs).map(AnyConnector::Knx),
        ConnectorKind::Bacnet => build_bacnet(conn, specs).map(AnyConnector::Bacnet),
        ConnectorKind::Snmp => build_snmp(conn, specs).map(AnyConnector::Snmp),
        ConnectorKind::Dnp3 => build_dnp3(conn, specs).map(AnyConnector::Dnp3),
        ConnectorKind::Mtconnect => build_mtconnect(conn, specs).map(AnyConnector::Mtconnect),
        ConnectorKind::Mbus => build_mbus(conn, specs).map(AnyConnector::Mbus),
        ConnectorKind::Hostlink => build_hostlink(conn, specs).map(AnyConnector::Hostlink),
        ConnectorKind::Mewtocol => build_mewtocol(conn, specs).map(AnyConnector::Mewtocol),
        ConnectorKind::Http => build_http(conn, specs).map(AnyConnector::Http),
        ConnectorKind::File => build_file(conn, specs).map(AnyConnector::File),
        ConnectorKind::S7 => build_s7(conn, specs).map(AnyConnector::S7),
        ConnectorKind::Slmp => build_slmp(conn, specs).map(AnyConnector::Slmp),
    }
}

fn build_s7(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<S7Connector, ConnectorError> {
    let s = conn.s7.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!("connection '{}': missing s7 settings", conn.id))
    })?;
    let options = S7Options {
        host: s.host.clone(),
        port: s.port,
        rack: s.rack,
        slot: s.slot,
        pdu_size: s.pdu_size,
        timeout: conn.schedule.timeout,
    };
    S7Connector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

fn build_slmp(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<SlmpConnector, ConnectorError> {
    let s = conn.slmp.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!("connection '{}': missing slmp settings", conn.id))
    })?;
    let options = SlmpOptions {
        host: s.host.clone(),
        port: s.port,
        network: s.network,
        station: s.station,
        module_io: s.module_io,
        xy_radix: if s.xy_octal {
            XyRadix::Octal
        } else {
            XyRadix::Hex
        },
        timeout: conn.schedule.timeout,
    };
    SlmpConnector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

fn build_fins(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<FinsConnector, ConnectorError> {
    let s = conn.fins.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!("connection '{}': missing fins settings", conn.id))
    })?;
    let options = FinsOptions {
        host: s.host.clone(),
        port: s.port,
        transport: if s.udp {
            FinsTransport::Udp
        } else {
            FinsTransport::Tcp
        },
        dest_network: s.dest_network,
        dest_node: s.dest_node,
        dest_unit: s.dest_unit,
        source_node: s.source_node,
        timeout: conn.schedule.timeout,
    };
    FinsConnector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

fn build_eip(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<EipConnector, ConnectorError> {
    let s = conn.eip.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!("connection '{}': missing eip settings", conn.id))
    })?;
    let options = EipOptions {
        host: s.host.clone(),
        port: s.port,
        slot: s.slot,
        timeout: conn.schedule.timeout,
    };
    EipConnector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

fn build_ads(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<AdsConnector, ConnectorError> {
    let s = conn.ads.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!("connection '{}': missing ads settings", conn.id))
    })?;
    let options = AdsOptions {
        host: s.host.clone(),
        port: s.port,
        target_net_id: s.target_net_id,
        target_port: s.target_port,
        source_net_id: s.source_net_id,
        timeout: conn.schedule.timeout,
    };
    AdsConnector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

fn build_iec104(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<Iec104Connector, ConnectorError> {
    let s = conn.iec104.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!("connection '{}': missing iec104 settings", conn.id))
    })?;
    let options = Iec104Options {
        host: s.host.clone(),
        port: s.port,
        common_address: s.common_address,
        timeout: conn.schedule.timeout,
    };
    Iec104Connector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

fn build_knx(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<KnxConnector, ConnectorError> {
    let s = conn.knx.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!("connection '{}': missing knx settings", conn.id))
    })?;
    let options = KnxOptions {
        host: s.host.clone(),
        port: s.port,
        read_at_start: s.read_at_start,
        timeout: conn.schedule.timeout,
    };
    KnxConnector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

fn build_bacnet(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<BacnetConnector, ConnectorError> {
    let s = conn.bacnet.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!("connection '{}': missing bacnet settings", conn.id))
    })?;
    let options = BacnetOptions {
        host: s.host.clone(),
        port: s.port,
        timeout: conn.schedule.timeout,
    };
    BacnetConnector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

/// Reads the secrets of an SNMP connection; errors name the reference, never the value.
fn snmp_security(
    conn: &heptgon_config::model::ConnectionConfig,
    security: &heptgon_config::model::SnmpSecurity,
) -> Result<SnmpWire, ConnectorError> {
    use heptgon_config::model::SnmpSecurity;
    let read = |what: &str, r: &heptgon_config::secret::SecretRef| {
        r.resolve()
            .map(|s| s.expose().as_bytes().to_vec())
            .map_err(|e| ConnectorError::Config(format!("connection '{}': {what}: {e}", conn.id)))
    };
    Ok(match security {
        SnmpSecurity::V2c { community } => SnmpWire::V2c {
            community: read("community", community)?,
        },
        SnmpSecurity::V3 {
            user,
            sha1,
            auth_password,
            priv_password,
        } => SnmpWire::V3 {
            user: user.clone(),
            auth_protocol: if *sha1 {
                SnmpAuth::Sha1
            } else {
                SnmpAuth::Sha256
            },
            auth: read("auth_password", auth_password)?,
            privacy: priv_password
                .as_ref()
                .map(|r| read("priv_password", r))
                .transpose()?,
        },
    })
}

fn build_snmp(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<SnmpConnector, ConnectorError> {
    let s = conn.snmp.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!("connection '{}': missing snmp settings", conn.id))
    })?;
    let options = SnmpOptions {
        host: s.host.clone(),
        port: s.port,
        security: snmp_security(conn, &s.security)?,
        timeout: conn.schedule.timeout,
    };
    SnmpConnector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

fn build_dnp3(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<Dnp3Connector, ConnectorError> {
    let s = conn.dnp3.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!("connection '{}': missing dnp3 settings", conn.id))
    })?;
    let options = Dnp3Options {
        serial: serial_line(s.serial.as_ref()),
        host: s.host.clone(),
        port: s.port,
        outstation_address: s.outstation_address,
        master_address: s.master_address,
        timeout: conn.schedule.timeout,
    };
    Dnp3Connector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

fn build_mtconnect(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<MtconnectConnector, ConnectorError> {
    let s = conn.mtconnect.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!(
            "connection '{}': missing mtconnect settings",
            conn.id
        ))
    })?;
    let options = MtconnectOptions {
        host: s.host.clone(),
        port: s.port,
        device: s.device.clone(),
        timeout: conn.schedule.timeout,
    };
    MtconnectConnector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

fn build_hostlink(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<HostlinkConnector, ConnectorError> {
    let s = conn.hostlink.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!(
            "connection '{}': missing hostlink settings",
            conn.id
        ))
    })?;
    let options = HostlinkOptions {
        serial: serial_line(s.serial.as_ref()),
        host: s.host.clone(),
        port: s.port,
        timeout: conn.schedule.timeout,
    };
    HostlinkConnector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

fn serial_line(settings: Option<&SerialSettings>) -> Option<heptgon_serial::Line> {
    settings.map(|s| heptgon_serial::Line {
        device: s.device.clone(),
        baud: s.baud,
        parity: match s.parity {
            ConfigParity::None => heptgon_serial::Parity::None,
            ConfigParity::Even => heptgon_serial::Parity::Even,
            ConfigParity::Odd => heptgon_serial::Parity::Odd,
        },
        stop_bits: s.stop_bits,
    })
}

fn build_mewtocol(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<MewtocolConnector, ConnectorError> {
    let s = conn.mewtocol.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!(
            "connection '{}': missing mewtocol settings",
            conn.id
        ))
    })?;
    let options = MewtocolOptions {
        serial: serial_line(s.serial.as_ref()),
        host: s.host.clone(),
        port: s.port,
        station: s.station,
        timeout: conn.schedule.timeout,
    };
    MewtocolConnector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

fn build_http(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<HttpConnector, ConnectorError> {
    use heptgon_config::model::HttpCredentials;
    let named = |msg: String| ConnectorError::Config(format!("connection '{}': {msg}", conn.id));
    let s = conn
        .http
        .as_ref()
        .ok_or_else(|| named("missing http settings".into()))?;
    let resolve = |r: &heptgon_config::secret::SecretRef| {
        r.resolve()
            .map(|secret| secret.expose().to_owned())
            .map_err(|e| named(e.to_string()))
    };
    let auth = match &s.auth {
        None => None,
        Some(HttpCredentials::Bearer(token)) => Some(HttpAuth::Bearer(resolve(token)?)),
        Some(HttpCredentials::Basic { username, password }) => Some(HttpAuth::Basic {
            username: username.clone(),
            password: resolve(password)?,
        }),
    };
    let options = HttpOptions {
        url: s.url.clone(),
        ca_file: s.ca_file.clone(),
        auth,
        timeout: conn.schedule.timeout,
    };
    HttpConnector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => named(msg),
        other => other,
    })
}

/// The directory that `file` connections may read from. It belongs to the host, not to the
/// configuration, so that whoever edits the configuration cannot point at another file (ADR-0039).
fn ingest_dir() -> std::path::PathBuf {
    std::env::var_os("HEPTGON_INGEST_DIR")
        .unwrap_or_else(|| "/var/lib/heptgon-ingest".into())
        .into()
}

fn build_file(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<FileConnector, ConnectorError> {
    let named = |msg: String| ConnectorError::Config(format!("connection '{}': {msg}", conn.id));
    let s = conn
        .file
        .as_ref()
        .ok_or_else(|| named("missing file settings".into()))?;
    let options = FileOptions {
        root: ingest_dir(),
        name: s.name.clone(),
        timeout: conn.schedule.timeout,
        replay: s.replay,
    };
    FileConnector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => named(msg),
        other => other,
    })
}

fn build_mbus(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<MbusConnector, ConnectorError> {
    let s = conn.mbus.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!("connection '{}': missing mbus settings", conn.id))
    })?;
    let options = MbusOptions {
        serial: serial_line(s.serial.as_ref()),
        host: s.host.clone(),
        port: s.port,
        timeout: conn.schedule.timeout,
    };
    MbusConnector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

/// Most certificate files of an OPC UA trust store directory.
const MAX_TRUSTED_FILES: usize = 1024;

fn build_opcua(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<OpcUaConnector, ConnectorError> {
    use heptgon_config::model::{OpcUaAuth, OpcUaMode, OpcUaPolicy};
    let u = conn.opcua.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!("connection '{}': missing opcua settings", conn.id))
    })?;
    let fail = |what: &str, why: String| {
        ConnectorError::Config(format!("connection '{}': {what}: {why}", conn.id))
    };
    // Files are read once at start; errors name the path and the kind of failure, never the content.
    let read = |what: &str, path: &std::path::Path| {
        read_counted(path).map_err(|e| {
            fail(
                what,
                format!("cannot read '{}': {}", path.display(), e.kind()),
            )
        })
    };
    let client_certificate = u
        .client_certificate
        .as_deref()
        .map(|p| read("client_certificate", p))
        .transpose()?;
    let private_key = u
        .private_key
        .as_deref()
        .map(|p| read("private_key", p).map(UaSecret::new))
        .transpose()?;
    let mut trusted_certificates = Vec::new();
    if let Some(path) = &u.trust_store {
        if path.is_dir() {
            let mut names: Vec<_> = std::fs::read_dir(path)
                .map_err(|e| {
                    fail(
                        "trust_store",
                        format!("cannot read '{}': {}", path.display(), e.kind()),
                    )
                })?
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && p.extension()
                            .and_then(|x| x.to_str())
                            .is_some_and(|x| matches!(x, "pem" | "der" | "crt" | "cer"))
                })
                .take(MAX_TRUSTED_FILES + 1)
                .collect();
            names.sort();
            let too_large = || {
                let why = format!("cannot read '{}': too large", path.display());
                fail("trust_store", why)
            };
            if names.len() > MAX_TRUSTED_FILES {
                return Err(too_large());
            }
            // The whole store has the limit of one file.
            let mut total = 0;
            for n in names {
                let certificate = read("trust_store", &n)?;
                total += certificate.len() as u64;
                if total > heptgon_config::MAX_CONFIG_BYTES {
                    return Err(too_large());
                }
                trusted_certificates.push(certificate);
            }
        } else {
            trusted_certificates.push(read("trust_store", path)?);
        }
    }
    let auth = match &u.auth {
        OpcUaAuth::Anonymous => UaAuth::Anonymous,
        OpcUaAuth::Certificate => UaAuth::Certificate,
        OpcUaAuth::User { username, password } => UaAuth::User {
            username: username.clone(),
            password: UaSecret::new(
                password
                    .resolve()
                    .map_err(|e| fail("password", e.to_string()))?
                    .expose()
                    .as_bytes()
                    .to_vec(),
            ),
        },
    };
    let options = OpcUaOptions {
        endpoint: u.endpoint.clone(),
        policy: match u.security_policy {
            OpcUaPolicy::None => UaPolicy::None,
            OpcUaPolicy::Basic256Sha256 => UaPolicy::Basic256Sha256,
            OpcUaPolicy::Aes128Sha256RsaOaep => UaPolicy::Aes128Sha256RsaOaep,
            OpcUaPolicy::Aes256Sha256RsaPss => UaPolicy::Aes256Sha256RsaPss,
        },
        mode: match u.security_mode {
            OpcUaMode::None => UaMode::None,
            OpcUaMode::Sign => UaMode::Sign,
            OpcUaMode::SignAndEncrypt => UaMode::SignAndEncrypt,
        },
        auth,
        application_uri: u.application_uri.clone(),
        client_certificate,
        private_key,
        trusted_certificates,
        timeout: conn.schedule.timeout,
        sampling_ms: u.sampling_ms,
        publishing_ms: u.publishing_ms,
        queue_size: u.queue_size,
        alarms: u.alarms.as_ref().map(|a| Alarms {
            node: a.node.clone(),
            min_severity: a.min_severity,
        }),
    };
    OpcUaConnector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

fn build_modbus(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<ModbusConnector, ConnectorError> {
    use heptgon_config::model::{Endian as CfgEndian, ModbusTransport, Parity as CfgParity};
    let m = conn.modbus.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!("connection '{}': missing modbus settings", conn.id))
    })?;
    let endian = |e: CfgEndian| match e {
        CfgEndian::Big => Endian::Big,
        CfgEndian::Little => Endian::Little,
    };
    let options = ModbusOptions {
        transport: match &m.transport {
            ModbusTransport::Tcp { host, port } => Transport::Tcp {
                host: host.clone(),
                port: *port,
            },
            ModbusTransport::Rtu {
                device,
                baud,
                parity,
                stop_bits,
            } => Transport::Rtu {
                device: device.clone(),
                baud: *baud,
                parity: match parity {
                    CfgParity::None => Parity::None,
                    CfgParity::Even => Parity::Even,
                    CfgParity::Odd => Parity::Odd,
                },
                stop_bits: *stop_bits,
            },
        },
        unit_id: m.unit_id,
        byte_order: endian(m.byte_order),
        word_order: endian(m.word_order),
        address_base: m.address_base,
        max_registers_per_read: m.max_registers_per_read,
        max_coils_per_read: m.max_coils_per_read,
        max_gap: m.max_gap,
        timeout: std::time::Duration::from_secs(3),
    };
    ModbusConnector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

fn build_mqtt(
    node: &heptgon_config::model::NodeConfig,
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<MqttIngestConnector, ConnectorError> {
    use heptgon_config::model::MqttVersion;
    let m = conn.mqtt.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!("connection '{}': missing mqtt settings", conn.id))
    })?;
    let fail = |what: &str, why: String| {
        ConnectorError::Config(format!("connection '{}': {what}: {why}", conn.id))
    };
    // A password that cannot be resolved stops the start; the error never contains the secret.
    let password = match &m.password {
        None => None,
        Some(reference) => Some(MqttPassword::new(
            reference
                .resolve()
                .map_err(|e| fail("password", e.to_string()))?
                .expose()
                .to_owned(),
        )),
    };
    let tls = if m.url.tls {
        let ca_pem = match &m.ca_file {
            None => None,
            Some(path) => Some(read_counted(path).map_err(|e| {
                fail(
                    "ca_file",
                    format!("cannot read '{}': {}", path.display(), e.kind()),
                )
            })?),
        };
        let identity = crate::settings::client_identity(
            m.client_cert_file.as_deref(),
            m.client_key_file.as_deref(),
        )
        .map_err(|(path, reason)| {
            fail(
                "client certificate",
                format!("cannot read '{path}': {reason}"),
            )
        })?;
        Some(MqttTls { ca_pem, identity })
    } else {
        None
    };
    let options = MqttIngestOptions {
        host: m.url.host.clone(),
        port: m.url.port,
        version: match m.mqtt_version {
            MqttVersion::V311 => MqttVersion311,
            MqttVersion::V5 => MqttVersion5,
        },
        tls,
        qos: m.qos,
        client_id: m
            .client_id
            .clone()
            .unwrap_or_else(|| format!("heptgon-{}-{}-ingest", node.id, conn.id)),
        username: m.username.clone(),
        password,
        own_namespaces: vec![node.enterprise.to_string(), "spBv1.0".to_owned()],
        allow_own_namespace: m.allow_own_namespace,
        timeout: std::time::Duration::from_secs(5),
    };
    MqttIngestConnector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

fn build_sparkplug(
    node: &heptgon_config::model::NodeConfig,
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<SparkplugIngestConnector, ConnectorError> {
    use heptgon_config::model::MqttVersion;
    let s = conn.sparkplug.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!(
            "connection '{}': missing sparkplug settings",
            conn.id
        ))
    })?;
    let fail = |what: &str, why: String| {
        ConnectorError::Config(format!("connection '{}': {what}: {why}", conn.id))
    };
    // A password that cannot be resolved stops the start; the error never contains the secret.
    let password = match &s.password {
        None => None,
        Some(reference) => Some(MqttPassword::new(
            reference
                .resolve()
                .map_err(|e| fail("password", e.to_string()))?
                .expose()
                .to_owned(),
        )),
    };
    let tls = if s.url.tls {
        let ca_pem = match &s.ca_file {
            None => None,
            Some(path) => Some(read_counted(path).map_err(|e| {
                fail(
                    "ca_file",
                    format!("cannot read '{}': {}", path.display(), e.kind()),
                )
            })?),
        };
        let identity = crate::settings::client_identity(
            s.client_cert_file.as_deref(),
            s.client_key_file.as_deref(),
        )
        .map_err(|(path, reason)| {
            fail(
                "client certificate",
                format!("cannot read '{path}': {reason}"),
            )
        })?;
        Some(MqttTls { ca_pem, identity })
    } else {
        None
    };
    let options = SparkplugIngestOptions {
        host: s.url.host.clone(),
        port: s.url.port,
        version: match s.mqtt_version {
            MqttVersion::V311 => MqttVersion311,
            MqttVersion::V5 => MqttVersion5,
        },
        tls,
        client_id: s
            .client_id
            .clone()
            .unwrap_or_else(|| format!("heptgon-{}-{}-ingest", node.id, conn.id)),
        username: s.username.clone(),
        password,
        group_id: s.group_id.clone(),
        edge_node_id: s.edge_node_id.clone(),
        timeout: std::time::Duration::from_secs(5),
    };
    SparkplugIngestConnector::new(options, specs).map_err(|e| match e {
        ConnectorError::Config(msg) => {
            ConnectorError::Config(format!("connection '{}': {msg}", conn.id))
        }
        other => other,
    })
}

fn build_plugin(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<PluginConnector, ConnectorError> {
    let p = conn.plugin.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!("connection '{}': missing plugin settings", conn.id))
    })?;
    let mut secrets = std::collections::BTreeMap::new();
    // The error never contains the secret.
    for (name, reference) in &p.secrets {
        let value = reference.resolve().map_err(|e| {
            ConnectorError::Config(format!("connection '{}': secret '{name}': {e}", conn.id))
        })?;
        secrets.insert(name.clone(), value.expose().to_owned());
    }
    let options = PluginOptions {
        path: p.path.clone(),
        plugin_dir: heptgon_plugin_host::plugin_dir(),
        sha256: p.sha256.clone(),
        settings: p.settings.clone(),
        secrets,
        timeout: std::time::Duration::from_secs(10),
    };
    Ok(PluginConnector::new(options, specs))
}

/// The program is only looked at when it is started.
fn build_processor(
    conn: &heptgon_config::model::ConnectionConfig,
    p: &heptgon_config::model::ProcessorSettings,
) -> ProcessorPlan {
    let outputs: Vec<PointSpec> = p
        .outputs
        .iter()
        .filter_map(|path| conn.points.iter().find(|q| q.path == *path))
        .map(|q| spec(conn, q))
        .collect();
    let inputs: Vec<Source> = p
        .inputs
        .iter()
        .map(|i| {
            let of = i.connection.as_ref().unwrap_or(&conn.id);
            (of.clone(), i.path.clone())
        })
        .collect();
    let names = p.inputs.iter().map(ToString::to_string).collect();
    let options = PluginOptions {
        path: p.path.clone(),
        plugin_dir: heptgon_plugin_host::plugin_dir(),
        sha256: p.sha256.clone(),
        settings: p.settings.clone(),
        secrets: std::collections::BTreeMap::new(),
        timeout: std::time::Duration::from_secs(10),
    };
    ProcessorPlan {
        id: p.id.clone(),
        processor: Processor::new(options, names, &outputs, p.interval),
        inputs,
        outputs: outputs.into_iter().map(|p| p.id).collect(),
        interval: p.interval,
    }
}

/// The most that the files named by all connections of one configuration may take.
const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;

thread_local! {
    /// Read by the connectors built on this thread since `build_plan` started.
    static FILE_BYTES: Cell<usize> = const { Cell::new(0) };
}

fn read_counted(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    let bytes = heptgon_config::read_small_file(path)?;
    FILE_BYTES.set(FILE_BYTES.get().saturating_add(bytes.len()));
    Ok(bytes)
}

/// Builds every connector. A wrong point address is reported here, before anything starts.
pub(crate) fn build_plan(config: &Config) -> Result<Vec<ConnectionPlan>, ConnectorError> {
    let mut plans = Vec::new();
    FILE_BYTES.set(0);
    for conn in &config.connections {
        let specs = point_specs(conn);
        let connector = build_connector(&config.node, conn, &specs)?;
        // Every connector keeps its own copy of the files it names.
        if FILE_BYTES.get() > MAX_FILE_BYTES {
            return Err(ConnectorError::Config(format!(
                "the certificate and key files of the connections are over {MAX_FILE_BYTES} bytes together"
            )));
        }
        plans.push(ConnectionPlan {
            id: conn.id.clone(),
            specs,
            transforms: conn
                .points
                .iter()
                .filter(|p| p.derived.is_none())
                .map(|p| p.transform)
                .collect(),
            derived: conn
                .points
                .iter()
                .filter_map(|p| {
                    let state = DerivedPoint::new(&conn.id, p)?;
                    Some((spec(conn, p), p.transform, state))
                })
                .collect(),
            connector,
            processors: conn
                .processors
                .iter()
                .map(|p| build_processor(conn, p))
                .collect(),
            schedule: conn.schedule,
            interval: conn.interval,
        });
    }
    Ok(plans)
}

#[derive(Debug, Error)]
pub(crate) enum MapError {
    #[error("random source failed: {0}")]
    Epoch(#[from] EpochError),
    #[error(transparent)]
    Sequencer(#[from] SequencerError),
    #[error("internal error: {0}")]
    Sample(#[from] SampleError),
    #[error("unknown point index {0}")]
    UnknownPoint(usize),
}

/// What a point last read, for `GET /v1/connections/{id}/values`.
#[derive(Debug, Clone)]
pub(crate) struct LastReading {
    /// The last value that was not missing; kept when the quality turns bad.
    pub(crate) value: Option<Value>,
    /// Edge time of that value.
    pub(crate) value_ts: Option<UtcTime>,
    /// Source time of that value.
    pub(crate) source_ts: Option<UtcTime>,
    pub(crate) quality: Quality,
    pub(crate) reason: Option<QualityReason>,
    /// Edge time of the last reading, good or not.
    pub(crate) read_ts: UtcTime,
}

#[derive(Debug)]
struct PointInfo {
    id: PointId,
    address: String,
    connection: Segment,
    data_type: DataType,
    transform: PointTransform,
    /// Set for a computed point.
    derived: Option<DerivedPoint>,
    /// Set for a point with alarm limits.
    limits: Option<LimitState>,
    counts: Counts,
    /// Slots of the derived points that collect the readings of this one.
    feeds: Vec<usize>,
    last: Option<LastReading>,
    /// `false` once a reload removed the point; its slot stays for its `seq` counter.
    configured: bool,
}

/// The counter of the points with this last quality.
fn counter(now: &mut PointsNow, quality: Option<Quality>) -> &mut usize {
    match quality {
        Some(Quality::Good) => &mut now.good,
        Some(Quality::Uncertain) => &mut now.uncertain,
        Some(Quality::Bad) => &mut now.bad,
        None => &mut now.unread,
    }
}

/// Moves a configured point to the counter of its new quality. Most readings change nothing.
fn recount(
    points_now: &mut HashMap<String, PointsNow>,
    info: &PointInfo,
    before: Option<Quality>,
    after: Option<Quality>,
) {
    if before != after
        && info.configured
        && let Some(now) = points_now.get_mut(info.connection.as_str())
    {
        *counter(now, before) -= 1;
        *counter(now, after) += 1;
    }
}

/// What was read of a point since the daemon started.
#[derive(Debug, Clone, Copy, Default)]
struct Counts {
    readings: u64,
    uncertain: u64,
    bad: u64,
    /// Times it was marked stale because the source was silent.
    stale: u64,
    /// Times it turned bad.
    outages: u64,
}

impl Counts {
    fn add(&mut self, before: Option<Quality>, quality: Quality) {
        self.readings += 1;
        self.uncertain += u64::from(quality == Quality::Uncertain);
        self.bad += u64::from(quality == Quality::Bad);
        self.outages += u64::from(quality == Quality::Bad && before != Some(Quality::Bad));
    }
}

/// The report of a limit that a point passed or came back within.
fn limit_alarm(
    connection: Segment,
    id: &PointId,
    cfg: LimitSettings,
    condition: &str,
    active: bool,
    edge_ts: UtcTime,
) -> AlarmReport {
    let limit = if condition == "high" {
        ("above", cfg.high)
    } else {
        ("below", cfg.low)
    };
    let mut message = format!(
        "{} is {} {}",
        id.point(),
        limit.0,
        limit.1.unwrap_or_default()
    );
    if !active {
        message = format!("{} is back within the {condition} limit", id.point());
    }
    AlarmReport {
        connection,
        alarm: Alarm {
            id: format!("limit:{id}:{condition}:{}", edge_ts.unix_nanos()),
            source: id.to_string(),
            condition: Some(condition.to_owned()),
            message,
            severity: cfg.severity,
            active: Some(active),
            acked: None,
            ts: Some(edge_ts),
        },
        edge_ts,
    }
}

/// Turns readings into samples. One per daemon: the epoch is per daemon (ADR-0007).
#[derive(Debug)]
pub(crate) struct Mapper {
    points: Vec<PointInfo>,
    slots: HashMap<PointId, usize>,
    /// The points that run, as derived points name their inputs.
    names: HashMap<Source, usize>,
    sequencer: Sequencer,
    /// Slots of the derived points, each after the ones it uses (FR-D13).
    order: Vec<usize>,
    /// Connections whose source is up, for heartbeat and stale handling.
    online: HashMap<Segment, bool>,
    /// Counted along by connection, so that the status does not walk all points.
    points_now: HashMap<String, PointsNow>,
    /// Limit alarms not yet taken.
    alarms: Vec<AlarmReport>,
}

impl Mapper {
    pub(crate) fn new(plan: &[ConnectionPlan]) -> Result<Self, MapError> {
        let mut mapper = Self {
            points: Vec::new(),
            slots: HashMap::new(),
            names: HashMap::new(),
            order: Vec::new(),
            sequencer: Sequencer::new(0)?,
            online: HashMap::new(),
            points_now: HashMap::new(),
            alarms: Vec::new(),
        };
        for c in plan {
            mapper.register(c);
        }
        Ok(mapper)
    }

    /// Gives every point of `plan` a slot and returns the slots of the points that are read, in
    /// their order. A point that already has one keeps it, and with it its `seq` counter
    /// (ADR-0011); its transform state and settings are replaced.
    pub(crate) fn register(&mut self, plan: &ConnectionPlan) -> Vec<usize> {
        for p in &mut self.points {
            p.configured &= p.connection != plan.id;
        }
        let unread = PointsNow {
            unread: plan.specs.len() + plan.derived.len(),
            ..PointsNow::default()
        };
        self.points_now.insert(plan.id.to_string(), unread);
        let slots: Vec<usize> = plan
            .specs
            .iter()
            .zip(&plan.transforms)
            .map(|(s, t)| self.place(&plan.id, s, *t, None))
            .collect();
        for (s, t, state) in &plan.derived {
            self.place(&plan.id, s, *t, Some(state.clone()));
        }
        self.relink();
        slots
    }

    /// Finds the inputs of the derived points again. Needed after every change of the points that
    /// run: an input may be on another connection than the point that uses it (FR-D11).
    fn relink(&mut self) {
        self.names.clear();
        for (slot, p) in self.points.iter_mut().enumerate() {
            p.feeds.clear();
            if p.configured {
                let name = (p.connection.clone(), p.id.point().clone());
                self.names.insert(name, slot);
            }
        }
        let links: Vec<(usize, usize)> = self
            .points
            .iter()
            .enumerate()
            .filter(|(_, p)| p.configured)
            .filter_map(|(slot, p)| {
                let input = p.derived.as_ref()?.collects()?;
                Some((*self.names.get(input)?, slot))
            })
            .collect();
        for (input, slot) in links {
            if let Some(input) = self.points.get_mut(input) {
                input.feeds.push(slot);
            }
        }
        self.order = self.computing_order();
    }

    /// Depth first over the inputs. The configuration has no cycles; `seen` ends one anyway.
    fn computing_order(&self) -> Vec<usize> {
        let uses = |slot: usize| -> Vec<usize> {
            let derived = self.points.get(slot).and_then(|p| p.derived.as_ref());
            derived
                .map(|d| d.sources())
                .unwrap_or_default()
                .into_iter()
                .filter_map(|source| self.names.get(source).copied())
                .collect()
        };
        let mut order = Vec::new();
        let mut seen = vec![false; self.points.len()];
        // `true` once the inputs of the slot are on the stack above it.
        let mut stack: Vec<(usize, bool)> = self
            .points
            .iter()
            .enumerate()
            .filter(|(_, p)| p.configured && p.derived.is_some())
            .map(|(slot, _)| (slot, false))
            .rev()
            .collect();
        while let Some((slot, ready)) = stack.pop() {
            if ready {
                if self.points.get(slot).is_some_and(|p| p.derived.is_some()) {
                    order.push(slot);
                }
            } else if seen.get(slot) == Some(&false) {
                seen[slot] = true;
                stack.push((slot, true));
                stack.extend(uses(slot).into_iter().map(|input| (input, false)));
            }
        }
        order
    }

    fn place(
        &mut self,
        connection: &Segment,
        spec: &PointSpec,
        transform: TransformSettings,
        derived: Option<DerivedPoint>,
    ) -> usize {
        let info = PointInfo {
            id: spec.id.clone(),
            address: spec.address.clone(),
            connection: connection.clone(),
            data_type: spec.data_type.clone(),
            transform: PointTransform::new(transform),
            derived,
            limits: transform.limits.map(LimitState::new),
            counts: Counts::default(),
            feeds: Vec::new(),
            last: None,
            configured: true,
        };
        if let Some(&slot) = self.slots.get(&spec.id) {
            // The counts are of the point, not of the config that runs.
            let counts = self.points[slot].counts;
            self.points[slot] = PointInfo { counts, ..info };
            slot
        } else {
            let slot = self.sequencer.add_point();
            self.points.push(info);
            self.slots.insert(spec.id.clone(), slot);
            slot
        }
    }

    /// The counts of the points that run, in the order of their slots.
    pub(crate) fn quality(&self) -> Vec<QualityPoint> {
        self.points
            .iter()
            .filter(|p| p.configured)
            .map(|p| QualityPoint {
                connection: p.connection.to_string(),
                point: p.id.to_string(),
                readings: p.counts.readings,
                uncertain: p.counts.uncertain,
                bad: p.counts.bad,
                stale: p.counts.stale,
                outages: p.counts.outages,
            })
            .collect()
    }

    /// The alarms of the limits that readings passed since the last call.
    pub(crate) fn take_alarms(&mut self) -> Vec<AlarmReport> {
        std::mem::take(&mut self.alarms)
    }

    pub(crate) fn sequencer(&self) -> &Sequencer {
        &self.sequencer
    }

    /// The last reading of a point, or `None` if it was never read.
    pub(crate) fn last(&self, id: &PointId) -> Option<&LastReading> {
        self.points.get(*self.slots.get(id)?)?.last.as_ref()
    }

    /// The slot of a point, if it has one.
    pub(crate) fn slot(&self, id: &PointId) -> Option<usize> {
        self.slots.get(id).copied()
    }

    /// The last reading of a point as an input of a processor, `None` if it was never read.
    pub(crate) fn input(&self, source: &Source) -> Option<Reading> {
        let l = self.points.get(*self.names.get(source)?)?.last.as_ref()?;
        Some(Reading {
            value: l.value.clone().filter(|_| l.quality != Quality::Bad),
            quality: l.quality,
            reason: l.reason,
            source_ts: l.source_ts,
        })
    }

    /// The points of a connection by the quality of their last reading.
    pub(crate) fn points_now(&self, connection: &str) -> Option<PointsNow> {
        self.points_now.get(connection).copied()
    }

    /// Records that a connection's source is up or down. Coming up restarts the stale clock.
    /// Silences the points of a connection that this gateway stops reading for another one:
    /// no heartbeat or stale sample may follow. `register` brings them back.
    pub(crate) fn unregister(&mut self, connection: &Segment) {
        for p in &mut self.points {
            p.configured &= p.connection != *connection;
        }
        self.online.remove(connection);
        self.points_now.remove(connection.as_str());
        self.relink();
    }

    pub(crate) fn set_online(&mut self, connection: &Segment, online: bool, now: Instant) {
        self.online.insert(connection.clone(), online);
        if online {
            for p in self
                .points
                .iter_mut()
                .filter(|p| &p.connection == connection)
            {
                p.transform.reset_input(now);
            }
        }
    }

    /// Heartbeat, stale and derived samples that are due at `now`.
    pub(crate) fn tick(&mut self, now: Instant, edge_ts: UtcTime) -> Result<Vec<Sample>, MapError> {
        let mut due = Vec::new();
        for (index, p) in self.points.iter_mut().enumerate() {
            // A removed point keeps its slot, but nothing reads it any more.
            if !p.configured || !p.transform.needs_ticks() {
                continue;
            }
            let online = self.online.get(&p.connection).copied().unwrap_or(false);
            if let Some(s) = p.transform.tick(now, online) {
                if s.reason == Some(QualityReason::Stale) {
                    p.counts.stale += 1;
                }
                if let Some(last) = &mut p.last {
                    let before = last.quality;
                    last.quality = s.quality;
                    last.reason = s.reason;
                    recount(&mut self.points_now, p, Some(before), Some(s.quality));
                }
                due.push((index, s));
            }
        }
        let mut samples = due
            .into_iter()
            .map(|(index, s)| self.build(index, s.value, s.quality, s.reason, None, edge_ts))
            .collect::<Result<Vec<_>, _>>()?;
        for index in self.order.clone() {
            let Some(mut state) = self
                .points
                .get_mut(index)
                .filter(|p| p.configured)
                .and_then(|p| p.derived.take())
            else {
                continue;
            };
            let reading = state.due(now, |input| {
                let slot = *self.names.get(input)?;
                self.points.get(slot)?.last.as_ref()
            });
            if let Some(p) = self.points.get_mut(index) {
                p.derived = Some(state);
            }
            if let Some(reading) = reading {
                samples.extend(self.map(index, reading, edge_ts, now)?);
            }
        }
        Ok(samples)
    }

    /// Maps one reading. `index` is the daemon-wide point number. Returns `None` when a
    /// transform suppressed the sample (it does not consume a `seq`).
    pub(crate) fn map(
        &mut self,
        index: usize,
        reading: Reading,
        edge_ts: UtcTime,
        now: Instant,
    ) -> Result<Option<Sample>, MapError> {
        let info = self
            .points
            .get_mut(index)
            .ok_or(MapError::UnknownPoint(index))?;
        let Reading {
            value,
            mut quality,
            mut reason,
            source_ts,
        } = reading;

        let mut value = match value {
            // A bad reading must not carry a value (FR-C05).
            Some(_) if quality == Quality::Bad => None,
            Some(v) => match info.transform.pre(v).map_err(Some).and_then(|v| {
                v.coerce(&info.data_type)
                    .map_err(|e| Some(e.quality_reason()))
            }) {
                Ok(converted) => Some(converted),
                Err(why) => {
                    quality = Quality::Bad;
                    reason = why;
                    None
                }
            },
            None => {
                if quality != Quality::Bad {
                    quality = Quality::Bad;
                    reason = Some(QualityReason::Unknown);
                }
                None
            }
        };
        if value.as_ref().is_some_and(is_huge) {
            value = None;
            quality = Quality::Bad;
            reason = Some(QualityReason::TypeMismatch);
        }
        if quality == Quality::Good && value.as_ref().is_some_and(|v| v.has_non_finite()) {
            quality = Quality::Uncertain;
            reason = Some(QualityReason::NonFinite);
        }
        if quality == Quality::Good {
            reason = None;
        } else if reason.is_none() {
            reason = Some(QualityReason::Unknown);
        }
        if quality == Quality::Bad {
            value = None;
        }
        // Recorded before `admit`: a suppressed reading is still the point's latest one.
        let before = info.last.as_ref().map(|last| last.quality);
        let last = info.last.get_or_insert(LastReading {
            value: None,
            value_ts: None,
            source_ts: None,
            quality,
            reason,
            read_ts: edge_ts,
        });
        if let Some(v) = &value {
            last.value = Some(v.clone());
            last.value_ts = Some(edge_ts);
            last.source_ts = source_ts;
        }
        last.quality = quality;
        last.reason = reason;
        last.read_ts = edge_ts;
        info.counts.add(before, quality);
        recount(&mut self.points_now, info, before, Some(quality));
        // Before the deadband too: a value past a limit counts even if it is not published.
        if quality == Quality::Good
            && let Some(limits) = &mut info.limits
            && let Some(x) = value.as_ref().and_then(Value::to_f64)
        {
            for (condition, active) in limits.check(x) {
                self.alarms.push(limit_alarm(
                    info.connection.clone(),
                    &info.id,
                    limits.settings(),
                    condition,
                    active,
                    edge_ts,
                ));
            }
        }
        // Before the deadband: an aggregate is about the readings, not about what was published.
        if !info.feeds.is_empty() {
            for slot in info.feeds.clone() {
                if let Some(d) = self.points.get_mut(slot).and_then(|p| p.derived.as_mut()) {
                    d.collect(value.as_ref(), quality, reason, now);
                }
            }
        }
        let info = self
            .points
            .get_mut(index)
            .ok_or(MapError::UnknownPoint(index))?;
        if !info.transform.admit(value.as_ref(), quality, now) {
            return Ok(None);
        }
        self.build(index, value, quality, reason, source_ts, edge_ts)
            .map(Some)
    }

    fn build(
        &mut self,
        index: usize,
        value: Option<heptgon_core::value::Value>,
        quality: Quality,
        reason: Option<QualityReason>,
        source_ts: Option<UtcTime>,
        edge_ts: UtcTime,
    ) -> Result<Sample, MapError> {
        let assigned = self.sequencer.next(index)?;
        let info = self
            .points
            .get(index)
            .ok_or(MapError::UnknownPoint(index))?;
        Ok(Sample::new(SampleParts {
            point: info.id.clone(),
            value,
            quality,
            quality_reason: reason,
            source_ts,
            edge_ts,
            seq: assigned.seq,
            epoch: assigned.epoch,
            source: SourceRef {
                connection: info.connection.clone(),
                address: info.address.clone(),
            },
        })?)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::{Strategy, any, prop_assert_eq, prop_oneof, proptest};

    use super::*;

    /// Maps with the current time and expects a sample (no transforms in these tests).
    trait Map1 {
        fn map1(&mut self, i: usize, r: Reading, ts: UtcTime) -> Result<Sample, MapError>;
    }
    impl Map1 for Mapper {
        fn map1(&mut self, i: usize, r: Reading, ts: UtcTime) -> Result<Sample, MapError> {
            self.map(i, r, ts, Instant::now())
                .map(|s| s.expect("no transform configured"))
        }
    }

    const YAML: &str = "\
node: { id: n1, enterprise: e, site: s }
sinks: [{ id: j, type: mqtt-json, url: 'mqtt://localhost', queue: { overflow: drop_oldest } }]
connections:
  - id: c1
    connector: sim
    asset: a1
    points:
      - { path: f, address: sine, type: float64 }
      - { path: i, address: counter, type: int16 }
  - id: c2
    connector: sim
    asset: a2
    points:
      - { path: t, address: toggle, type: bool }
";

    fn mapper() -> (Mapper, Vec<ConnectionPlan>) {
        let config = Config::parse(YAML).unwrap();
        let plan = build_plan(&config).unwrap();
        (Mapper::new(&plan).unwrap(), plan)
    }

    fn now() -> UtcTime {
        UtcTime::from_unix_nanos(1_700_000_000_000_000_000).unwrap()
    }

    #[test]
    fn a_reading_past_a_limit_raises_an_alarm_even_when_the_deadband_drops_it() {
        let yaml = YAML.replace(
            "{ path: f, address: sine, type: float64 }",
            "{ path: f, address: sine, type: float64, deadband: { abs: 50 }, alarm: { high: 80 } }",
        );
        let config = Config::parse(&yaml).unwrap();
        let mut m = Mapper::new(&build_plan(&config).unwrap()).unwrap();
        let read = |m: &mut Mapper, v: f64, quality: Quality| {
            let reading = Reading {
                value: Some(Value::F64(v)),
                quality,
                reason: None,
                source_ts: None,
            };
            m.map(0, reading, now(), Instant::now()).unwrap()
        };
        read(&mut m, 70.0, Quality::Good);
        assert!(m.take_alarms().is_empty());
        assert!(read(&mut m, 90.0, Quality::Uncertain).is_some());
        assert!(m.take_alarms().is_empty(), "only good values count");
        read(&mut m, 91.0, Quality::Good);
        let raised = m.take_alarms();
        let a = &raised[0];
        assert_eq!(a.connection.as_str(), "c1");
        assert_eq!(a.alarm.condition.as_deref(), Some("high"));
        assert_eq!((a.alarm.active, a.alarm.severity), (Some(true), 500));
        assert!(a.alarm.source.ends_with("/f"), "{}", a.alarm.source);
        assert_eq!(a.alarm.message, "f is above 80");
        assert!(
            read(&mut m, 79.0, Quality::Good).is_none(),
            "within the deadband"
        );
        assert_eq!(m.take_alarms()[0].alarm.active, Some(false));
    }

    #[test]
    fn the_quality_of_each_point_is_counted_and_kept_over_a_reload() {
        let (mut m, plan) = mapper();
        for (value, quality) in [
            (Some(1.0), Quality::Good),
            (None, Quality::Bad),
            (None, Quality::Bad),
            (Some(2.0), Quality::Uncertain),
            (None, Quality::Bad),
        ] {
            let reading = Reading {
                value: value.map(Value::F64),
                quality,
                reason: None,
                source_ts: None,
            };
            m.map(0, reading, now(), Instant::now()).unwrap();
        }
        m.register(&plan[0]);
        let report = m.quality();
        let f = &report[0];
        assert_eq!((f.connection.as_str(), f.point.as_str()), ("c1", "a1/f"));
        assert_eq!((f.readings, f.bad, f.uncertain, f.outages), (5, 3, 1, 2));
        assert_eq!((report.len(), report[1].readings), (3, 0));
    }

    #[test]
    fn points_get_slots_across_connections_and_keep_them_when_registered_again() {
        let (mut m, plan) = mapper();
        let slots: Vec<Vec<usize>> = plan.iter().map(|p| m.register(p)).collect();
        assert_eq!(slots, [vec![0, 1], vec![2]]);
        // A point that exists keeps its slot, so its seq continues (ADR-0011).
        let s = m
            .map1(1, Reading::good(Value::I64(1), None), now())
            .unwrap();
        assert_eq!(s.seq().get(), 1);
        assert_eq!(m.register(&plan[0]), [0, 1]);
        let s = m
            .map1(1, Reading::good(Value::I64(2), None), now())
            .unwrap();
        assert_eq!(s.seq().get(), 2);
    }

    #[test]
    fn bad_sim_address_is_reported_with_the_connection() {
        let config = Config::parse(&YAML.replace("address: toggle", "address: wobble")).unwrap();
        let err = build_plan(&config).unwrap_err();
        assert_eq!(
            err,
            ConnectorError::Config("connection 'c2': point 'a2/t': unknown signal 'wobble'".into())
        );
    }

    /// A source could otherwise fill the memory and the queues, with one value.
    #[test]
    fn a_huge_value_is_bad() {
        let yaml = YAML
            .replace("type: int16", "type: string")
            .replace("type: bool", "type: json");
        let plan = build_plan(&Config::parse(&yaml).unwrap()).unwrap();
        let mut m = Mapper::new(&plan).unwrap();
        for (slot, size, quality) in [
            (1, MAX_VALUE_BYTES, Quality::Good),
            (1, MAX_VALUE_BYTES + 1, Quality::Bad),
            (2, MAX_VALUE_BYTES / 2, Quality::Good),
            (2, MAX_VALUE_BYTES, Quality::Bad),
        ] {
            let text = "x".repeat(size);
            let value = match slot {
                1 => Value::String(text),
                _ => Value::Json(serde_json::json!([[], text])),
            };
            let s = m.map1(slot, Reading::good(value, None), now()).unwrap();
            assert_eq!(s.quality(), quality, "{slot} {size}");
            assert_eq!(s.value().is_some(), quality == Quality::Good);
        }
    }

    #[test]
    fn good_reading_is_converted_and_numbered() {
        let (mut m, _) = mapper();
        let s = m
            .map1(1, Reading::good(Value::I64(7), None), now())
            .unwrap();
        assert_eq!(s.value(), Some(&Value::I16(7)));
        assert_eq!(s.quality(), Quality::Good);
        assert_eq!(s.seq().get(), 1);
        assert_eq!(s.epoch(), m.sequencer().epoch());
        let s2 = m
            .map1(1, Reading::good(Value::I64(8), None), now())
            .unwrap();
        assert_eq!(s2.seq().get(), 2);
        let other = m
            .map1(0, Reading::good(Value::F64(1.5), None), now())
            .unwrap();
        assert_eq!(other.seq().get(), 1, "each point has its own counter");
    }

    #[test]
    fn inexact_conversion_becomes_bad_type_mismatch() {
        let (mut m, _) = mapper();
        let s = m
            .map1(1, Reading::good(Value::I64(70_000), None), now())
            .unwrap();
        assert_eq!((s.quality(), s.value()), (Quality::Bad, None));
        assert!(s.quality_reason().is_some());
        let s = m
            .map1(1, Reading::good(Value::String("x".into()), None), now())
            .unwrap();
        assert_eq!(s.quality(), Quality::Bad);
    }

    #[test]
    fn nan_is_downgraded_to_uncertain_non_finite() {
        let (mut m, _) = mapper();
        let s = m
            .map1(0, Reading::good(Value::F64(f64::NAN), None), now())
            .unwrap();
        assert_eq!(
            (s.quality(), s.quality_reason()),
            (Quality::Uncertain, Some(QualityReason::NonFinite))
        );
        assert!(s.value().is_some());
    }

    #[test]
    fn bad_never_keeps_a_value_and_gaps_get_a_reason() {
        let (mut m, _) = mapper();
        let sneaky = Reading {
            value: Some(Value::F64(1.0)),
            quality: Quality::Bad,
            reason: Some(QualityReason::CommFailure),
            source_ts: None,
        };
        let s = m.map1(0, sneaky, now()).unwrap();
        assert_eq!((s.quality(), s.value()), (Quality::Bad, None));
        let empty_good = Reading {
            value: None,
            quality: Quality::Good,
            reason: None,
            source_ts: None,
        };
        let s = m.map1(0, empty_good, now()).unwrap();
        assert_eq!(
            (s.quality(), s.quality_reason()),
            (Quality::Bad, Some(QualityReason::Unknown))
        );
        let no_reason = Reading {
            value: Some(Value::F64(1.0)),
            quality: Quality::Uncertain,
            reason: None,
            source_ts: None,
        };
        let s = m.map1(0, no_reason, now()).unwrap();
        assert_eq!(s.quality_reason(), Some(QualityReason::Unknown));
    }

    #[test]
    fn source_timestamp_is_kept() {
        let (mut m, _) = mapper();
        let t = UtcTime::from_unix_nanos(1_600_000_000_000_000_000).unwrap();
        let s = m
            .map1(0, Reading::good(Value::F64(1.0), Some(t)), now())
            .unwrap();
        assert_eq!(s.source_ts(), Some(t));
        assert_eq!(s.ts(), t);
    }

    #[test]
    fn unknown_point_is_an_error() {
        let (mut m, _) = mapper();
        assert!(matches!(
            m.map1(9, Reading::bad(QualityReason::Timeout), now()),
            Err(MapError::UnknownPoint(9))
        ));
    }

    const TRANSFORMS: &str = "\
node: { id: n1, enterprise: e, site: s }
sinks: [{ id: j, type: mqtt-json, url: 'mqtt://localhost', queue: { overflow: drop_oldest } }]
connections:
  - id: c1
    connector: sim
    asset: a1
    points:
      - { path: t, address: sine, type: float64, scale: { factor: 0.1, offset: 0 }, deadband: { abs: 1 }, heartbeat_s: 60, stale_after_s: 30 }
      - { path: flag, address: counter, type: bool, bit: 2 }
      - { path: whole, address: counter, type: int32, scale: { factor: 10, offset: 0 } }
";

    fn transformed() -> Mapper {
        let config = Config::parse(TRANSFORMS).unwrap();
        let plan = build_plan(&config).unwrap();
        Mapper::new(&plan).unwrap()
    }

    #[test]
    fn scaled_values_are_deadbanded_and_a_suppressed_sample_takes_no_seq() {
        let mut m = transformed();
        let n = Instant::now();
        let put =
            |m: &mut Mapper, raw: i64| m.map(0, Reading::good(Value::I64(raw), None), now(), n);
        assert_eq!(
            put(&mut m, 100).unwrap().unwrap().value(),
            Some(&Value::F64(10.0))
        );
        assert!(
            put(&mut m, 105).unwrap().is_none(),
            "10.5 is inside the band"
        );
        assert!(put(&mut m, 106).unwrap().is_none());
        let s = put(&mut m, 120).unwrap().unwrap();
        assert_eq!(
            (s.value(), s.seq().get()),
            (Some(&Value::F64(12.0)), 2),
            "no gap in seq"
        );
    }

    #[test]
    fn bit_extraction_gives_a_bool_and_a_bad_source_stays_bad() {
        let mut m = transformed();
        let n = Instant::now();
        let s = m
            .map(1, Reading::good(Value::I64(4), None), now(), n)
            .unwrap()
            .unwrap();
        assert_eq!(s.value(), Some(&Value::Bool(true)));
        let s = m
            .map(1, Reading::good(Value::String("x".into()), None), now(), n)
            .unwrap()
            .unwrap();
        assert_eq!(s.quality(), Quality::Bad);
        let bad = m
            .map(0, Reading::bad(QualityReason::Timeout), now(), n)
            .unwrap()
            .unwrap();
        assert_eq!(
            bad.quality(),
            Quality::Bad,
            "a bad input is never scaled into good"
        );
    }

    #[test]
    fn a_scaled_value_that_does_not_fit_the_declared_type_is_bad() {
        let mut m = transformed();
        let n = Instant::now();
        let ok = m
            .map(2, Reading::good(Value::I64(3), None), now(), n)
            .unwrap()
            .unwrap();
        assert_eq!(ok.value(), Some(&Value::I32(30)));
        let big = m
            .map(2, Reading::good(Value::I64(1 << 40), None), now(), n)
            .unwrap()
            .unwrap();
        assert_eq!(big.quality(), Quality::Bad);
    }

    #[test]
    fn heartbeat_and_stale_come_from_ticks_while_the_connection_is_online() {
        let mut m = transformed();
        let seg = Segment::new("c1").unwrap();
        let n = Instant::now();
        m.set_online(&seg, true, n);
        m.map(0, Reading::good(Value::I64(100), None), now(), n)
            .unwrap()
            .unwrap();
        assert!(
            m.tick(n + std::time::Duration::from_secs(10), now())
                .unwrap()
                .is_empty()
        );
        let late = m
            .tick(n + std::time::Duration::from_secs(31), now())
            .unwrap();
        assert_eq!(late.len(), 1);
        assert_eq!(
            (late[0].quality(), late[0].quality_reason()),
            (Quality::Uncertain, Some(QualityReason::Stale))
        );
        assert_eq!(late[0].seq().get(), 2);
        m.set_online(&seg, false, n);
        assert!(
            m.tick(n + std::time::Duration::from_secs(500), now())
                .unwrap()
                .is_empty()
        );
    }

    const DEADBAND: &str = "\
node: { id: n1, enterprise: e, site: s }
sinks: [{ id: j, type: mqtt-json, url: 'mqtt://localhost', queue: { overflow: drop_oldest } }]
connections:
  - id: c1
    connector: sim
    asset: a1
    points:
      - { path: f, address: sine, type: float64, deadband: { abs: 5 } }
";

    fn at(seconds: i128) -> UtcTime {
        UtcTime::from_unix_nanos((1_700_000_000 + seconds) * 1_000_000_000).unwrap()
    }

    fn id_of(m: &Mapper, slot: usize) -> PointId {
        m.points[slot].id.clone()
    }

    #[test]
    fn the_last_reading_is_kept_even_when_the_deadband_suppresses_it() {
        let plan = build_plan(&Config::parse(DEADBAND).unwrap()).unwrap();
        let mut m = Mapper::new(&plan).unwrap();
        let id = id_of(&m, 0);
        assert!(m.last(&id).is_none(), "never read");
        let n = Instant::now();
        m.map(0, Reading::good(Value::F64(100.0), None), at(0), n)
            .unwrap()
            .unwrap();
        let second = m
            .map(0, Reading::good(Value::F64(101.0), Some(at(9))), at(1), n)
            .unwrap();
        assert!(second.is_none(), "inside the band");
        let last = m.last(&id).unwrap();
        assert_eq!(last.value, Some(Value::F64(101.0)));
        assert_eq!((last.value_ts, last.read_ts), (Some(at(1)), at(1)));
        assert_eq!(last.source_ts, Some(at(9)));
    }

    #[test]
    fn a_bad_reading_keeps_the_last_value_and_its_time() {
        let (mut m, _) = mapper();
        let id = id_of(&m, 1);
        m.map1(1, Reading::good(Value::I64(7), Some(at(0))), at(1))
            .unwrap();
        m.map1(1, Reading::bad(QualityReason::Timeout), at(2))
            .unwrap();
        let last = m.last(&id).unwrap();
        assert_eq!(last.value, Some(Value::I16(7)));
        assert_eq!((last.value_ts, last.source_ts), (Some(at(1)), Some(at(0))));
        assert_eq!(last.read_ts, at(2));
        assert_eq!(
            (last.quality, last.reason),
            (Quality::Bad, Some(QualityReason::Timeout))
        );
    }

    #[test]
    fn a_stale_tick_changes_quality_but_not_the_times() {
        let mut m = transformed();
        let id = id_of(&m, 0);
        let n = Instant::now();
        m.set_online(&Segment::new("c1").unwrap(), true, n);
        m.map(0, Reading::good(Value::I64(100), None), at(0), n)
            .unwrap()
            .unwrap();
        m.tick(n + std::time::Duration::from_secs(31), at(31))
            .unwrap();
        let last = m.last(&id).unwrap();
        assert_eq!(
            (last.quality, last.reason),
            (Quality::Uncertain, Some(QualityReason::Stale))
        );
        assert_eq!((last.value_ts, last.read_ts), (Some(at(0)), at(0)));
    }

    #[test]
    fn registering_a_changed_point_forgets_its_last_reading() {
        let (mut m, plan) = mapper();
        let id = id_of(&m, 1);
        m.map1(1, Reading::good(Value::I64(7), None), now())
            .unwrap();
        assert!(m.last(&id).is_some());
        m.register(&plan[0]);
        assert!(m.last(&id).is_none());
    }

    /// A config of one connection with these points.
    fn one_connection(points: &str) -> Vec<ConnectionPlan> {
        let yaml = format!(
            "\
node: {{ id: n1, enterprise: e, site: s }}
sinks: [{{ id: j, type: mqtt-json, url: 'mqtt://localhost', queue: {{ overflow: drop_oldest }} }}]
connections: [{{ id: c1, connector: sim, asset: a1, points: [{points}] }}]
"
        );
        build_plan(&Config::parse(&yaml).unwrap()).unwrap()
    }

    fn a_point_removed_by_a_reload_is_silent(setting: &str) {
        let kept = format!("{{ path: a, address: sine, type: float64, {setting}: 10 }}");
        let removed = format!("{{ path: b, address: sine, type: float64, {setting}: 10 }}");
        let before = one_connection(&format!("{kept}, {removed}"));
        let mut m = Mapper::new(&before).unwrap();
        let n = Instant::now();
        let c1 = Segment::new("c1").unwrap();
        m.set_online(&c1, true, n);
        for slot in 0..2 {
            m.map(slot, Reading::good(Value::F64(1.0), None), now(), n)
                .unwrap();
        }
        let a = id_of(&m, 0);

        m.register(&one_connection(&kept)[0]);
        m.set_online(&c1, true, n);
        m.map(0, Reading::good(Value::F64(1.0), None), now(), n)
            .unwrap();
        let later = n + std::time::Duration::from_secs(11);
        let ticked: Vec<PointId> = m
            .tick(later, now())
            .unwrap()
            .iter()
            .map(|s| s.point().clone())
            .collect();
        assert_eq!(ticked, [a], "only the point that is still configured");
    }

    #[test]
    fn a_removed_point_has_no_heartbeat() {
        a_point_removed_by_a_reload_is_silent("heartbeat_s");
    }

    #[test]
    fn a_removed_point_does_not_become_stale() {
        a_point_removed_by_a_reload_is_silent("stale_after_s");
    }

    /// Three configs that a reload can switch between. `s` becomes stale and beats; it is gone in
    /// the second one and belongs to the other connection in the third.
    fn variants() -> Vec<Vec<ConnectionPlan>> {
        let config = |c1: &str, c2: &str| {
            let yaml = format!(
                "\
node: {{ id: n1, enterprise: e, site: s }}
sinks: [{{ id: j, type: mqtt-json, url: 'mqtt://localhost', queue: {{ overflow: drop_oldest }} }}]
connections:
  - {{ id: c1, connector: sim, asset: a1, points: [{c1}] }}
  - {{ id: c2, connector: sim, asset: a1, points: [{c2}] }}
"
            );
            build_plan(&Config::parse(&yaml).unwrap()).unwrap()
        };
        let a = "{ path: a, address: sine, type: float64 }";
        let b = "{ path: b, address: sine, type: float64, deadband: { abs: 5 } }";
        let s = "{ path: s, address: sine, type: float64, heartbeat_s: 7, stale_after_s: 20 }";
        vec![
            config(&format!("{a}, {s}"), b),
            config(a, b),
            config(a, &format!("{b}, {s}")),
        ]
    }

    #[derive(Debug, Clone)]
    enum Step {
        Read(usize, u8),
        Online(bool, bool),
        Wait(u64),
        /// To a variant, the second connection first or not.
        Reload(usize, bool),
    }

    fn step() -> impl Strategy<Value = Step> {
        prop_oneof![
            6 => (0..3_usize, 0..4_u8).prop_map(|(slot, kind)| Step::Read(slot, kind)),
            2 => any::<(bool, bool)>().prop_map(|(first, up)| Step::Online(first, up)),
            3 => (0..30_u64).prop_map(Step::Wait),
            2 => (0..3_usize, any::<bool>()).prop_map(|(v, turned)| Step::Reload(v, turned)),
        ]
    }

    /// The same numbers, from what the values list shows for every configured point.
    fn walked(m: &Mapper, plan: &ConnectionPlan) -> PointsNow {
        let mut now = PointsNow::default();
        for spec in &plan.specs {
            match m.last(&spec.id).map(|last| last.quality) {
                Some(Quality::Good) => now.good += 1,
                Some(Quality::Uncertain) => now.uncertain += 1,
                Some(Quality::Bad) => now.bad += 1,
                None => now.unread += 1,
            }
        }
        now
    }

    proptest! {
        #[test]
        fn the_counted_points_are_those_of_a_full_walk(
            steps in proptest::collection::vec(step(), 0..60),
        ) {
            let variants = variants();
            let mut current = &variants[0];
            let mut m = Mapper::new(current).unwrap();
            let mut clock = Instant::now();
            for step in steps {
                match step {
                    Step::Read(slot, kind) => {
                        let reading = match kind {
                            0 => Reading::bad(QualityReason::Timeout),
                            1 => Reading::good(Value::F64(f64::NAN), None),
                            2 => Reading::good(Value::String("x".into()), None),
                            _ => Reading::good(Value::F64(1.0), None),
                        };
                        m.map(slot, reading, now(), clock).unwrap();
                    }
                    Step::Online(first, up) => {
                        m.set_online(&current[usize::from(first)].id, up, clock);
                    }
                    Step::Wait(seconds) => {
                        clock += std::time::Duration::from_secs(seconds);
                        m.tick(clock, now()).unwrap();
                    }
                    Step::Reload(variant, turned) => {
                        current = &variants[variant];
                        m.register(&current[usize::from(turned)]);
                        // The other connection still reads until it is replaced.
                        for slot in 0..3 {
                            m.map(slot, Reading::bad(QualityReason::Timeout), now(), clock)
                                .unwrap();
                        }
                        m.register(&current[usize::from(!turned)]);
                    }
                }
                for plan in current {
                    let counted = m.points_now(plan.id.as_str()).unwrap();
                    prop_assert_eq!(counted, walked(&m, plan));
                    prop_assert_eq!(counted.total(), plan.specs.len());
                }
            }
        }
    }

    #[test]
    fn a_connection_that_was_never_registered_has_no_counted_points() {
        assert_eq!(mapper().0.points_now("other"), None);
    }
}
