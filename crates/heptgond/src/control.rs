//! What the management API asks of the daemon: readiness, the running config, a read-only
//! test read and reload (ADR-0012).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use heptgon_api::{
    ApiError, BrowseEntry, BrowseResult, Check, DiagnosticReport, MAX_TEST_READ_POINTS, Readiness,
    ReloadResult, Report, StatusSource, TestReadResult, TestReading,
};
use heptgon_config::Config;
use heptgon_config::model::{ConnectionConfig, FsyncPolicy, OverflowPolicy};
use heptgon_connector_sdk::{Connector, Reading};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot};

use crate::pipeline::{build_connector, point_specs};
use crate::reload::ReloadRequest;
use crate::status::DaemonStatus;

/// Least time between two test reads of one connection.
const TEST_READ_GAP: Duration = Duration::from_secs(1);

/// The daemon side of the API.
pub(crate) struct Backend {
    pub(crate) status: Arc<DaemonStatus>,
    config: Mutex<Arc<Config>>,
    reloads: mpsc::Sender<ReloadRequest>,
    reload_busy: Arc<AtomicBool>,
    last_test_read: Mutex<HashMap<String, Instant>>,
}

/// Clears the busy flag of a reload when the request ends, however it ends.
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
    ) -> Self {
        Self {
            status,
            config: Mutex::new(config),
            reloads,
            reload_busy: Arc::new(AtomicBool::new(false)),
            last_test_read: Mutex::new(HashMap::new()),
        }
    }

    /// Replaces the running config (after a successful reload).
    pub(crate) fn set_config(&self, config: Arc<Config>) {
        if let Ok(mut c) = self.config.lock() {
            *c = config;
        }
    }

    fn running(&self) -> Option<Arc<Config>> {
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
                },
                "sparkplug": sparkplug,
                "url": format!("{}://{}:{}", if s.url.tls { "mqtts" } else { "mqtt" }, s.url.host, s.url.port),
                "mqtt_version": match s.mqtt_version {
                    heptgon_config::model::MqttVersion::V311 => "3.1.1",
                    heptgon_config::model::MqttVersion::V5 => "5",
                },
                "qos": s.qos,
                "client_id": s.client_id,
                "username": s.username,
                "password": s.password.as_ref().map(|p| format!("{p:?}")),
                "ca_file": s.ca_file.as_ref().map(|p| p.display().to_string()),
                "retain": s.retain,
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
            .and_then(|v| serde_json::from_str(&heptgon_sink_json::encode::encode_value(v)).ok()),
    }
}

async fn read_once(
    node: &heptgon_config::model::NodeConfig,
    conn: &ConnectionConfig,
    points: &[String],
) -> Result<TestReadResult, ApiError> {
    let all = point_specs(conn);
    let selected: Vec<usize> = if points.is_empty() {
        (0..all.len().min(MAX_TEST_READ_POINTS)).collect()
    } else {
        let mut out = Vec::new();
        for wanted in points {
            let Some(i) = conn
                .points
                .iter()
                .position(|p| p.path.to_string() == *wanted)
            else {
                return Err(ApiError::new(
                    400,
                    "invalid_request",
                    format!("connection '{}' has no point '{wanted}'", conn.id),
                ));
            };
            out.push(i);
        }
        out
    };
    let specs: Vec<_> = selected.iter().map(|&i| all[i].clone()).collect();
    // A fresh instance: the running connector is not touched.
    let mut connector = build_connector(node, conn, &specs)
        .map_err(|e| ApiError::new(500, "internal", e.to_string()))?;
    let timeout = conn.schedule.timeout;
    let source_error = |what: &str| ApiError::new(502, "source_error", format!("{what} failed"));
    tokio::time::timeout(timeout, connector.connect())
        .await
        .map_err(|_| source_error("connect"))?
        .map_err(|_| source_error("connect"))?;
    let read = tokio::time::timeout(timeout, connector.read(&specs)).await;
    connector.disconnect().await;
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

impl Backend {
    /// At most one test read or browse per second per key (they open a connection to the source).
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
                "at most one test read or browse per second per connection",
            ));
        }
        last.insert(key.to_owned(), now);
        Ok(())
    }
}

/// Browses the source through a fresh connector: read-only, nothing is published.
async fn browse_once(
    node: &heptgon_config::model::NodeConfig,
    conn: &ConnectionConfig,
) -> Result<BrowseResult, ApiError> {
    let mut connector = build_connector(node, conn, &point_specs(conn))
        .map_err(|e| ApiError::new(500, "internal", e.to_string()))?;
    if !connector.capabilities().browse {
        return Err(ApiError::new(
            501,
            "not_supported",
            format!("the {} connector cannot browse", conn.connector.as_str()),
        ));
    }
    let timeout = conn.schedule.timeout;
    let source_error = |what: &str| ApiError::new(502, "source_error", format!("{what} failed"));
    tokio::time::timeout(timeout, connector.connect())
        .await
        .map_err(|_| source_error("connect"))?
        .map_err(|_| source_error("connect"))?;
    // A browse walks the tree level by level: allow more than one request's time.
    let found = tokio::time::timeout(timeout * 6, connector.browse()).await;
    connector.disconnect().await;
    let nodes = found
        .map_err(|_| source_error("browse"))?
        .map_err(|_| source_error("browse"))?;
    Ok(BrowseResult {
        connection: conn.id.to_string(),
        nodes: nodes
            .into_iter()
            .map(|n| BrowseEntry {
                address: n.address,
                name: n.name,
                data_type: n.data_type.map(|t| t.to_string()),
            })
            .collect(),
    })
}

impl StatusSource for Backend {
    fn report(&self) -> Report {
        self.status.report()
    }

    fn metrics(&self) -> String {
        self.status.render_metrics()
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
        browse_once(&config.node, conn).await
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
        read_once(&config.node, conn, &points).await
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
    use super::*;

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
        let config = Arc::new(Config::parse(YAML).unwrap());
        let status = Arc::new(DaemonStatus::new("edge-01".into(), "ab".into()));
        let (tx, _rx) = mpsc::channel(1);
        Backend::new(status, config, tx)
    }

    #[test]
    fn the_config_view_shows_secret_references_never_values() {
        let b = backend();
        let text = b.config().to_string();
        assert!(text.contains("${env:BROKER_SECRET_NAME}"), "{text}");
        assert!(text.contains("\"username\":\"u\""));
        assert!(!text.to_lowercase().contains("secret_value"));
        assert!(text.contains("drop_oldest"));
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

    #[test]
    fn readiness_follows_sinks_and_queue_health() {
        let b = backend();
        let (tx, rx) = tokio::sync::watch::channel(heptgon_sink_json::sink::SinkStatus::default());
        b.status.register_sink("j", rx);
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
