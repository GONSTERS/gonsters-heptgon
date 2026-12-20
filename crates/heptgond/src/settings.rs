//! Turns validated config into what the sink and the MQTT client need.

use std::time::Duration;

use heptgon_config::Config;
use heptgon_config::model::{MqttVersion, SinkConfig};
use heptgon_config::secret::SecretError;
use heptgon_core::epoch::Epoch;
use heptgon_core::time::UtcTime;
use heptgon_sink_json::client::{LinkSettings, Password, TlsSettings, Version};
use heptgon_sink_json::encode::{NodeInfo, Options, PointMeta, will_message};
use heptgon_sink_json::sink::{ConnectionInfo, DeliverySettings, Setup};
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
            ..DeliverySettings::default()
        },
        publish_latency,
    }
}

pub(crate) fn link_settings(
    config: &Config,
    sink: &SinkConfig,
    node: &NodeInfo,
) -> Result<LinkSettings, StartError> {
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
            Some(path) => Some(std::fs::read(path).map_err(|e| StartError::CaFile {
                sink: sink.id.to_string(),
                path: path.display().to_string(),
                reason: e.kind().to_string(),
            })?),
        };
        Some(TlsSettings { ca_pem })
    } else {
        None
    };
    let will = will_message(&config.namespace(), node, &options(sink))
        .map_err(|e| StartError::Other(e.to_string()))?;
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
        payload_kind: heptgon_sink_json::client::PayloadKind::Json,
        queue: 256,
    })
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
