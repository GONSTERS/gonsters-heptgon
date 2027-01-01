//! Turns validated config into what the sink and the MQTT client need.

use std::path::Path;
use std::time::Duration;

use heptgon_config::Config;
use heptgon_config::model::{MqttVersion, SaslMechanism, SinkConfig, SinkKind};
use heptgon_config::secret::SecretError;
use heptgon_core::epoch::Epoch;
use heptgon_core::time::UtcTime;
use std::collections::HashMap;

use heptgon_sink_json::client::{
    ClientIdentity, LinkSettings, Password, PayloadKind, TlsSettings, Version,
};
use heptgon_sink_json::encode::{NodeInfo, Options, PointMeta, will_message};
use heptgon_sink_json::message::Message;
use heptgon_sink_json::sink::{ConnectionInfo, DeliverySettings, Setup};
use heptgon_sink_sparkplug::mapping::MetricDef;
use heptgon_sink_sparkplug::session::{BD_SEQ_MODULUS, DeviceDef as SparkplugDevice};
use heptgon_sink_sparkplug::sink::{
    DeliverySettings as SparkplugDelivery, Setup as SparkplugSetup,
};
use heptgon_sink_sparkplug::topic::{Topics, device_id};
use thiserror::Error;

/// Something is wrong that only shows when starting (secrets, files). Exit code 2.
#[derive(Debug, Error)]
pub(crate) enum StartError {
    #[error("sink '{sink}': password: {source}")]
    Secret { sink: String, source: SecretError },
    #[error("sink '{sink}': cannot read ca_file '{path}': {reason}")]
    CaFile {
        sink: String,
        path: String,
        reason: String,
    },
    #[error("{0}")]
    Other(String),
}

pub(crate) fn options(sink: &SinkConfig) -> Options {
    Options {
        qos: sink.qos,
        retain_data: sink.retain,
        include_source: sink.include_source_mapping,
    }
}

pub(crate) fn node_info(
    config: &Config,
    sink: &SinkConfig,
    epoch: Epoch,
    started: UtcTime,
) -> NodeInfo {
    NodeInfo {
        node: config.node.id.clone(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        epoch,
        started,
        heartbeat_s: sink.heartbeat_s,
        standby_of: config.node.standby.as_ref().map(|s| s.of.clone()),
        shared: Some(crate::shared::shared_config(config)),
    }
}

/// The `meta` data of one connection's points.
pub(crate) fn connection_metas(c: &heptgon_config::model::ConnectionConfig) -> Vec<PointMeta> {
    c.points
        .iter()
        .map(|p| PointMeta {
            id: c.point_id(p),
            data_type: p.data_type.clone(),
            unit: p.unit.clone(),
            description: p.description.clone(),
            range: p.range.map(|r| (r.min, r.max)),
            connector: "sim".to_owned(),
            address: p.address.clone(),
        })
        .collect()
}

/// The topic data for `meta` messages, one entry per configured point.
pub(crate) fn point_metas(config: &Config) -> Vec<PointMeta> {
    config
        .connections
        .iter()
        .flat_map(connection_metas)
        .collect()
}

pub(crate) fn sink_setup(
    config: &Config,
    sink: &SinkConfig,
    node: NodeInfo,
    publish_latency: Option<std::sync::Arc<heptgon_obs::Histogram>>,
) -> Setup {
    Setup {
        ns: config.namespace(),
        node,
        options: options(sink),
        points: point_metas(config),
        connections: config
            .connections
            .iter()
            .map(|c| ConnectionInfo {
                id: c.id.clone(),
                asset: c.asset.clone(),
            })
            .collect(),
        shutdown_grace: Duration::from_secs(3),
        delivery: DeliverySettings {
            window: usize::try_from(sink.queue.inflight).unwrap_or(32),
            replay_max_msgs_per_s: sink.queue.replay_max_msgs_per_s,
            republish_state: sink.retained_refresh,
            ..DeliverySettings::default()
        },
        publish_latency,
    }
}

/// The broker password and TLS settings of `sink`.
fn credentials(sink: &SinkConfig) -> Result<(Option<Password>, Option<TlsSettings>), StartError> {
    let password = match &sink.password {
        None => None,
        Some(reference) => Some(Password::new(
            reference
                .resolve()
                .map_err(|source| StartError::Secret {
                    sink: sink.id.to_string(),
                    source,
                })?
                .expose()
                .to_owned(),
        )),
    };
    let tls = if sink.url.tls {
        let ca_pem = match &sink.ca_file {
            None => None,
            Some(path) => {
                Some(
                    heptgon_config::read_small_file(path).map_err(|e| StartError::CaFile {
                        sink: sink.id.to_string(),
                        path: path.display().to_string(),
                        reason: e.kind().to_string(),
                    })?,
                )
            }
        };
        let identity = client_identity(
            sink.client_cert_file.as_deref(),
            sink.client_key_file.as_deref(),
        )
        .map_err(|(path, reason)| StartError::CaFile {
            sink: sink.id.to_string(),
            path,
            reason,
        })?;
        Some(TlsSettings { ca_pem, identity })
    } else {
        None
    };
    Ok((password, tls))
}

/// Reads the client certificate and key of `mqtts`, or the path and reason of what cannot be read.
pub(crate) fn client_identity(
    cert: Option<&std::path::Path>,
    key: Option<&std::path::Path>,
) -> Result<Option<ClientIdentity>, (String, String)> {
    let read = |path: &std::path::Path| {
        heptgon_config::read_small_file(path)
            .map_err(|e| (path.display().to_string(), e.kind().to_string()))
    };
    let (Some(cert), Some(key)) = (cert, key) else {
        return Ok(None);
    };
    Ok(Some(ClientIdentity {
        cert_pem: read(cert)?,
        key_pem: read(key)?,
    }))
}

fn link(
    config: &Config,
    sink: &SinkConfig,
    will: Message,
    payload_kind: PayloadKind,
) -> Result<LinkSettings, StartError> {
    let (password, tls) = credentials(sink)?;
    Ok(LinkSettings {
        host: sink.url.host.clone(),
        port: sink.url.port,
        client_id: sink
            .client_id
            .clone()
            .unwrap_or_else(|| format!("heptgon-{}-{}", config.node.id, sink.id)),
        version: match sink.mqtt_version {
            MqttVersion::V311 => Version::V311,
            MqttVersion::V5 => Version::V5,
        },
        username: sink.username.clone(),
        password,
        tls,
        keep_alive: Duration::from_secs(30),
        will,
        payload_kind,
        queue: 256,
    })
}

pub(crate) fn link_settings(
    config: &Config,
    sink: &SinkConfig,
    node: &NodeInfo,
) -> Result<LinkSettings, StartError> {
    let will = will_message(&config.namespace(), node, &options(sink))
        .map_err(|e| StartError::Other(e.to_string()))?;
    link(config, sink, will, PayloadKind::Json)
}

/// What the transport of an `http-push` sink is given.
pub(crate) fn http_options(sink: &SinkConfig) -> Result<heptgon_sink_http::Options, StartError> {
    let http = sink
        .http
        .as_ref()
        .ok_or_else(|| StartError::Other(format!("sink '{}' has no HTTP settings", sink.id)))?;
    let (password, tls) = credentials(sink)?;
    let (format, path) = if sink.kind == SinkKind::InfluxDb {
        // The lines carry milliseconds.
        let join = if http.path.contains('?') { '&' } else { '?' };
        let path = format!("{}{join}precision=ms", http.path);
        (heptgon_sink_http::Format::InfluxLines, path)
    } else {
        (heptgon_sink_http::Format::Messages, http.path.clone())
    };
    Ok(heptgon_sink_http::Options {
        format,
        host: sink.url.host.clone(),
        port: sink.url.port,
        path,
        tls,
        username: sink.username.clone(),
        password,
        batch_max: usize::from(http.batch_max),
        timeout: Duration::from_secs(30),
    })
}

/// What the transport of a `postgresql` sink is given.
pub(crate) fn postgres_options(
    sink: &SinkConfig,
) -> Result<heptgon_sink_postgres::Options, StartError> {
    let database = sink
        .database
        .as_ref()
        .ok_or_else(|| StartError::Other(format!("sink '{}' has no database settings", sink.id)))?;
    let (password, tls) = credentials(sink)?;
    Ok(heptgon_sink_postgres::Options {
        host: sink.url.host.clone(),
        port: sink.url.port,
        database: database.name.clone(),
        table: database.table.clone(),
        username: sink.username.clone().unwrap_or_default(),
        password,
        tls,
        batch_max: usize::from(database.batch_max),
        timeout: Duration::from_secs(30),
    })
}

/// What the transport of a `mssql` sink is given.
pub(crate) fn mssql_options(sink: &SinkConfig) -> Result<heptgon_sink_mssql::Options, StartError> {
    let database = sink
        .database
        .as_ref()
        .ok_or_else(|| StartError::Other(format!("sink '{}' has no database settings", sink.id)))?;
    let (password, tls) = credentials(sink)?;
    Ok(heptgon_sink_mssql::Options {
        host: sink.url.host.clone(),
        port: sink.url.port,
        database: database.name.clone(),
        table: database.table.clone(),
        username: sink.username.clone().unwrap_or_default(),
        password,
        tls,
        batch_max: usize::from(database.batch_max),
        timeout: Duration::from_secs(30),
    })
}

/// What the transport of a `file` sink is given. Its spool is in the state folder.
pub(crate) fn file_options(
    sink: &SinkConfig,
    state_dir: &std::path::Path,
) -> Result<heptgon_sink_file::Options, StartError> {
    use heptgon_config::model::FileSinkTarget;
    let file = sink
        .file
        .as_ref()
        .ok_or_else(|| StartError::Other(format!("sink '{}' has no file settings", sink.id)))?;
    let destination = match &file.target {
        FileSinkTarget::Folder(path) => heptgon_sink_file::Destination::Folder(path.clone()),
        FileSinkTarget::S3 {
            region,
            bucket,
            prefix,
        } => {
            let (password, tls) = credentials(sink)?;
            heptgon_sink_file::Destination::S3(heptgon_sink_file::S3 {
                host: sink.url.host.clone(),
                port: sink.url.port,
                tls,
                region: region.clone(),
                bucket: bucket.clone(),
                prefix: prefix.clone(),
                key_id: sink.username.clone().unwrap_or_default(),
                secret: password.ok_or_else(|| {
                    StartError::Other(format!("sink '{}' has no secret key", sink.id))
                })?,
            })
        }
    };
    Ok(heptgon_sink_file::Options {
        spool: state_dir.join("spool").join(sink.id.as_str()),
        name: sink.id.to_string(),
        destination,
        format: if file.parquet {
            heptgon_sink_file::Format::Parquet
        } else {
            heptgon_sink_file::Format::Csv
        },
        rotate: file.rotate,
    })
}

/// What the transport of an `amqp` sink is given.
pub(crate) fn amqp_options(sink: &SinkConfig) -> Result<heptgon_sink_amqp::Options, StartError> {
    let amqp = sink
        .amqp
        .as_ref()
        .ok_or_else(|| StartError::Other(format!("sink '{}' has no AMQP settings", sink.id)))?;
    let (password, tls) = credentials(sink)?;
    Ok(heptgon_sink_amqp::Options {
        host: sink.url.host.clone(),
        port: sink.url.port,
        vhost: amqp.vhost.clone(),
        exchange: amqp.exchange.clone(),
        username: sink.username.clone(),
        password,
        tls,
        batch_max: usize::from(amqp.batch_max),
        timeout: Duration::from_secs(30),
    })
}

/// What the OPC UA server is given. Its PKI folder is under the state folder.
pub(crate) fn opcua_server_options(
    sink: &SinkConfig,
    state_dir: &Path,
) -> Result<heptgon_sink_opcua::Options, StartError> {
    let server = sink.opcua_server.as_ref().ok_or_else(|| {
        StartError::Other(format!("sink '{}' has no OPC UA server settings", sink.id))
    })?;
    let (password, _) = credentials(sink)?;
    let (Some(username), Some(password)) = (sink.username.clone(), password) else {
        return Err(StartError::Other(format!(
            "sink '{}' has no user name and password",
            sink.id
        )));
    };
    Ok(heptgon_sink_opcua::Options {
        host: sink.url.host.clone(),
        port: sink.url.port,
        username,
        password,
        certificate: server.certificate.clone(),
        private_key: server.private_key.clone(),
        pki_dir: state_dir.join("opcua-pki").join(sink.id.as_str()),
        application_uri: server.application_uri.clone(),
        batch_max: usize::from(server.batch_max),
    })
}

/// What the transport of a `kafka` sink is given.
pub(crate) fn kafka_options(sink: &SinkConfig) -> Result<heptgon_sink_kafka::Options, StartError> {
    let kafka = sink
        .kafka
        .as_ref()
        .ok_or_else(|| StartError::Other(format!("sink '{}' has no Kafka settings", sink.id)))?;
    let (password, tls) = credentials(sink)?;
    let login = sink
        .username
        .clone()
        .zip(password)
        .map(|(username, password)| heptgon_sink_kafka::Login {
            mechanism: match kafka.sasl {
                SaslMechanism::Plain => heptgon_sink_kafka::Mechanism::Plain,
                SaslMechanism::ScramSha256 => heptgon_sink_kafka::Mechanism::ScramSha256,
                SaslMechanism::ScramSha512 => heptgon_sink_kafka::Mechanism::ScramSha512,
            },
            username,
            password,
        });
    let host = &sink.url.host;
    let broker = if host.contains(':') {
        format!("[{host}]:{}", sink.url.port)
    } else {
        format!("{host}:{}", sink.url.port)
    };
    Ok(heptgon_sink_kafka::Options {
        brokers: vec![broker],
        topic: kafka.topic.clone(),
        tls,
        login,
        batch_max: usize::from(kafka.batch_max),
        timeout: Duration::from_secs(30),
    })
}

/// The Sparkplug devices of `config`: one per asset, its metrics in file order.
pub(crate) fn sparkplug_devices(config: &Config) -> Vec<SparkplugDevice> {
    let mut devices: Vec<SparkplugDevice> = Vec::new();
    for c in &config.connections {
        let Ok(id) = device_id(&c.asset.to_string()) else {
            continue;
        };
        let metrics = c.points.iter().map(|p| MetricDef {
            name: p.path.to_string(),
            data_type: p.data_type.clone(),
            unit: p.unit.clone(),
            description: p.description.clone(),
            range: p.range.map(|r| (r.min, r.max)),
        });
        match devices.iter_mut().find(|d| d.id == id) {
            Some(d) => d.metrics.extend(metrics),
            None => devices.push(SparkplugDevice {
                id,
                metrics: metrics.collect(),
            }),
        }
    }
    devices
}

/// The device of every connection, by connection id.
pub(crate) fn connection_devices(config: &Config) -> HashMap<String, String> {
    config
        .connections
        .iter()
        .filter_map(|c| {
            device_id(&c.asset.to_string())
                .ok()
                .map(|d| (c.id.to_string(), d))
        })
        .collect()
}

pub(crate) fn sparkplug_setup(
    config: &Config,
    sink: &SinkConfig,
    epoch: Epoch,
    publish_latency: Option<std::sync::Arc<heptgon_obs::Histogram>>,
) -> Result<SparkplugSetup, StartError> {
    let sp = sink.sparkplug.as_ref().ok_or_else(|| {
        StartError::Other(format!("sink '{}' has no Sparkplug settings", sink.id))
    })?;
    let topics = Topics::new(&sp.group_id, &sp.edge_node_id)
        .map_err(|e| StartError::Other(format!("sink '{}': {e}", sink.id)))?;
    // A new random start on every run of the daemon (ADR-0014); it wraps at 256 like the spec says.
    let bd_seq_start = Epoch::generate()
        .map_err(|e| StartError::Other(format!("bdSeq: {e}")))?
        .as_u64()
        % BD_SEQ_MODULUS;
    Ok(SparkplugSetup {
        topics,
        devices: sparkplug_devices(config),
        qos: sink.qos,
        own_epoch: epoch.as_u64(),
        bd_seq_start,
        primary_host_id: sp.primary_host_id.clone(),
        rebirth_min_interval: sp.rebirth_min_interval,
        shutdown_grace: Duration::from_secs(3),
        delivery: SparkplugDelivery {
            window: usize::try_from(sink.queue.inflight).unwrap_or(32),
            replay_max_msgs_per_s: sink.queue.replay_max_msgs_per_s,
            ..SparkplugDelivery::default()
        },
        publish_latency,
    })
}

pub(crate) fn sparkplug_link_settings(
    config: &Config,
    sink: &SinkConfig,
    setup: &SparkplugSetup,
) -> Result<LinkSettings, StartError> {
    link(config, sink, setup.will(), PayloadKind::Binary)
}

/// Where queues live: `$STATE_DIRECTORY` (systemd), else `./heptgon-state`.
pub(crate) fn state_dir() -> std::path::PathBuf {
    std::env::var_os("STATE_DIRECTORY")
        .map(|v| {
            // systemd may pass several, separated by ':'. The first is ours.
            let s = v.to_string_lossy().into_owned();
            std::path::PathBuf::from(s.split(':').next().unwrap_or("").to_owned())
        })
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::PathBuf::from("heptgon-state"))
}

/// The queue directory of `sink`.
pub(crate) fn queue_dir(state_dir: &std::path::Path, sink: &SinkConfig) -> std::path::PathBuf {
    sink.queue
        .dir
        .clone()
        .unwrap_or_else(|| state_dir.join("queues").join(sink.id.as_str()))
}

/// A queue that cannot be opened, worded the same at start, reload and config check.
pub(crate) fn queue_error(sink: &SinkConfig, e: heptgon_buffer::QueueError) -> StartError {
    StartError::Other(format!("sink '{}': queue: {e}", sink.id))
}

/// The queue limits of `sink` (FR-R01).
pub(crate) fn queue_config(sink: &SinkConfig) -> heptgon_buffer::QueueConfig {
    use heptgon_config::model::OverflowPolicy;
    heptgon_buffer::QueueConfig {
        max_bytes: sink.queue.max_bytes,
        max_age: sink.queue.max_age,
        overflow: match sink.queue.overflow {
            OverflowPolicy::DropOldest => heptgon_buffer::Overflow::DropOldest,
            OverflowPolicy::DropNewest => heptgon_buffer::Overflow::DropNewest,
        },
    }
}

/// The durability policy of `sink` (FR-R05).
pub(crate) fn queue_fsync(sink: &SinkConfig) -> heptgon_buffer::Fsync {
    use heptgon_config::model::FsyncPolicy;
    match sink.queue.fsync {
        FsyncPolicy::Always => heptgon_buffer::Fsync::Always,
        FsyncPolicy::Interval(d) => heptgon_buffer::Fsync::Interval(d),
        FsyncPolicy::Never => heptgon_buffer::Fsync::Never,
    }
}

/// Supervisor settings of one connection: the daemon-wide timing plus its scheduler config.
pub(crate) fn connection_settings(
    base: &heptgon_connector_sdk::Settings,
    schedule: &heptgon_config::model::ScheduleSettings,
    interval: Duration,
) -> heptgon_connector_sdk::Settings {
    heptgon_connector_sdk::Settings {
        read_timeout: schedule.timeout,
        max_inflight: usize::try_from(schedule.max_inflight).unwrap_or(1),
        max_reads_per_s: schedule.max_reads_per_s,
        max_batch: usize::try_from(schedule.max_batch).unwrap_or(1),
        // Without a setting, first reads are spread over the polling interval.
        start_jitter: Some(schedule.start_jitter.unwrap_or(interval)),
        ..base.clone()
    }
}
