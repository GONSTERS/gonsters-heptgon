//! Live status shared between the runtime and the management API.

use std::collections::BTreeMap;
use std::sync::Mutex;

use heptgon_api::{
    ConnectionReport, QueueReport, Report, SampleCounts, SinkReport, SparkplugReport,
};
use std::sync::Arc;

use heptgon_connector_sdk::{ConnectionState, ReadMetrics, StateChange};
use heptgon_core::time::UtcTime;
use heptgon_obs::{Counter, Histogram, Page};
use heptgon_sink_json::sink::{QueueStatus, SinkStatus};
use heptgon_sink_sparkplug::sink::SinkStatus as SparkplugStatus;
use tokio::sync::watch;

/// Where a sink's status comes from. The two kinds have their own status types; what they share
/// is what the API and the common metrics show.
#[derive(Debug)]
enum SinkRx {
    Json(watch::Receiver<SinkStatus>),
    Sparkplug(watch::Receiver<SparkplugStatus>),
}

impl SinkRx {
    /// The shared part of the status.
    fn common(&self) -> SinkStatus {
        match self {
            Self::Json(rx) => rx.borrow().clone(),
            Self::Sparkplug(rx) => {
                let s = rx.borrow();
                SinkStatus {
                    connected: s.connected,
                    connects: s.connects,
                    published: s.published,
                    acked: s.acked,
                    rejected: s.rejected,
                    bad_records: s.bad_records,
                    queue: QueueStatus {
                        depth: s.queue.depth,
                        bytes: s.queue.bytes,
                        oldest_age_ms: s.queue.oldest_age_ms,
                        dropped: s.queue.dropped,
                        corrupt_records: s.queue.corrupt_records,
                        replaying: s.queue.replaying,
                        degraded: s.queue.degraded,
                    },
                    last_error: s.last_error.clone(),
                }
            }
        }
    }

    fn sparkplug(&self) -> Option<SparkplugStatus> {
        match self {
            Self::Sparkplug(rx) => Some(rx.borrow().clone()),
            Self::Json(_) => None,
        }
    }
}

/// The last known state of one connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConnectionStatus {
    pub(crate) state: ConnectionState,
    pub(crate) since: UtcTime,
    pub(crate) error_code: Option<&'static str>,
    pub(crate) points: usize,
}

/// Counters of one connection that the scheduler does not see: samples by quality.
#[derive(Debug, Default)]
pub(crate) struct ConnectionMetrics {
    pub(crate) read: Arc<ReadMetrics>,
    pub(crate) good: Counter,
    pub(crate) bad: Counter,
    pub(crate) uncertain: Counter,
}

/// What `heptgonctl status` shows.
#[derive(Debug)]
pub(crate) struct DaemonStatus {
    pub(crate) node: String,
    pub(crate) version: &'static str,
    pub(crate) epoch: String,
    pub(crate) started: UtcTime,
    connections: Mutex<BTreeMap<String, ConnectionStatus>>,
    sinks: Mutex<Vec<(String, SinkRx)>>,
    conn_metrics: Mutex<BTreeMap<String, Arc<ConnectionMetrics>>>,
    sink_latency: Mutex<BTreeMap<String, Arc<Histogram>>>,
    /// Configuration reloads that were applied.
    pub(crate) reload_ok: Counter,
    /// Configuration reloads that were refused or failed.
    pub(crate) reload_failed: Counter,
}

impl DaemonStatus {
    pub(crate) fn new(node: String, epoch: String) -> Self {
        Self {
            node,
            version: env!("CARGO_PKG_VERSION"),
            epoch,
            started: UtcTime::now(),
            connections: Mutex::new(BTreeMap::new()),
            sinks: Mutex::new(Vec::new()),
            conn_metrics: Mutex::new(BTreeMap::new()),
            sink_latency: Mutex::new(BTreeMap::new()),
            reload_ok: Counter::default(),
            reload_failed: Counter::default(),
        }
    }

    /// Registers a connection and returns the counters its tasks update.
    pub(crate) fn register_connection(&self, id: &str, points: usize) -> Arc<ConnectionMetrics> {
        // A restarted connection (reload) keeps its counters.
        let metrics = match self.conn_metrics.lock() {
            Ok(mut m) => Arc::clone(m.entry(id.to_owned()).or_default()),
            Err(_) => Arc::new(ConnectionMetrics::default()),
        };
        if let Ok(mut map) = self.connections.lock() {
            map.insert(
                id.to_owned(),
                ConnectionStatus {
                    state: ConnectionState::Disconnected,
                    since: UtcTime::now(),
                    error_code: None,
                    points,
                },
            );
        }
        metrics
    }

    /// The publish latency histogram of a sink (created on first use).
    pub(crate) fn sink_latency(&self, id: &str) -> Arc<Histogram> {
        match self.sink_latency.lock() {
            Ok(mut m) => Arc::clone(m.entry(id.to_owned()).or_default()),
            Err(_) => Arc::new(Histogram::default()),
        }
    }

    /// Forgets a removed connection.
    pub(crate) fn unregister_connection(&self, id: &str) {
        if let Ok(mut m) = self.connections.lock() {
            m.remove(id);
        }
        if let Ok(mut m) = self.conn_metrics.lock() {
            m.remove(id);
        }
    }

    /// Forgets a removed sink.
    pub(crate) fn unregister_sink(&self, id: &str) {
        if let Ok(mut s) = self.sinks.lock() {
            s.retain(|(i, _)| i != id);
        }
        if let Ok(mut m) = self.sink_latency.lock() {
            m.remove(id);
        }
    }

    pub(crate) fn register_sink(&self, id: &str, status: watch::Receiver<SinkStatus>) {
        self.register(id, SinkRx::Json(status));
    }

    pub(crate) fn register_sparkplug_sink(
        &self,
        id: &str,
        status: watch::Receiver<SparkplugStatus>,
    ) {
        self.register(id, SinkRx::Sparkplug(status));
    }

    fn register(&self, id: &str, rx: SinkRx) {
        if let Ok(mut sinks) = self.sinks.lock() {
            sinks.retain(|(i, _)| i != id);
            sinks.push((id.to_owned(), rx));
        }
    }

    pub(crate) fn connection_changed(&self, change: &StateChange) {
        if let Ok(mut map) = self.connections.lock()
            && let Some(entry) = map.get_mut(change.connection.as_str())
        {
            entry.state = change.state;
            entry.since = change.since;
            entry.error_code = change.error_code;
        }
    }

    pub(crate) fn connections(&self) -> Vec<(String, ConnectionStatus)> {
        self.connections
            .lock()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default()
    }

    pub(crate) fn sinks(&self) -> Vec<(String, SinkStatus)> {
        self.sinks
            .lock()
            .map(|s| s.iter().map(|(id, rx)| (id.clone(), rx.common())).collect())
            .unwrap_or_default()
    }

    /// The Sparkplug part of the status of every Sparkplug sink.
    pub(crate) fn sparkplug_sinks(&self) -> Vec<(String, SparkplugStatus)> {
        self.sinks
            .lock()
            .map(|s| {
                s.iter()
                    .filter_map(|(id, rx)| rx.sparkplug().map(|sp| (id.clone(), sp)))
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl DaemonStatus {
    /// The Prometheus page (FR-M06). Label values are ids from the configuration and fixed
    /// enums: no per-point series.
    /// Metrics only Sparkplug B sinks have. Nothing is written if there is none.
    fn render_sparkplug_metrics(&self, page: &mut Page) {
        let sp = self.sparkplug_sinks();
        if sp.is_empty() {
            return;
        }
        let per = |f: &dyn Fn(&SparkplugStatus) -> u64| -> Vec<(Vec<(&str, &str)>, u64)> {
            sp.iter()
                .map(|(id, s)| (vec![("sink", id.as_str())], f(s)))
                .collect()
        };
        page.counter(
            "heptgon_sparkplug_births_total",
            "NBIRTH messages sent (first birth and rebirths).",
            &per(&|s| s.births),
        );
        let mut rebirths = Vec::new();
        for (id, s) in &sp {
            for (result, n) in [
                ("accepted", s.rebirths_accepted),
                ("rate_limited", s.rebirths_rate_limited),
                ("not_ready", s.rebirths_not_ready),
            ] {
                rebirths.push((vec![("sink", id.as_str()), ("result", result)], n));
            }
        }
        page.counter(
            "heptgon_sparkplug_rebirth_requests_total",
            "Rebirth commands from hosts, by what was done with them.",
            &rebirths,
        );
        page.counter(
            "heptgon_sparkplug_ignored_commands_total",
            "Commands ignored: non-rebirth NCMD metrics, DCMD, undecodable commands (read-only gateway).",
            &per(&|s| s.ignored_commands),
        );
        page.counter(
            "heptgon_sparkplug_unmapped_total",
            "Samples dropped because their device, metric or type is not known to the node.",
            &per(&|s| s.unmapped),
        );
        let gauge = |f: &dyn Fn(&SparkplugStatus) -> Option<f64>| -> Vec<(Vec<(&str, &str)>, f64)> {
            sp.iter()
                .filter_map(|(id, s)| f(s).map(|v| (vec![("sink", id.as_str())], v)))
                .collect()
        };
        page.gauge(
            "heptgon_sparkplug_bdseq",
            "bdSeq of the current MQTT connection.",
            &gauge(&|s| Some(s.bd_seq as f64)),
        );
        page.gauge(
            "heptgon_sparkplug_host_state",
            "State the primary host announced: 1 online, 0 offline. Absent if no host is configured or none was seen.",
            &gauge(&|s| s.host_online.map(|o| f64::from(u8::from(o)))),
        );
        page.gauge(
            "heptgon_sparkplug_awaiting_host",
            "1 while connected and waiting for the primary host before the births.",
            &gauge(&|s| Some(f64::from(u8::from(s.awaiting_host)))),
        );
    }

    pub(crate) fn render_metrics(&self) -> String {
        let mut page = Page::new();
        let conns = self.connections();
        let metrics: Vec<(String, Arc<ConnectionMetrics>)> = self
            .conn_metrics
            .lock()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), Arc::clone(v))).collect())
            .unwrap_or_default();
        let states = [
            "disconnected",
            "connecting",
            "online",
            "degraded",
            "retrying",
            "stopped",
        ];
        let mut state_samples = Vec::new();
        for (id, c) in &conns {
            for st in states {
                state_samples.push((
                    vec![("connection", id.as_str()), ("state", st)],
                    if c.state.as_str() == st { 1.0 } else { 0.0 },
                ));
            }
        }
        page.gauge(
            "heptgon_connection_state",
            "1 for the current state of a connection.",
            &state_samples,
        );
        page.gauge(
            "heptgon_connection_points",
            "Configured points per connection.",
            &conns
                .iter()
                .map(|(id, c)| (vec![("connection", id.as_str())], c.points as f64))
                .collect::<Vec<_>>(),
        );
        page.counter(
            "heptgon_connection_reads_total",
            "Read calls finished.",
            &metrics
                .iter()
                .map(|(id, m)| (vec![("connection", id.as_str())], m.read.reads.get()))
                .collect::<Vec<_>>(),
        );
        page.counter(
            "heptgon_connection_replaced_total",
            "Pushed values replaced by a newer one of the same point before they were read.",
            &metrics
                .iter()
                .map(|(id, m)| (vec![("connection", id.as_str())], m.read.replaced.get()))
                .collect::<Vec<_>>(),
        );
        let errors: Vec<(String, String, u64)> = metrics
            .iter()
            .flat_map(|(id, m)| {
                m.read
                    .errors
                    .snapshot()
                    .into_iter()
                    .map(move |(code, n)| (id.clone(), code, n))
            })
            .collect();
        page.counter(
            "heptgon_connection_read_errors_total",
            "Failed read calls by error code.",
            &errors
                .iter()
                .map(|(id, code, n)| {
                    (
                        vec![("connection", id.as_str()), ("code", code.as_str())],
                        *n,
                    )
                })
                .collect::<Vec<_>>(),
        );
        page.histogram(
            "heptgon_connection_read_duration_seconds",
            "Duration of read calls.",
            &metrics
                .iter()
                .map(|(id, m)| (vec![("connection", id.as_str())], &m.read.latency))
                .collect::<Vec<_>>(),
        );
        let mut by_quality = Vec::new();
        for (id, m) in &metrics {
            by_quality.push((
                vec![("connection", id.as_str()), ("quality", "good")],
                m.good.get(),
            ));
            by_quality.push((
                vec![("connection", id.as_str()), ("quality", "uncertain")],
                m.uncertain.get(),
            ));
            by_quality.push((
                vec![("connection", id.as_str()), ("quality", "bad")],
                m.bad.get(),
            ));
        }
        page.counter(
            "heptgon_samples_total",
            "Samples produced, by quality.",
            &by_quality,
        );

        let sinks = self.sinks();
        let per_sink = |f: &dyn Fn(&SinkStatus) -> u64| -> Vec<(Vec<(&str, &str)>, u64)> {
            sinks
                .iter()
                .map(|(id, s)| (vec![("sink", id.as_str())], f(s)))
                .collect()
        };
        let gauge_sink = |f: &dyn Fn(&SinkStatus) -> f64| -> Vec<(Vec<(&str, &str)>, f64)> {
            sinks
                .iter()
                .map(|(id, s)| (vec![("sink", id.as_str())], f(s)))
                .collect()
        };
        page.gauge(
            "heptgon_sink_connected",
            "1 if the sink is connected to its broker.",
            &gauge_sink(&|s| f64::from(u8::from(s.connected))),
        );
        page.counter(
            "heptgon_sink_published_total",
            "Messages handed to the MQTT client.",
            &per_sink(&|s| s.published),
        );
        page.counter(
            "heptgon_sink_acked_total",
            "Queue records the broker acknowledged.",
            &per_sink(&|s| s.acked),
        );
        page.counter(
            "heptgon_sink_rejected_total",
            "Records the broker refused.",
            &per_sink(&|s| s.rejected),
        );
        page.counter(
            "heptgon_sink_reconnects_total",
            "Broker connections established.",
            &per_sink(&|s| s.connects),
        );
        page.gauge(
            "heptgon_queue_depth",
            "Records waiting in the queue.",
            &gauge_sink(&|s| s.queue.depth as f64),
        );
        page.gauge(
            "heptgon_queue_bytes",
            "Bytes stored in the queue.",
            &gauge_sink(&|s| s.queue.bytes as f64),
        );
        page.gauge(
            "heptgon_queue_oldest_age_seconds",
            "Age of the oldest queued record.",
            &gauge_sink(&|s| s.queue.oldest_age_ms.unwrap_or(0) as f64 / 1000.0),
        );
        page.gauge(
            "heptgon_queue_replaying",
            "1 while a backlog is being delivered as replay.",
            &gauge_sink(&|s| f64::from(u8::from(s.queue.replaying))),
        );
        page.counter(
            "heptgon_queue_corrupt_records_total",
            "Damaged records or segments skipped.",
            &per_sink(&|s| s.queue.corrupt_records),
        );
        let mut dropped = Vec::new();
        for (id, s) in &sinks {
            for (reason, n) in heptgon_sink_json::sink::dropped_by_reason(&s.queue) {
                dropped.push((vec![("sink", id.as_str()), ("reason", reason.as_str())], n));
            }
        }
        page.counter(
            "heptgon_queue_dropped_total",
            "Records dropped, by reason.",
            &dropped,
        );
        self.render_sparkplug_metrics(&mut page);
        let latency: Vec<(String, Arc<Histogram>)> = self
            .sink_latency
            .lock()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), Arc::clone(v))).collect())
            .unwrap_or_default();
        page.histogram(
            "heptgon_sink_publish_duration_seconds",
            "Time from handing a record to the client until the broker acknowledged it.",
            &latency
                .iter()
                .map(|(id, h)| (vec![("sink", id.as_str())], h.as_ref()))
                .collect::<Vec<_>>(),
        );

        let uptime = UtcTime::now()
            .unix_nanos()
            .saturating_sub(self.started.unix_nanos());
        page.gauge(
            "heptgon_uptime_seconds",
            "Seconds since the daemon started.",
            &[(vec![], uptime as f64 / 1e9)],
        );
        page.counter(
            "heptgon_config_reloads_total",
            "Configuration reloads by result.",
            &[
                (vec![("result", "ok")], self.reload_ok.get()),
                (vec![("result", "failed")], self.reload_failed.get()),
            ],
        );
        if let Some(rss) = heptgon_obs::resident_bytes() {
            page.gauge(
                "heptgon_process_resident_memory_bytes",
                "Resident set size.",
                &[(vec![], rss as f64)],
            );
        }
        page.gauge(
            "heptgon_build_info",
            "Always 1, labelled with the version.",
            &[(vec![("version", self.version)], 1.0)],
        );
        page.finish()
    }
}

impl DaemonStatus {
    pub(crate) fn report(&self) -> Report {
        let metrics: BTreeMap<String, Arc<ConnectionMetrics>> = self
            .conn_metrics
            .lock()
            .map(|m| m.clone())
            .unwrap_or_default();
        let connections: Vec<ConnectionReport> = self
            .connections()
            .into_iter()
            .map(|(id, c)| ConnectionReport {
                state: c.state.as_str().to_owned(),
                since: c.since.to_rfc3339_millis(),
                error_code: c.error_code.map(str::to_owned),
                points: c.points,
                reads: metrics.get(&id).map_or(0, |m| m.read.reads.get()),
                read_errors: metrics
                    .get(&id)
                    .map(|m| m.read.errors.snapshot().into_iter().collect())
                    .unwrap_or_default(),
                samples: metrics
                    .get(&id)
                    .map_or_else(SampleCounts::default, |m| SampleCounts {
                        good: m.good.get(),
                        uncertain: m.uncertain.get(),
                        bad: m.bad.get(),
                    }),
                id,
            })
            .collect();
        let sparkplug = self.sparkplug_sinks();
        let sinks: Vec<SinkReport> = self
            .sinks()
            .into_iter()
            .map(|(id, s)| SinkReport {
                kind: if sparkplug.iter().any(|(i, _)| *i == id) {
                    "mqtt-sparkplug"
                } else {
                    "mqtt-json"
                }
                .to_owned(),
                sparkplug: sparkplug.iter().find(|(i, _)| *i == id).map(|(_, sp)| {
                    SparkplugReport {
                        bd_seq: sp.bd_seq,
                        births: sp.births,
                        rebirths_accepted: sp.rebirths_accepted,
                        rebirths_rate_limited: sp.rebirths_rate_limited,
                        rebirths_not_ready: sp.rebirths_not_ready,
                        ignored_commands: sp.ignored_commands,
                        unmapped: sp.unmapped,
                        host_online: sp.host_online,
                        awaiting_host: sp.awaiting_host,
                    }
                }),
                id,
                connected: s.connected,
                connects: s.connects,
                published: s.published,
                acked: s.acked,
                rejected: s.rejected,
                last_error: s.last_error,
                queue: QueueReport {
                    depth: s.queue.depth,
                    bytes: s.queue.bytes,
                    oldest_age_ms: s.queue.oldest_age_ms,
                    dropped: heptgon_sink_json::sink::dropped_by_reason(&s.queue)
                        .into_iter()
                        .map(|(r, n)| (r.as_str().to_owned(), n))
                        .collect(),
                    corrupt_records: s.queue.corrupt_records,
                    replaying: s.queue.replaying,
                },
            })
            .collect();
        Report {
            status: Report::verdict(&connections, &sinks),
            node: self.node.clone(),
            version: self.version.to_owned(),
            epoch: self.epoch.clone(),
            started: self.started.to_rfc3339_millis(),
            connections,
            sinks,
        }
    }
}

#[cfg(test)]
mod tests {
    use heptgon_core::names::Segment;

    use super::*;

    #[test]
    fn report_reflects_connections_and_sinks() {
        let s = DaemonStatus::new("edge-01".into(), "abcd".into());
        s.register_connection("c1", 3);
        let (tx, rx) = watch::channel(SinkStatus::default());
        s.register_sink("json", rx);
        let r = s.report();
        assert_eq!(
            (r.status.as_str(), r.connections[0].state.as_str()),
            ("degraded", "disconnected")
        );
        assert!(!r.sinks[0].connected);

        s.connection_changed(&StateChange {
            connection: Segment::new("c1").unwrap(),
            state: ConnectionState::Online,
            since: UtcTime::now(),
            error_code: None,
        });
        tx.send_modify(|v| {
            v.connected = true;
            v.connects = 1;
            v.published = 7;
        });
        let r = s.report();
        assert_eq!(r.status, "ok");
        assert_eq!(
            (r.node.as_str(), r.epoch.as_str(), r.sinks[0].published),
            ("edge-01", "abcd", 7)
        );
        assert_eq!(r.connections[0].points, 3);
    }

    #[test]
    fn metrics_page_has_the_minimum_set_and_no_per_point_series() {
        let s = DaemonStatus::new("edge-01".into(), "abcd".into());
        let m = s.register_connection("c1", 3);
        m.good.add(5);
        m.read.reads.inc();
        m.read.errors.inc("timeout");
        m.read.latency.observe(std::time::Duration::from_millis(7));
        let (tx, rx) = watch::channel(SinkStatus::default());
        s.register_sink("json", rx);
        s.sink_latency("json")
            .observe(std::time::Duration::from_millis(2));
        tx.send_modify(|v| {
            v.connected = true;
            v.acked = 4;
            v.queue.depth = 9;
            v.queue.dropped[0] = 2;
        });
        s.reload_failed.inc();
        let page = s.render_metrics();
        for needle in [
            "heptgon_connection_state{connection=\"c1\",state=\"online\"} 0",
            "heptgon_connection_state{connection=\"c1\",state=\"disconnected\"} 1",
            "heptgon_connection_reads_total{connection=\"c1\"} 1",
            "heptgon_connection_read_errors_total{connection=\"c1\",code=\"timeout\"} 1",
            "heptgon_connection_read_duration_seconds_count{connection=\"c1\"} 1",
            "heptgon_samples_total{connection=\"c1\",quality=\"good\"} 5",
            "heptgon_sink_connected{sink=\"json\"} 1",
            "heptgon_sink_acked_total{sink=\"json\"} 4",
            "heptgon_queue_depth{sink=\"json\"} 9",
            "heptgon_queue_dropped_total{sink=\"json\",reason=\"size\"} 2",
            "heptgon_sink_publish_duration_seconds_count{sink=\"json\"} 1",
            "heptgon_config_reloads_total{result=\"failed\"} 1",
            "heptgon_uptime_seconds",
            "heptgon_build_info{version=",
        ] {
            assert!(page.contains(needle), "missing {needle}\n{page}");
        }
        assert!(!page.contains("point="), "no per-point labels");
        // Every sample line is `name{labels} value` or `name value`.
        for line in page.lines().filter(|l| !l.starts_with('#')) {
            assert_eq!(line.rsplitn(2, ' ').count(), 2, "{line}");
        }
    }
}
