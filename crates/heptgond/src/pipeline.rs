//! Mapping from raw connector readings to canonical samples (FR-D01..FR-D03).
//!
//! Looks up the point's declared type, converts the value exactly or marks the sample bad,
//! downgrades non-finite floats, and assigns the daemon epoch and per-point sequence number.
//! Transforms (scale, bit, deadband, heartbeat, stale) are in [`crate::transform`].

use std::collections::HashMap;
use std::time::Instant;

use heptgon_config::Config;
use heptgon_config::model::{ConnectorKind, TransformSettings};
use heptgon_connector_ads::{AdsConnector, AdsOptions};
use heptgon_connector_bacnet::{BacnetConnector, BacnetOptions};
use heptgon_connector_dnp3::{Dnp3Connector, Dnp3Options};
use heptgon_connector_eip::{EipConnector, EipOptions};
use heptgon_connector_fins::{FinsConnector, FinsOptions, Transport as FinsTransport};
use heptgon_connector_iec104::{Iec104Connector, Iec104Options};
use heptgon_connector_mbus::{MbusConnector, MbusOptions};
use heptgon_connector_modbus::{Endian, ModbusConnector, ModbusOptions, Parity, Transport};
use heptgon_connector_mqtt::{
    MqttIngestConnector, MqttIngestOptions, Password as MqttPassword, TlsSettings as MqttTls,
    Version::{V5 as MqttVersion5, V311 as MqttVersion311},
};
use heptgon_connector_mtconnect::{MtconnectConnector, MtconnectOptions};
use heptgon_connector_opcua::{
    Auth as UaAuth, Mode as UaMode, OpcUaConnector, OpcUaOptions, Policy as UaPolicy,
    Secret as UaSecret,
};
use heptgon_connector_s7::{S7Connector, S7Options};
use heptgon_connector_sdk::{ConnectorError, PointSpec, Reading};
use heptgon_connector_sim::{SimConnector, SimOptions, Window};
use heptgon_connector_slmp::{SlmpConnector, SlmpOptions, XyRadix};
use heptgon_connector_snmp::{
    AuthProtocol as SnmpAuth, Security as SnmpWire, SnmpConnector, SnmpOptions,
};
use heptgon_core::epoch::{EpochError, Sequencer, SequencerError};
use heptgon_core::hierarchy::PointId;
use heptgon_core::names::Segment;
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::sample::{Sample, SampleError, SampleParts, SourceRef};
use heptgon_core::time::UtcTime;
use heptgon_core::value::DataType;
use thiserror::Error;

use crate::connectors::AnyConnector;
use crate::transform::PointTransform;

/// A connection ready to be supervised.
#[derive(Debug)]
pub(crate) struct ConnectionPlan {
    pub(crate) id: Segment,
    pub(crate) specs: Vec<PointSpec>,
    /// Transforms of each point, in the order of `specs`.
    pub(crate) transforms: Vec<TransformSettings>,
    pub(crate) connector: AnyConnector,
    /// Scheduling of this connection (FR-C03).
    pub(crate) schedule: heptgon_config::model::ScheduleSettings,
    /// The connection's default polling interval, the default start jitter window.
    pub(crate) interval: std::time::Duration,
}

/// The point specs of a connection, in config order.
pub(crate) fn point_specs(conn: &heptgon_config::model::ConnectionConfig) -> Vec<PointSpec> {
    conn.points
        .iter()
        .map(|p| PointSpec {
            id: conn.point_id(p),
            address: p.address.clone(),
            data_type: p.data_type.clone(),
            interval: p.interval,
        })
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
        ConnectorKind::OpcUa => build_opcua(conn, specs).map(AnyConnector::OpcUa),
        ConnectorKind::Fins => build_fins(conn, specs).map(AnyConnector::Fins),
        ConnectorKind::Eip => build_eip(conn, specs).map(AnyConnector::Eip),
        ConnectorKind::Ads => build_ads(conn, specs).map(AnyConnector::Ads),
        ConnectorKind::Iec104 => build_iec104(conn, specs).map(AnyConnector::Iec104),
        ConnectorKind::Bacnet => build_bacnet(conn, specs).map(AnyConnector::Bacnet),
        ConnectorKind::Snmp => build_snmp(conn, specs).map(AnyConnector::Snmp),
        ConnectorKind::Dnp3 => build_dnp3(conn, specs).map(AnyConnector::Dnp3),
        ConnectorKind::Mtconnect => build_mtconnect(conn, specs).map(AnyConnector::Mtconnect),
        ConnectorKind::Mbus => build_mbus(conn, specs).map(AnyConnector::Mbus),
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

fn build_mbus(
    conn: &heptgon_config::model::ConnectionConfig,
    specs: &[PointSpec],
) -> Result<MbusConnector, ConnectorError> {
    let s = conn.mbus.as_ref().ok_or_else(|| {
        ConnectorError::Config(format!("connection '{}': missing mbus settings", conn.id))
    })?;
    let options = MbusOptions {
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
        std::fs::read(path).map_err(|e| {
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
                .collect();
            names.sort();
            for n in names {
                trusted_certificates.push(read("trust_store", &n)?);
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
            Some(path) => Some(std::fs::read(path).map_err(|e| {
                fail(
                    "ca_file",
                    format!("cannot read '{}': {}", path.display(), e.kind()),
                )
            })?),
        };
        Some(MqttTls { ca_pem })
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

/// Builds every connector. A wrong point address is reported here, before anything starts.
pub(crate) fn build_plan(config: &Config) -> Result<Vec<ConnectionPlan>, ConnectorError> {
    let mut plans = Vec::new();
    for conn in &config.connections {
        let specs = point_specs(conn);
        let connector = build_connector(&config.node, conn, &specs)?;
        plans.push(ConnectionPlan {
            id: conn.id.clone(),
            specs,
            transforms: conn.points.iter().map(|p| p.transform).collect(),
            connector,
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

#[derive(Debug)]
struct PointInfo {
    id: PointId,
    address: String,
    connection: Segment,
    data_type: DataType,
    transform: PointTransform,
}

/// Turns readings into samples. One per daemon: the epoch is per daemon (ADR-0007).
#[derive(Debug)]
pub(crate) struct Mapper {
    points: Vec<PointInfo>,
    slots: HashMap<PointId, usize>,
    sequencer: Sequencer,
    /// Connections whose source is up, for heartbeat and stale handling.
    online: HashMap<Segment, bool>,
}

impl Mapper {
    pub(crate) fn new(plan: &[ConnectionPlan]) -> Result<Self, MapError> {
        let mut mapper = Self {
            points: Vec::new(),
            slots: HashMap::new(),
            sequencer: Sequencer::new(0)?,
            online: HashMap::new(),
        };
        for c in plan {
            mapper.register(c);
        }
        Ok(mapper)
    }

    /// Gives every point of `plan` a slot and returns the slots in point order. A point that
    /// already has one keeps it, and with it its `seq` counter (ADR-0011); its transform state
    /// and settings are replaced.
    pub(crate) fn register(&mut self, plan: &ConnectionPlan) -> Vec<usize> {
        plan.specs
            .iter()
            .zip(&plan.transforms)
            .map(|(s, t)| {
                let info = PointInfo {
                    id: s.id.clone(),
                    address: s.address.clone(),
                    connection: plan.id.clone(),
                    data_type: s.data_type.clone(),
                    transform: PointTransform::new(*t),
                };
                if let Some(&slot) = self.slots.get(&s.id) {
                    self.points[slot] = info;
                    slot
                } else {
                    let slot = self.sequencer.add_point();
                    self.points.push(info);
                    self.slots.insert(s.id.clone(), slot);
                    slot
                }
            })
            .collect()
    }

    pub(crate) fn sequencer(&self) -> &Sequencer {
        &self.sequencer
    }

    /// Records that a connection's source is up or down. Coming up restarts the stale clock.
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

    /// Heartbeat and stale samples that are due at `now`.
    pub(crate) fn tick(&mut self, now: Instant, edge_ts: UtcTime) -> Result<Vec<Sample>, MapError> {
        let mut due = Vec::new();
        for (index, p) in self.points.iter_mut().enumerate() {
            if !p.transform.needs_ticks() {
                continue;
            }
            let online = self.online.get(&p.connection).copied().unwrap_or(false);
            if let Some(s) = p.transform.tick(now, online) {
                due.push((index, s));
            }
        }
        due.into_iter()
            .map(|(index, s)| self.build(index, s.value, s.quality, s.reason, None, edge_ts))
            .collect()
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
    use heptgon_core::value::Value;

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
}
