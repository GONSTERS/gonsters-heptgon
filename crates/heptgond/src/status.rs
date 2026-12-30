//! Live status shared between the runtime and the management API.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use heptgon_api::{
    ConnectionReport, EventPage, QueueReport, Report, SampleCounts, SinkReport, SparkplugReport,
};
use std::sync::Arc;

use heptgon_connector_sdk::{ConnectionState, ReadMetrics, StateChange};
use heptgon_core::time::UtcTime;
use heptgon_obs::{Counter, Histogram, Page};
use heptgon_sink_json::sink::{QueueStatus, SinkStatus};
use heptgon_sink_sparkplug::sink::SinkStatus as SparkplugStatus;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::events::EventLog;

/// For this long after a `degraded` event, changes between degraded and online make no event.
/// Otherwise one partly failing device would push everything else out of the log.
const FLAPPING: Duration = Duration::from_secs(60);

/// Where a sink's status comes from. The two kinds have their own status types; what they share
/// is what the API and the common metrics show.
#[derive(Debug, Clone)]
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

    /// Connected, and whether a connection problem is reported.
    fn link(&self) -> (bool, bool) {
        match self {
            Self::Json(rx) => {
                let s = rx.borrow();
                (s.connected, s.last_error.is_some())
            }
            Self::Sparkplug(rx) => {
                let s = rx.borrow();
                (s.connected, s.last_error.is_some())
            }
        }
    }

    /// Waits for the next status; `false` when the sink has ended.
    async fn changed(&mut self) -> bool {
        match self {
            Self::Json(rx) => rx.changed().await.is_ok(),
            Self::Sparkplug(rx) => rx.changed().await.is_ok(),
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
    /// Start of the current outage; `None` when not down.
    down_since: Option<UtcTime>,
    /// State and code of the last event, so that reconnect attempts make no more of them.
    logged: Option<Logged>,
    /// Until then changes between degraded and online make no event.
    calm_until: Option<Instant>,
}

type Logged = (&'static str, Option<&'static str>);

/// The state of a connection as an event names it.
fn event_state(state: ConnectionState) -> &'static str {
    match state {
        ConnectionState::Online => "online",
        ConnectionState::Degraded => "degraded",
        ConnectionState::Stopped => "stopped",
        ConnectionState::Disconnected | ConnectionState::Connecting | ConnectionState::Retrying => {
            "down"
        }
    }
}

/// One registered sink.
#[derive(Debug)]
struct SinkEntry {
    id: String,
    rx: SinkRx,
    /// Tells a watcher whether its sink was replaced.
    seq: u64,
    down_since: Option<UtcTime>,
    logged: Option<&'static str>,
    /// `max_bytes` and `max_age_s` of the queue.
    limits: (u64, u64),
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
    sinks: Mutex<Vec<SinkEntry>>,
    next_sink: AtomicU64,
    events: Mutex<EventLog>,
    conn_metrics: Mutex<BTreeMap<String, Arc<ConnectionMetrics>>>,
    sink_latency: Mutex<BTreeMap<String, Arc<Histogram>>>,
    /// Configuration reloads that were applied.
    pub(crate) reload_ok: Counter,
    /// Configuration reloads that were refused or failed.
    pub(crate) reload_failed: Counter,
    /// Steps of the gateway clock, and the size of the last one (FR-R08).
    clock_steps: Counter,
    /// Sections of the config that differ from the active gateway. `None`: not a standby, or
    /// not heard from it yet.
    standby_differs: Mutex<Option<Vec<&'static str>>>,
    clock_last_step: Mutex<f64>,
    /// NTP offset and whether it is too large; `None` before the first answer.
    clock_offset: Mutex<Option<(f64, bool)>>,
    ntp_lost: AtomicBool,
    /// The latest state of the alarms (FR-C10).
    alarm_list: Mutex<crate::alarms::Alarms>,
    /// Failed calls of the processors, by connection and processor (FR-D14).
    processor_errors: Mutex<BTreeMap<(String, String), u64>>,
    /// Per connection: source time offset and whether it is too large.
    source_offsets: Mutex<BTreeMap<String, (f64, bool)>>,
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
            next_sink: AtomicU64::new(0),
            events: Mutex::new(EventLog::default()),
            conn_metrics: Mutex::new(BTreeMap::new()),
            sink_latency: Mutex::new(BTreeMap::new()),
            reload_ok: Counter::default(),
            reload_failed: Counter::default(),
            clock_steps: Counter::default(),
            standby_differs: Mutex::new(None),
            clock_last_step: Mutex::new(0.0),
            clock_offset: Mutex::new(None),
            ntp_lost: AtomicBool::new(false),
            processor_errors: Mutex::default(),
            source_offsets: Mutex::new(BTreeMap::new()),
            alarm_list: Mutex::new(crate::alarms::Alarms::default()),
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
            let now = UtcTime::now();
            let (logged, calm_until) = map
                .get(id)
                .map(|c| (c.logged, c.calm_until))
                .unwrap_or_default();
            map.insert(
                id.to_owned(),
                ConnectionStatus {
                    state: ConnectionState::Disconnected,
                    since: now,
                    error_code: None,
                    points,
                    down_since: Some(now),
                    logged,
                    calm_until,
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

    pub(crate) fn alarm(&self, report: &heptgon_connector_sdk::AlarmReport) {
        if let Ok(mut alarms) = self.alarm_list.lock() {
            alarms.put(report);
        }
    }

    pub(crate) fn alarms(&self) -> Vec<heptgon_api::AlarmEntry> {
        self.alarm_list.lock().map(|a| a.list()).unwrap_or_default()
    }

    /// Forgets a removed connection.
    pub(crate) fn processor_failed(&self, connection: &str, processor: &str) {
        if let Ok(mut errors) = self.processor_errors.lock() {
            let key = (connection.to_owned(), processor.to_owned());
            *errors.entry(key).or_default() += 1;
        }
    }

    pub(crate) fn unregister_connection(&self, id: &str) {
        if let Ok(mut alarms) = self.alarm_list.lock() {
            alarms.forget(id);
        }
        if let Ok(mut offsets) = self.source_offsets.lock() {
            offsets.remove(id);
        }
        if let Ok(mut errors) = self.processor_errors.lock() {
            errors.retain(|(connection, _), _| connection != id);
        }
        if let Ok(mut m) = self.connections.lock()
            && m.remove(id).is_some()
        {
            self.event("connection", id, Some("removed"), None);
        }
        if let Ok(mut m) = self.conn_metrics.lock() {
            m.remove(id);
        }
    }

    /// Forgets a removed sink.
    pub(crate) fn unregister_sink(&self, id: &str) {
        if let Ok(mut sinks) = self.sinks.lock()
            && let Some(i) = sinks.iter().position(|s| s.id == id)
        {
            sinks.remove(i);
            self.event("sink", id, Some("removed"), None);
        }
        if let Ok(mut m) = self.sink_latency.lock() {
            m.remove(id);
        }
    }

    pub(crate) fn register_sink(
        &self,
        id: &str,
        status: watch::Receiver<SinkStatus>,
        limits: (u64, u64),
    ) {
        self.register(id, SinkRx::Json(status), limits);
    }

    pub(crate) fn register_sparkplug_sink(
        &self,
        id: &str,
        status: watch::Receiver<SparkplugStatus>,
        limits: (u64, u64),
    ) {
        self.register(id, SinkRx::Sparkplug(status), limits);
    }

    fn register(&self, id: &str, rx: SinkRx, limits: (u64, u64)) {
        if let Ok(mut sinks) = self.sinks.lock() {
            let mut logged = None;
            if let Some(i) = sinks.iter().position(|s| s.id == id) {
                logged = sinks.remove(i).logged;
            }
            sinks.push(SinkEntry {
                id: id.to_owned(),
                rx,
                seq: self.next_sink.fetch_add(1, Ordering::Relaxed),
                down_since: Some(UtcTime::now()),
                logged,
                limits,
            });
        }
    }

    /// Records one event.
    pub(crate) fn event(&self, kind: &str, target: &str, state: Option<&str>, code: Option<&str>) {
        if let Ok(mut log) = self.events.lock() {
            log.push(kind, target, state, code);
        }
    }

    /// The wall clock was stepped by `seconds` (FR-R08).
    /// What a standby found different from its active gateway `of`. Told when it changes.
    pub(crate) fn standby_differs(&self, of: &str, sections: &[&'static str]) {
        let Ok(mut last) = self.standby_differs.lock() else {
            return;
        };
        let before = last.replace(sections.to_vec());
        if before.as_deref() == Some(sections) {
            return;
        }
        if sections.is_empty() {
            if before.is_some_and(|b| !b.is_empty()) {
                tracing::info!(of, "the config matches that of the active gateway again");
                self.event("standby_config", of, Some("same"), None);
            }
        } else {
            let sections = sections.join(", ");
            tracing::warn!(
                of,
                sections,
                "the config differs from that of the active gateway"
            );
            self.event("standby_config", of, Some("differs"), Some(&sections));
        }
    }

    pub(crate) fn clock_step(&self, seconds: f64) {
        tracing::warn!(seconds, "the clock of the gateway was stepped");
        self.clock_steps.inc();
        if let Ok(mut last) = self.clock_last_step.lock() {
            *last = seconds;
        }
        self.event("clock", &self.node, Some("stepped"), None);
    }

    /// The wall clock shows a time before this software existed (FR-R08).
    pub(crate) fn clock_unset(&self) {
        tracing::warn!("the clock of the gateway is not set: sample times are wrong");
        self.event("clock", &self.node, Some("not_set"), None);
    }

    /// The NTP server answered: the clock is `seconds` behind it (negative: ahead).
    pub(crate) fn ntp_answered(&self, seconds: f64, max: f64) {
        self.ntp_lost.store(false, Ordering::Relaxed);
        let off = seconds.abs() > max;
        let was = self
            .clock_offset
            .lock()
            .ok()
            .and_then(|mut o| o.replace((seconds, off)))
            .is_some_and(|(_, off)| off);
        if off && !was {
            tracing::warn!(
                seconds,
                "the clock of the gateway differs from the NTP server"
            );
            self.event("clock", &self.node, Some("offset"), None);
        } else if was && !off {
            self.event("clock", &self.node, Some("in_sync"), None);
        }
    }

    /// The NTP server did not answer; reported once until it does.
    pub(crate) fn ntp_failed(&self, error: &std::io::Error) {
        if !self.ntp_lost.swap(true, Ordering::Relaxed) {
            tracing::warn!(%error, "the NTP server cannot be asked: the clock is not checked");
            self.event("clock", &self.node, Some("ntp_unreachable"), None);
        }
    }

    /// The source time of a changed value of `connection` is `seconds` behind the gateway time.
    pub(crate) fn source_offset(&self, connection: &str, seconds: f64, max: f64) {
        let off = seconds.abs() > max;
        let was = self
            .source_offsets
            .lock()
            .ok()
            .and_then(|mut m| m.insert(connection.to_owned(), (seconds, off)))
            .is_some_and(|(_, off)| off);
        if off && !was {
            tracing::warn!(
                connection,
                seconds,
                "source time differs from gateway time: check the clock of the device"
            );
            self.event("source_clock", connection, Some("offset"), None);
        } else if was && !off {
            self.event("source_clock", connection, Some("in_sync"), None);
        }
    }

    /// The recent events with an id larger than `after`.
    pub(crate) fn events(&self, after: u64) -> EventPage {
        let (oldest, events) = self
            .events
            .lock()
            .map(|log| (log.oldest(), log.after(after)))
            .unwrap_or_default();
        EventPage {
            epoch: self.epoch.clone(),
            now: UtcTime::now().to_rfc3339_millis(),
            oldest,
            events,
        }
    }

    /// Turns a sink's status changes into events and keeps its outage time.
    pub(crate) fn watch_sink(self: &Arc<Self>, id: &str) {
        let Some((seq, mut rx)) = self.sinks.lock().ok().and_then(|sinks| {
            sinks
                .iter()
                .find(|s| s.id == id)
                .map(|s| (s.seq, s.rx.clone()))
        }) else {
            return;
        };
        let status = Arc::clone(self);
        let id = id.to_owned();
        tokio::spawn(async move {
            let mut last = (false, false);
            loop {
                let link = rx.link();
                if link != last {
                    last = link;
                    if !status.sink_changed(&id, seq, link) {
                        return;
                    }
                }
                if !rx.changed().await {
                    return;
                }
            }
        });
    }

    /// Records a sink's new link state; `false` when registration `seq` is gone.
    fn sink_changed(&self, id: &str, seq: u64, (connected, failed): (bool, bool)) -> bool {
        let Ok(mut sinks) = self.sinks.lock() else {
            return false;
        };
        let Some(sink) = sinks.iter_mut().find(|s| s.id == id && s.seq == seq) else {
            return false;
        };
        let error = sink.rx.common().last_error;
        let state = if connected {
            // The first connect after start-up ends no logged outage, so it is not an event.
            sink.down_since = None;
            sink.logged.is_some().then_some("connected")
        } else {
            sink.down_since.get_or_insert_with(UtcTime::now);
            // A clean stop reports no error: it is not an outage.
            failed.then_some("disconnected")
        };
        if let Some(state) = state
            && sink.logged.replace(state) != Some(state)
        {
            // Once per outage, like the event. The reason never holds credentials (`LinkEvent`).
            match error {
                Some(reason) if !connected => {
                    tracing::warn!(sink = %id, %reason, "sink disconnected");
                }
                _ => tracing::info!(sink = %id, "sink connected again"),
            }
            self.event("sink", id, Some(state), None);
        }
        true
    }

    pub(crate) fn connection_changed(self: &Arc<Self>, change: &StateChange) {
        let id = change.connection.as_str();
        if let Ok(mut map) = self.connections.lock()
            && let Some(entry) = map.get_mut(id)
        {
            entry.state = change.state;
            entry.since = change.since;
            entry.error_code = change.error_code;
            entry.down_since = (event_state(change.state) == "down")
                .then(|| entry.down_since.unwrap_or(change.since));
            self.log_connection(id, entry);
        }
    }

    /// Records the state of a connection if the last event does not say it already.
    fn log_connection(self: &Arc<Self>, id: &str, entry: &mut ConnectionStatus) {
        let (state, code) = (event_state(entry.state), entry.error_code);
        // Trying again without a new error says nothing, and neither does the first
        // successful connect.
        let quiet =
            (state == "down" && code.is_none()) || (state == "online" && entry.logged.is_none());
        if quiet || entry.logged == Some((state, code)) {
            return;
        }
        let now = Instant::now();
        let partly = |state| matches!(state, "online" | "degraded");
        if partly(state)
            && entry.logged.is_some_and(|(last, _)| partly(last))
            && entry.calm_until.is_some_and(|until| now < until)
        {
            return;
        }
        entry.logged = Some((state, code));
        self.event("connection", id, Some(state), code);
        if state == "degraded" {
            let until = now + FLAPPING;
            entry.calm_until = Some(until);
            // The last word must be true also when nothing changes any more.
            let status = Arc::clone(self);
            let id = id.to_owned();
            tokio::spawn(async move {
                tokio::time::sleep_until(until).await;
                if let Ok(mut map) = status.connections.lock()
                    && let Some(entry) = map.get_mut(&id)
                {
                    status.log_connection(&id, entry);
                }
            });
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
            .map(|s| s.iter().map(|s| (s.id.clone(), s.rx.common())).collect())
            .unwrap_or_default()
    }

    /// The Sparkplug part of the status of every Sparkplug sink.
    pub(crate) fn sparkplug_sinks(&self) -> Vec<(String, SparkplugStatus)> {
        self.sinks
            .lock()
            .map(|s| {
                s.iter()
                    .filter_map(|s| s.rx.sparkplug().map(|sp| (s.id.clone(), sp)))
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
        let processors = self
            .processor_errors
            .lock()
            .map(|errors| errors.clone())
            .unwrap_or_default();
        page.counter(
            "heptgon_processor_errors_total",
            "Calls of a processor plugin that failed.",
            &processors
                .iter()
                .map(|((connection, processor), n)| {
                    let labels = vec![
                        ("connection", connection.as_str()),
                        ("processor", processor.as_str()),
                    ];
                    (labels, *n)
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
        let limits: BTreeMap<String, u64> = self
            .sinks
            .lock()
            .map(|sinks| sinks.iter().map(|s| (s.id.clone(), s.limits.0)).collect())
            .unwrap_or_default();
        page.gauge(
            "heptgon_queue_max_bytes",
            "Size limit of the queue.",
            &sinks
                .iter()
                .filter_map(|(id, _)| Some((vec![("sink", id.as_str())], *limits.get(id)? as f64)))
                .collect::<Vec<_>>(),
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
        if let Ok(Some(differs)) = self.standby_differs.lock().as_deref() {
            page.gauge(
                "heptgon_standby_config_differs",
                "1 if this section of the config differs from that of the active gateway.",
                &["hierarchy", "sinks", "connections"].map(|section| {
                    let is = f64::from(u8::from(differs.contains(&section)));
                    (vec![("section", section)], is)
                }),
            );
        }
        page.counter(
            "heptgon_clock_steps_total",
            "Steps of the gateway clock of more than 2 seconds.",
            &[(vec![], self.clock_steps.get())],
        );
        page.gauge(
            "heptgon_clock_last_step_seconds",
            "Size of the last step, 0 if there was none.",
            &[(
                vec![],
                self.clock_last_step.lock().map(|s| *s).unwrap_or_default(),
            )],
        );
        let plausible = crate::clock::plausible(UtcTime::now().unix_nanos());
        page.gauge(
            "heptgon_clock_plausible",
            "0 if the clock shows a time before 2026.",
            &[(vec![], f64::from(u8::from(plausible)))],
        );
        if let Some((offset, _)) = self.clock_offset.lock().ok().and_then(|o| *o) {
            page.gauge(
                "heptgon_clock_offset_seconds",
                "NTP server time minus gateway time, at the last answer.",
                &[(vec![], offset)],
            );
        }
        if let Ok(offsets) = self.source_offsets.lock()
            && !offsets.is_empty()
        {
            let series: Vec<_> = offsets
                .iter()
                .map(|(c, (s, _))| (vec![("connection", c.as_str())], *s))
                .collect();
            page.gauge(
                "heptgon_source_clock_offset_seconds",
                "Gateway time minus source time of the last changed value.",
                &series,
            );
        }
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
                down_since: c.down_since.map(|t| t.to_rfc3339_millis()),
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
                // Only the mapper knows them; the API adds them.
                points_now: None,
                id,
            })
            .collect();
        let sparkplug = self.sparkplug_sinks();
        // `down_since` and the queue limits, which the sinks' own status does not carry.
        let kept: BTreeMap<String, (Option<UtcTime>, (u64, u64))> = self
            .sinks
            .lock()
            .map(|s| {
                s.iter()
                    .map(|s| (s.id.clone(), (s.down_since, s.limits)))
                    .collect()
            })
            .unwrap_or_default();
        let sinks: Vec<SinkReport> = self
            .sinks()
            .into_iter()
            .map(|(id, s)| {
                let (down_since, limits) = kept.get(&id).copied().unwrap_or_default();
                SinkReport {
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
                    down_since: down_since
                        .filter(|_| !s.connected)
                        .map(|t| t.to_rfc3339_millis()),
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
                        max_bytes: limits.0,
                        max_age_s: limits.1,
                    },
                }
            })
            .collect();
        Report {
            status: Report::verdict(&connections, &sinks),
            node: self.node.clone(),
            version: self.version.to_owned(),
            epoch: self.epoch.clone(),
            started: self.started.to_rfc3339_millis(),
            now: UtcTime::now().to_rfc3339_millis(),
            connections,
            sinks,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use heptgon_core::names::Segment;

    use super::*;

    #[test]
    fn report_reflects_connections_and_sinks() {
        let s = status();
        s.register_connection("c1", 3);
        let (tx, rx) = watch::channel(SinkStatus::default());
        s.register_sink("json", rx, (0, 0));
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

    fn status() -> Arc<DaemonStatus> {
        Arc::new(DaemonStatus::new("edge-01".into(), "abcd".into()))
    }

    fn change(state: ConnectionState, code: Option<&'static str>) -> StateChange {
        StateChange {
            connection: Segment::new("c1").unwrap(),
            state,
            since: UtcTime::now(),
            error_code: code,
        }
    }

    fn seen(s: &DaemonStatus) -> Vec<(String, Option<String>, Option<String>)> {
        s.events(0)
            .events
            .into_iter()
            .map(|e| (e.target, e.state, e.code))
            .collect()
    }

    fn event(
        target: &str,
        state: &str,
        code: Option<&str>,
    ) -> (String, Option<String>, Option<String>) {
        (target.into(), Some(state.into()), code.map(Into::into))
    }

    #[test]
    fn reconnect_attempts_make_one_event() {
        use ConnectionState::{Connecting, Online, Retrying};
        let s = status();
        s.register_connection("c1", 1);
        for (state, code) in [
            (Connecting, None),
            (Online, None),
            (Retrying, Some("timeout")),
            (Connecting, None),
            (Retrying, Some("timeout")),
            (Connecting, None),
            (Online, None),
        ] {
            s.connection_changed(&change(state, code));
        }
        assert_eq!(
            seen(&s),
            [
                event("c1", "down", Some("timeout")),
                event("c1", "online", None)
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn flapping_makes_two_events_a_minute_and_the_last_one_is_true() {
        use ConnectionState::{Degraded, Online};
        let s = status();
        s.register_connection("c1", 1);
        for _ in 0..20 {
            s.connection_changed(&change(Degraded, Some("timeout")));
            tokio::time::sleep(Duration::from_secs(1)).await;
            s.connection_changed(&change(Online, None));
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let degraded = event("c1", "degraded", Some("timeout"));
        assert_eq!(seen(&s), std::slice::from_ref(&degraded), "40 s");
        assert_eq!(s.report().connections[0].state, "online");
        // Nothing changes any more.
        tokio::time::sleep(Duration::from_secs(19)).await;
        assert_eq!(seen(&s).len(), 1);
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(seen(&s), [degraded.clone(), event("c1", "online", None)]);
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert_eq!(seen(&s).len(), 2);
        // The next fault is not held back.
        s.connection_changed(&change(Degraded, Some("timeout")));
        assert_eq!(seen(&s).last(), Some(&degraded));
    }

    #[tokio::test(start_paused = true)]
    async fn a_fault_held_back_as_flapping_is_recorded_and_an_outage_is_never_held_back() {
        use ConnectionState::{Degraded, Online, Retrying};
        let s = status();
        s.register_connection("c1", 1);
        let mut expected = Vec::new();
        for (state, code, name) in [
            (Degraded, Some("timeout"), "degraded"),
            (Retrying, Some("refused"), "down"),
            (Online, None, "online"),
        ] {
            s.connection_changed(&change(state, code));
            expected.push(event("c1", name, code));
            assert_eq!(seen(&s), expected);
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        s.connection_changed(&change(Degraded, Some("decode")));
        assert_eq!(seen(&s), expected, "held back");
        // A reload that restarts the connection does not forget it.
        s.register_connection("c1", 1);
        s.connection_changed(&change(Degraded, Some("decode")));
        assert_eq!(seen(&s), expected, "still held back");
        tokio::time::sleep(Duration::from_secs(60)).await;
        expected.push(event("c1", "degraded", Some("decode")));
        assert_eq!(seen(&s), expected);
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_removed_while_flapping_ends_with_removed() {
        let s = status();
        s.register_connection("c1", 1);
        s.connection_changed(&change(ConnectionState::Degraded, Some("timeout")));
        s.connection_changed(&change(ConnectionState::Online, None));
        s.unregister_connection("c1");
        tokio::time::sleep(Duration::from_secs(61)).await;
        assert_eq!(
            seen(&s),
            [
                event("c1", "degraded", Some("timeout")),
                event("c1", "removed", None)
            ]
        );
    }

    #[test]
    fn a_different_error_while_down_is_a_new_event() {
        let s = status();
        s.register_connection("c1", 1);
        for code in ["timeout", "auth"] {
            s.connection_changed(&change(ConnectionState::Retrying, Some(code)));
        }
        assert_eq!(
            seen(&s),
            [
                event("c1", "down", Some("timeout")),
                event("c1", "down", Some("auth"))
            ]
        );
    }

    #[tokio::test]
    async fn down_since_survives_reconnect_attempts_and_clears_when_online() {
        use ConnectionState::{Connecting, Degraded, Online, Retrying, Stopped};
        let s = status();
        s.register_connection("c1", 1);
        let down = |s: &DaemonStatus| s.report().connections[0].down_since.clone();
        let registered = down(&s).expect("down from registration");
        std::thread::sleep(std::time::Duration::from_millis(5));
        s.connection_changed(&change(Retrying, Some("timeout")));
        assert_eq!(down(&s), Some(registered.clone()));
        s.connection_changed(&change(Online, None));
        assert_eq!(down(&s), None);
        let lost = change(Retrying, Some("timeout"));
        s.connection_changed(&lost);
        std::thread::sleep(std::time::Duration::from_millis(5));
        s.connection_changed(&change(Connecting, None));
        assert_eq!(down(&s), Some(lost.since.to_rfc3339_millis()));
        assert_ne!(down(&s), Some(registered));
        for up in [Degraded, Stopped] {
            s.connection_changed(&change(up, None));
            assert_eq!(down(&s), None, "{up:?}");
        }
    }

    #[test]
    fn a_restarted_connection_reports_online_and_a_removed_one_removed() {
        let s = status();
        s.register_connection("c1", 1);
        s.connection_changed(&change(ConnectionState::Retrying, Some("timeout")));
        s.connection_changed(&change(ConnectionState::Stopped, None));
        s.register_connection("c1", 1);
        s.connection_changed(&change(ConnectionState::Online, None));
        s.unregister_connection("c1");
        assert_eq!(
            seen(&s),
            [
                event("c1", "down", Some("timeout")),
                event("c1", "stopped", None),
                event("c1", "online", None),
                event("c1", "removed", None),
            ]
        );
    }

    /// Lets the sink watchers run (the test runtime has one thread).
    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    macro_rules! sink_outage {
        ($name:ident, $register:ident, $status:ident) => {
            #[tokio::test]
            async fn $name() {
                let s = status();
                let (tx, rx) = watch::channel($status::default());
                s.$register("out", rx, (1000, 60));
                s.watch_sink("out");
                let report = |s: &DaemonStatus| s.report().sinks[0].clone();
                let first = report(&s);
                assert_eq!((first.queue.max_bytes, first.queue.max_age_s), (1000, 60));
                let registered = first.down_since.expect("down from registration");
                std::thread::sleep(std::time::Duration::from_millis(5));
                settle().await;
                assert!(seen(&s).is_empty(), "starting up is not an event");

                tx.send_modify(|v| v.last_error = Some("refused".into()));
                settle().await;
                assert_eq!(report(&s).down_since, Some(registered.clone()));
                tx.send_modify(|v| {
                    v.connected = true;
                    v.last_error = None;
                });
                settle().await;
                assert_eq!(report(&s).down_since, None);

                tx.send_modify(|v| {
                    v.connected = false;
                    v.last_error = Some("lost".into());
                });
                settle().await;
                let lost = report(&s).down_since.expect("down");
                assert_ne!(lost, registered);
                std::thread::sleep(std::time::Duration::from_millis(5));
                tx.send_modify(|v| v.last_error = Some("refused".into()));
                settle().await;
                assert_eq!(report(&s).down_since, Some(lost));
                tx.send_modify(|v| {
                    v.connected = true;
                    v.last_error = None;
                });
                settle().await;
                // A clean stop is not an outage.
                tx.send_modify(|v| v.connected = false);
                settle().await;
                assert_eq!(
                    seen(&s),
                    [
                        event("out", "disconnected", None),
                        event("out", "connected", None),
                        event("out", "disconnected", None),
                        event("out", "connected", None),
                    ]
                );
                s.unregister_sink("out");
                assert_eq!(seen(&s).last(), Some(&event("out", "removed", None)));
            }
        };
    }
    sink_outage!(json_sink_down_since_and_events, register_sink, SinkStatus);
    sink_outage!(
        sparkplug_sink_down_since_and_events,
        register_sparkplug_sink,
        SparkplugStatus
    );

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Log {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_refused_sink_is_logged_once_per_outage_and_once_on_recovery() {
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        let s = status();
        let (tx, rx) = watch::channel(SinkStatus::default());
        s.register_sink("out", rx, (0, 0));
        s.watch_sink("out");
        for error in ["not authorized", "not authorized again"] {
            tx.send_modify(|v| v.last_error = Some(error.into()));
            settle().await;
        }
        // A reload that fixes the password replaces the sink: still the same outage.
        let (tx, rx) = watch::channel(SinkStatus::default());
        s.register_sink("out", rx, (0, 0));
        s.watch_sink("out");
        tx.send_modify(|v| v.connected = true);
        settle().await;
        let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        for (line, parts) in lines.iter().zip([
            ["WARN", "out", "not authorized"],
            ["INFO", "out", "connected again"],
        ]) {
            assert!(parts.iter().all(|p| line.contains(p)), "{text}");
        }
    }

    #[tokio::test]
    async fn a_replaced_sink_makes_no_event() {
        let s = status();
        let (old, rx) = watch::channel(SinkStatus::default());
        s.register_sink("out", rx, (0, 0));
        s.watch_sink("out");
        settle().await;
        let (_new, rx) = watch::channel(SinkStatus::default());
        s.register_sink("out", rx, (0, 0));
        s.watch_sink("out");
        old.send_modify(|v| v.last_error = Some("late".into()));
        settle().await;
        assert!(seen(&s).is_empty(), "{:?}", seen(&s));
        assert_eq!(
            old.receiver_count(),
            0,
            "the old watcher ends once it sees it was replaced"
        );
    }

    #[test]
    fn a_standby_tells_of_a_differing_config_once() {
        let s = DaemonStatus::new("edge-02".into(), "abcd".into());
        let told = || {
            s.events
                .lock()
                .map(|l| format!("{l:?}").matches("standby_config").count())
                .unwrap_or_default()
        };
        assert!(
            !s.render_metrics()
                .contains("heptgon_standby_config_differs")
        );
        s.standby_differs("edge-01", &[]);
        assert_eq!(told(), 0);
        s.standby_differs("edge-01", &["connections"]);
        s.standby_differs("edge-01", &["connections"]);
        assert_eq!(told(), 1);
        let page = s.render_metrics();
        assert!(page.contains("heptgon_standby_config_differs{section=\"connections\"} 1"));
        assert!(page.contains("heptgon_standby_config_differs{section=\"sinks\"} 0"));
        s.standby_differs("edge-01", &[]);
        assert_eq!(told(), 2);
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
        s.register_sink("json", rx, (1000, 60));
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
            "heptgon_queue_max_bytes{sink=\"json\"} 1000",
            "heptgon_queue_dropped_total{sink=\"json\",reason=\"size\"} 2",
            "heptgon_sink_publish_duration_seconds_count{sink=\"json\"} 1",
            "heptgon_config_reloads_total{result=\"failed\"} 1",
            "heptgon_uptime_seconds",
            "heptgon_clock_steps_total 0",
            "heptgon_clock_last_step_seconds 0",
            "heptgon_clock_plausible 1",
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
