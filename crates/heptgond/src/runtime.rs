//! Wires connectors, the mapping pipeline and the sinks together and runs them (FR-D01).
//!
//! `connections --> forwarder (mapping, seq/epoch) --> sink input --> MQTT`
//!
//! Every channel is bounded. A sink always reads its input into its own durable queue, so a
//! broker outage never stops the connectors (ADR-0010). Sinks and connections can be added,
//! restarted and removed while running (hot reload, ADR-0011).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use heptgon_api::{ApiError, ReloadResult};
use heptgon_buffer::{DiskOptions, DiskQueue};
use heptgon_config::Config;
use heptgon_config::model::{ConnectionConfig, SinkConfig, SinkKind, StandbyConfig};
use heptgon_connector_sdk::{ConnectionState, Event, Settings, supervise};
use heptgon_core::quality::Quality;
use heptgon_core::time::UtcTime;
use heptgon_sink_json::client::{Events, LinkError, LinkSettings, Publisher};
use heptgon_sink_json::encode::{NodeInfo, SharedConfig};
use heptgon_sink_json::sink::{ConnectionInfo, Input, SinkStatus, Update, run as run_sink};
use heptgon_sink_sparkplug::sink::{
    Input as SparkplugInput, SinkStatus as SparkplugStatus, run as run_sparkplug_sink,
};
use thiserror::Error;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::clock::{ClockWatch, SourceClock, ntp_offset, plausible};
use crate::control::sha256_hex;
use crate::notify::{Notifier, watchdog, watchdog_interval};
use crate::pipeline::{ConnectionPlan, Mapper, build_plan};
use crate::reload::{Diff, Lists, Prepared, ReloadRequest, prepare_reload};
use crate::settings::{
    StartError, amqp_options, connection_devices, connection_metas, file_options, http_options,
    kafka_options, link_settings, mssql_options, node_info, opcua_server_options, postgres_options,
    queue_config, queue_dir, queue_error, queue_fsync, sink_setup, sparkplug_devices,
    sparkplug_link_settings, sparkplug_setup,
};
use crate::sparkplug_feed::{Model, feed};
use crate::standby::{Compare, watch_active};
use crate::status::DaemonStatus;

/// Capacity of every channel between stages.
const CHANNEL: usize = 256;
/// How often heartbeat and stale transforms are checked.
const TICK: Duration = Duration::from_millis(250);

#[derive(Debug, Error)]
pub(crate) enum RunError {
    /// A start-up problem: exit code 2.
    #[error(transparent)]
    Start(#[from] StartError),
    /// A connector address is wrong: exit code 2.
    #[error("{0}")]
    Connector(#[from] heptgon_connector_sdk::ConnectorError),
    /// Something broke while running: exit code 1.
    #[error("sink '{sink}' failed: {reason}")]
    Sink { sink: String, reason: String },
    #[error("internal error: {0}")]
    Internal(String),
}

impl RunError {
    pub(crate) fn exit_code(&self) -> u8 {
        match self {
            Self::Start(_) | Self::Connector(_) => 2,
            Self::Sink { .. } | Self::Internal(_) => 1,
        }
    }
}

/// What the daemon needs to run.
pub(crate) struct RunInput {
    pub(crate) config: Config,
    pub(crate) shutdown: watch::Receiver<bool>,
    pub(crate) status: Arc<DaemonStatus>,
    pub(crate) supervisor: Settings,
    pub(crate) mapper: Arc<Mutex<Mapper>>,
    pub(crate) plan: Vec<ConnectionPlan>,
    pub(crate) state_dir: PathBuf,
    /// Reload support. `None` in tests that do not reload.
    pub(crate) control: Option<Control>,
}

/// Reload support: where requests come from and how the result is published.
pub(crate) struct Control {
    pub(crate) requests: mpsc::Receiver<ReloadRequest>,
    pub(crate) config_path: PathBuf,
    /// SHA-256 of the config file as it was loaded.
    pub(crate) initial_hash: String,
    /// Called with the new config after a successful reload.
    pub(crate) applied: Box<dyn Fn(Arc<Config>) + Send>,
}

/// A running sink.
struct SinkHandle {
    generation: u64,
    stop: watch::Sender<bool>,
    join: JoinHandle<()>,
    tx: mpsc::Sender<Input>,
}

/// A running connection.
struct ConnHandle {
    stop: watch::Sender<bool>,
    supervisor: JoinHandle<()>,
    forwarder: JoinHandle<()>,
    /// Set when another gateway reads again: its samples are the ones that count.
    muted: Arc<AtomicBool>,
}

type SinkExit = (String, u64, Result<(), String>);

/// A sink that is set up and does not run yet: nothing was sent, and dropping it undoes it.
type Launch<P, E, F> =
    Box<dyn FnOnce(&mut Daemon<P, E, F>, mpsc::Sender<Input>, mpsc::Receiver<Input>)>;

/// Everything that runs, and how to change it (ADR-0011).
struct Daemon<P, E, F> {
    connect: F,
    status: Arc<DaemonStatus>,
    supervisor: Settings,
    mapper: Arc<Mutex<Mapper>>,
    state_dir: PathBuf,
    epoch: heptgon_core::epoch::Epoch,
    started: UtcTime,
    config: Arc<Config>,
    fanout: watch::Sender<Arc<Vec<mpsc::Sender<Input>>>>,
    sinks: HashMap<String, SinkHandle>,
    conns: HashMap<String, ConnHandle>,
    /// A standby while the other gateway reads: no connection runs.
    standing_by: bool,
    /// What a standby compares with its active gateway; follows a reload.
    shared: watch::Sender<SharedConfig>,
    next_generation: u64,
    exits: mpsc::UnboundedSender<SinkExit>,
    _types: std::marker::PhantomData<fn() -> (P, E)>,
}

impl<P, E, F> Daemon<P, E, F>
where
    P: Publisher,
    E: Events,
    F: Fn(&LinkSettings) -> Result<(P, E), LinkError>,
{
    fn publish_fanout(&self) {
        self.publish_fanout_with(Vec::new());
    }

    /// Publishes the sink channels, plus `extra` (those of the sinks that are being replaced).
    fn publish_fanout_with(&self, extra: Vec<mpsc::Sender<Input>>) {
        let mut all: Vec<_> = self.sinks.values().map(|s| s.tx.clone()).collect();
        all.extend(extra);
        // `send_replace`: `send` keeps the old value when nobody is subscribed yet.
        self.fanout.send_replace(Arc::new(all));
    }

    fn start_sink(&mut self, config: &Config, sink: &SinkConfig) -> Result<(), RunError> {
        let launch = self.open_sink(config, sink)?;
        let (tx, rx) = mpsc::channel::<Input>(CHANNEL);
        launch(self, tx, rx);
        self.publish_fanout();
        Ok(())
    }

    /// Everything of a sink start that can fail.
    fn open_sink(&self, config: &Config, sink: &SinkConfig) -> Result<Launch<P, E, F>, RunError> {
        match sink.kind {
            SinkKind::MqttJson => self.open_json_sink(config, sink),
            SinkKind::MqttSparkplug => self.open_sparkplug_sink(config, sink),
            SinkKind::HttpPush | SinkKind::InfluxDb => self.open_http_sink(config, sink),
            SinkKind::Postgres => self.open_postgres_sink(config, sink),
            SinkKind::Mssql => self.open_mssql_sink(config, sink),
            SinkKind::Kafka => self.open_kafka_sink(config, sink),
            SinkKind::File => self.open_file_sink(config, sink),
            SinkKind::Amqp => self.open_amqp_sink(config, sink),
            SinkKind::OpcUaServer => self.open_opcua_server_sink(config, sink),
        }
    }

    /// The Sparkplug B sink: its own queue, encoder and lifecycle (FR-S06). It reads the same
    /// input as every sink through an adapter that knows about devices.
    fn open_sparkplug_sink(
        &self,
        config: &Config,
        sink: &SinkConfig,
    ) -> Result<Launch<P, E, F>, RunError> {
        let setup = sparkplug_setup(
            config,
            sink,
            self.epoch,
            Some(self.status.sink_latency(sink.id.as_str())),
        )?;
        let link = sparkplug_link_settings(config, sink, &setup)?;
        let (publisher, events) = (self.connect)(&link)
            .map_err(|e| StartError::Other(format!("sink '{}': {e}", sink.id)))?;
        let (status_tx, status_rx) = watch::channel(SparkplugStatus::default());
        let queue = DiskQueue::open_dir(
            &queue_dir(&self.state_dir, sink),
            queue_config(sink),
            DiskOptions {
                fsync: queue_fsync(sink),
                ..DiskOptions::default()
            },
        )
        .map_err(|e| queue_error(sink, e))?;
        let model = Model::new(sparkplug_devices(config), connection_devices(config));
        let id = sink.id.to_string();
        let limits = (sink.queue.max_bytes, sink.queue.max_age.as_secs());
        Ok(Box::new(move |daemon, tx, rx| {
            let (sp_tx, sp_rx) = mpsc::channel::<SparkplugInput>(CHANNEL);
            let (keep_alive, sink_stop) = watch::channel(false);
            daemon
                .status
                .register_sparkplug_sink(&id, status_rx, limits);
            daemon.status.watch_sink(&id);
            let (stop, stop_rx) = watch::channel(false);
            let generation = daemon.next_generation;
            daemon.next_generation += 1;
            let exits = daemon.exits.clone();
            let name = id.clone();
            let join = tokio::spawn(async move {
                let feeder = feed(rx, sp_tx, stop_rx, model, keep_alive);
                let sink_task = run_sparkplug_sink(
                    setup, publisher, events, queue, sp_rx, sink_stop, status_tx,
                );
                let ((), result) = tokio::join!(feeder, sink_task);
                let _ = exits.send((name, generation, result.map_err(|e| e.to_string())));
            });
            daemon.sinks.insert(
                id,
                SinkHandle {
                    generation,
                    stop,
                    join,
                    tx,
                },
            );
        }))
    }

    fn open_json_sink(
        &self,
        config: &Config,
        sink: &SinkConfig,
    ) -> Result<Launch<P, E, F>, RunError> {
        let node = node_info(config, sink, self.epoch, self.started);
        let link = link_settings(config, sink, &node)?;
        let (publisher, events) = (self.connect)(&link)
            .map_err(|e| StartError::Other(format!("sink '{}': {e}", sink.id)))?;
        self.launch_json(config, sink, node, publisher, events)
    }

    /// HTTPS push: the JSON sink, its queue and its replay, over another transport (FR-S06).
    fn open_http_sink(
        &self,
        config: &Config,
        sink: &SinkConfig,
    ) -> Result<Launch<P, E, F>, RunError> {
        let node = node_info(config, sink, self.epoch, self.started);
        let (publisher, events) = heptgon_sink_http::connect(http_options(sink)?)
            .map_err(|e| StartError::Other(format!("sink '{}': {e}", sink.id)))?;
        self.launch_json(config, sink, node, publisher, events)
    }

    /// Rows in a database, with a queue and replay of its own (FR-S06).
    fn open_postgres_sink(
        &self,
        config: &Config,
        sink: &SinkConfig,
    ) -> Result<Launch<P, E, F>, RunError> {
        let node = node_info(config, sink, self.epoch, self.started);
        let (publisher, events) = heptgon_sink_postgres::connect(postgres_options(sink)?)
            .map_err(|e| StartError::Other(format!("sink '{}': {e}", sink.id)))?;
        self.launch_json(config, sink, node, publisher, events)
    }

    /// Rows in SQL Server, with a queue and replay of its own (FR-S06).
    fn open_mssql_sink(
        &self,
        config: &Config,
        sink: &SinkConfig,
    ) -> Result<Launch<P, E, F>, RunError> {
        let node = node_info(config, sink, self.epoch, self.started);
        let (publisher, events) = heptgon_sink_mssql::connect(mssql_options(sink)?)
            .map_err(|e| StartError::Other(format!("sink '{}': {e}", sink.id)))?;
        self.launch_json(config, sink, node, publisher, events)
    }

    /// CSV or Parquet files, with a queue and replay of its own (FR-S06).
    fn open_file_sink(
        &self,
        config: &Config,
        sink: &SinkConfig,
    ) -> Result<Launch<P, E, F>, RunError> {
        let node = node_info(config, sink, self.epoch, self.started);
        let (publisher, events) = heptgon_sink_file::connect(file_options(sink, &self.state_dir)?)
            .map_err(|e| StartError::Other(format!("sink '{}': {e}", sink.id)))?;
        self.launch_json(config, sink, node, publisher, events)
    }

    /// Messages to an AMQP exchange, with a queue and replay of its own (FR-S06).
    fn open_amqp_sink(
        &self,
        config: &Config,
        sink: &SinkConfig,
    ) -> Result<Launch<P, E, F>, RunError> {
        let node = node_info(config, sink, self.epoch, self.started);
        let (publisher, events) = heptgon_sink_amqp::connect(amqp_options(sink)?)
            .map_err(|e| StartError::Other(format!("sink '{}': {e}", sink.id)))?;
        self.launch_json(config, sink, node, publisher, events)
    }

    /// The read-only OPC UA server, with a queue of its own like every output (FR-S06).
    fn open_opcua_server_sink(
        &self,
        config: &Config,
        sink: &SinkConfig,
    ) -> Result<Launch<P, E, F>, RunError> {
        let node = node_info(config, sink, self.epoch, self.started);
        let options = opcua_server_options(sink, &self.state_dir)?;
        let (publisher, events) = heptgon_sink_opcua::connect(options)
            .map_err(|e| StartError::Other(format!("sink '{}': {e}", sink.id)))?;
        self.launch_json(config, sink, node, publisher, events)
    }

    /// Records of a Kafka topic, with a queue and replay of its own (FR-S06).
    fn open_kafka_sink(
        &self,
        config: &Config,
        sink: &SinkConfig,
    ) -> Result<Launch<P, E, F>, RunError> {
        let node = node_info(config, sink, self.epoch, self.started);
        let (publisher, events) = heptgon_sink_kafka::connect(kafka_options(sink)?)
            .map_err(|e| StartError::Other(format!("sink '{}': {e}", sink.id)))?;
        self.launch_json(config, sink, node, publisher, events)
    }

    fn launch_json<P2: Publisher, E2: Events>(
        &self,
        config: &Config,
        sink: &SinkConfig,
        node: NodeInfo,
        publisher: P2,
        events: E2,
    ) -> Result<Launch<P, E, F>, RunError> {
        let (status_tx, status_rx) = watch::channel(SinkStatus::default());
        let setup = sink_setup(
            config,
            sink,
            node,
            Some(self.status.sink_latency(sink.id.as_str())),
        );
        let queue = DiskQueue::open_dir(
            &queue_dir(&self.state_dir, sink),
            queue_config(sink),
            DiskOptions {
                fsync: queue_fsync(sink),
                ..DiskOptions::default()
            },
        )
        .map_err(|e| queue_error(sink, e))?;
        let id = sink.id.to_string();
        let limits = (sink.queue.max_bytes, sink.queue.max_age.as_secs());
        Ok(Box::new(move |daemon, tx, rx| {
            daemon.status.register_sink(&id, status_rx, limits);
            daemon.status.watch_sink(&id);
            let (stop, stop_rx) = watch::channel(false);
            let generation = daemon.next_generation;
            daemon.next_generation += 1;
            let exits = daemon.exits.clone();
            let name = id.clone();
            let join = tokio::spawn(async move {
                let result =
                    run_sink(setup, publisher, events, queue, rx, stop_rx, status_tx).await;
                let _ = exits.send((name, generation, result.map_err(|e| e.to_string())));
            });
            daemon.sinks.insert(
                id,
                SinkHandle {
                    generation,
                    stop,
                    join,
                    tx,
                },
            );
        }))
    }

    /// Stops a sink and waits until its final status is out and its queue is synced.
    async fn stop_sink(&mut self, id: &str) {
        if let Some(handle) = self.sinks.remove(id) {
            self.publish_fanout();
            let _ = handle.stop.send(true);
            let _ = handle.join.await;
        }
    }

    /// The client that watches the other gateway, on the broker of the first JSON sink.
    fn watch_standby(
        &self,
        standby: &StandbyConfig,
        active: watch::Sender<bool>,
    ) -> Result<JoinHandle<()>, RunError>
    where
        P: 'static,
        E: 'static,
    {
        let config = &self.config;
        let sink = config
            .sinks
            .iter()
            .find(|s| s.kind == SinkKind::MqttJson)
            .ok_or_else(|| RunError::Internal("a standby without a JSON sink".into()))?;
        let node = node_info(config, sink, self.epoch, self.started);
        let mut link = link_settings(config, sink, &node)?;
        link.client_id.push_str("-standby");
        // It only reads: no will, and nothing is ever published.
        link.will.topic.clear();
        let topic = config
            .namespace()
            .node_status_topic(&standby.of)
            .map_err(|e| RunError::Internal(e.to_string()))?;
        let (publisher, events) =
            (self.connect)(&link).map_err(|e| StartError::Other(format!("standby: {e}")))?;
        let after = standby.takeover_after;
        Ok(tokio::spawn(watch_active(
            publisher,
            events,
            topic,
            after,
            active,
            Compare {
                mine: self.shared.subscribe(),
                status: Arc::clone(&self.status),
                of: standby.of.to_string(),
            },
        )))
    }

    fn start_connection(&mut self, plan: ConnectionPlan) {
        // The outputs of the processors come in as readings too, after those of the connector.
        let (slots, outputs) = match self.mapper.lock() {
            Ok(mut m) => {
                let mut slots = m.register(&plan);
                let mut outputs = Vec::new();
                for p in &plan.processors {
                    outputs.push(slots.len());
                    slots.extend(p.outputs.iter().filter_map(|id| m.slot(id)));
                }
                (slots, outputs)
            }
            Err(_) => return,
        };
        let points = plan.specs.len() + plan.derived.len();
        let ConnectionPlan {
            id,
            specs,
            connector,
            schedule,
            interval,
            processors,
            ..
        } = plan;
        let conn_metrics = self.status.register_connection(id.as_str(), points);
        let (tx, mut rx) = mpsc::channel::<Event>(CHANNEL);
        let (stop, stop_rx) = watch::channel(false);
        let mut settings =
            crate::settings::connection_settings(&self.supervisor, &schedule, interval);
        settings.metrics = Some(Arc::clone(&conn_metrics.read));
        for (processor, first) in processors.into_iter().zip(outputs) {
            tokio::spawn(crate::processors::run(
                processor,
                first,
                id.clone(),
                Arc::clone(&self.mapper),
                Arc::clone(&self.status),
                tx.clone(),
                stop_rx.clone(),
            ));
        }
        let supervisor = tokio::spawn(supervise(
            connector,
            id.clone(),
            specs,
            settings,
            tx,
            stop_rx,
        ));
        let mapper = Arc::clone(&self.mapper);
        let mut sinks_rx = self.fanout.subscribe();
        let status = Arc::clone(&self.status);
        let status_id = id.clone();
        let max_source_offset = self.config.node.time.max_source_offset_s as f64;
        let muted = Arc::new(AtomicBool::new(false));
        let mute = Arc::clone(&muted);
        let forwarder = tokio::spawn(async move {
            let mut source_clock = SourceClock::default();
            while let Some(event) = rx.recv().await {
                // Alarms of the limits that this reading passed.
                let mut raised = Vec::new();
                let input = match event {
                    Event::State(change) => {
                        tracing::info!(
                            connection = %change.connection,
                            state = %change.state,
                            error_code = change.error_code,
                            "connection state"
                        );
                        status.connection_changed(&change);
                        if let Ok(mut m) = mapper.lock() {
                            let up = matches!(
                                change.state,
                                ConnectionState::Online | ConnectionState::Degraded
                            );
                            m.set_online(&change.connection, up, Instant::now());
                        }
                        Some(Input::Connection(change))
                    }
                    Event::Alarm(report) => {
                        status.alarm(&report);
                        Some(Input::Alarm(report))
                    }
                    Event::Reading(r) => {
                        if mute.load(Ordering::Relaxed) {
                            continue;
                        }
                        let Some(&slot) = slots.get(r.index) else {
                            continue;
                        };
                        if let Some(source) = r.reading.source_ts
                            && r.reading.quality == Quality::Good
                            && let Some(offset) = source_clock.observe(
                                r.index,
                                source.unix_nanos(),
                                r.edge_ts.unix_nanos(),
                            )
                        {
                            status.source_offset(status_id.as_str(), offset, max_source_offset);
                        }
                        let mapped = match mapper.lock() {
                            Ok(mut m) => {
                                let mapped = m.map(slot, r.reading, r.edge_ts, Instant::now());
                                raised = m.take_alarms();
                                mapped
                            }
                            Err(_) => return,
                        };
                        match mapped {
                            Ok(Some(sample)) => {
                                match sample.quality() {
                                    Quality::Good => conn_metrics.good.inc(),
                                    Quality::Uncertain => conn_metrics.uncertain.inc(),
                                    Quality::Bad => conn_metrics.bad.inc(),
                                }
                                Some(Input::Sample(sample))
                            }
                            // A transform suppressed it (deadband): nothing to publish.
                            Ok(None) => None,
                            Err(e) => {
                                tracing::error!(error = %e, "dropping a reading");
                                None
                            }
                        }
                    }
                };
                let mut inputs: Vec<Input> = input.into_iter().collect();
                for report in raised {
                    status.alarm(&report);
                    inputs.push(Input::Alarm(Box::new(report)));
                }
                let targets = sinks_rx.borrow_and_update().clone();
                // Every input to every sink, in order.
                let pairs: Vec<_> = inputs
                    .iter()
                    .flat_map(|input| targets.iter().map(|tx| (input.clone(), tx)))
                    .collect();
                for (input, tx) in pairs {
                    // A sink that is stopping closes its channel; that is not an error here.
                    // One stuck sink must not stop the others and the connectors (sink isolation).
                    if tokio::time::timeout(Duration::from_secs(2), tx.send(input))
                        .await
                        .is_err()
                    {
                        tracing::warn!(
                            "a sink did not take its input for 2 s; the input is dropped for it"
                        );
                    }
                }
            }
        });
        self.conns.insert(
            id.to_string(),
            ConnHandle {
                stop,
                supervisor,
                forwarder,
                muted,
            },
        );
    }

    /// Stops a connection and waits until its `stopped` state reached the sinks.
    async fn stop_connection(&mut self, id: &str) {
        if let Some(handle) = self.conns.remove(id) {
            let _ = handle.stop.send(true);
            let _ = handle.supervisor.await;
            let _ = handle.forwarder.await;
        }
    }

    /// Starts every connection of the running config.
    fn take_over(&mut self) {
        self.standing_by = false;
        match build_plan(&self.config) {
            Ok(plan) => {
                for p in plan {
                    self.start_connection(p);
                }
            }
            Err(e) => tracing::error!(error = %e, "the connections cannot be started"),
        }
    }

    /// Stops every connection without a bad or stale value after it: those would replace the
    /// values of the gateway that reads again.
    async fn stand_by(&mut self) {
        self.standing_by = true;
        let ids: Vec<String> = self.conns.keys().cloned().collect();
        for id in &ids {
            if let Some(handle) = self.conns.get(id) {
                handle.muted.store(true, Ordering::Relaxed);
            }
        }
        for c in &self.config.connections {
            if let Ok(mut m) = self.mapper.lock() {
                m.unregister(&c.id);
            }
        }
        for id in ids {
            self.stop_connection(&id).await;
        }
    }

    /// Sends the same input to every running sink.
    async fn broadcast(&self, input: Input) {
        let targets = self.fanout.borrow().clone();
        for tx in targets.iter() {
            let _ = tx.send(input.clone()).await;
        }
    }

    /// Starts the added sinks and replaces the changed ones: all of them, or none. Nothing of
    /// the new config runs, and so nothing is sent for it, until every one is set up.
    async fn replace_sinks(
        &mut self,
        old: &Config,
        new: &Config,
        changes: &Diff,
    ) -> Result<(), ApiError> {
        // Input waits in a new channel for the new sink, or for the old one again: the fan-out
        // points at it before the old sink stops, so nothing is lost and `seq` has no gap.
        let mut waiting = HashMap::new();
        let mut stopping = Vec::new();
        for id in &changes.sinks.changed {
            waiting.insert(id.clone(), mpsc::channel::<Input>(CHANNEL));
            stopping.extend(self.sinks.remove(id));
        }
        self.publish_fanout_with(waiting.values().map(|(tx, _)| tx.clone()).collect());
        for sink in &stopping {
            let _ = sink.stop.send(true);
        }
        for sink in stopping {
            let _ = sink.join.await;
        }

        let mut opened = Vec::new();
        // Queue directories that were not there, to remove if this is undone.
        let mut created = Vec::new();
        let mut failed = None;
        for id in changes.sinks.changed.iter().chain(&changes.sinks.added) {
            let Some(cfg) = new.sinks.iter().find(|s| s.id.as_str() == id) else {
                continue;
            };
            let dir = queue_dir(&self.state_dir, cfg);
            if !dir.try_exists().unwrap_or(true) {
                created.push(dir);
            }
            match self.open_sink(new, cfg) {
                Ok(launch) => opened.push((id.clone(), launch)),
                Err(e) => {
                    failed = Some(format!("sink '{id}' did not start: {e}"));
                    break;
                }
            }
        }

        if failed.is_some() {
            // Closes the queues, so that they can be opened again.
            opened.clear();
            for dir in created {
                let _ = std::fs::remove_dir_all(dir);
            }
            for id in &changes.sinks.added {
                self.status.unregister_sink(id);
            }
            for cfg in &old.sinks {
                let id = cfg.id.to_string();
                if !waiting.contains_key(&id) {
                    continue;
                }
                match self.open_sink(old, cfg) {
                    Ok(launch) => opened.push((id, launch)),
                    Err(e) => {
                        tracing::error!(sink = %id, error = %e, "the old sink did not start again");
                    }
                }
            }
        }
        for (id, launch) in opened {
            let (tx, rx) = waiting
                .remove(&id)
                .unwrap_or_else(|| mpsc::channel::<Input>(CHANNEL));
            launch(self, tx, rx);
        }
        self.publish_fanout();
        // Every old sink that is not running, also one that an earlier reload lost.
        let lost: Vec<String> = old
            .sinks
            .iter()
            .map(|s| s.id.to_string())
            .filter(|id| !self.sinks.contains_key(id))
            .collect();
        match failed {
            None => Ok(()),
            Some(why) if lost.is_empty() => Err(ApiError::new(
                500,
                "reload_undone",
                format!("{why}; nothing was changed"),
            )),
            Some(why) => Err(ApiError::new(
                500,
                "internal",
                format!(
                    "{why}; the previous settings of {} were NOT restored: restart heptgond",
                    lost.join(", ")
                ),
            )),
        }
    }

    /// Applies a reload (ADR-0011). Everything that can be checked is checked before anything
    /// is touched; the old config keeps running if a check fails.
    async fn reload(&mut self, control: &mut Control) -> Result<ReloadResult, ApiError> {
        let fail = |status: &DaemonStatus, e: ApiError| {
            status.reload_failed.inc();
            e
        };
        let bytes = read_config_file(&control.config_path).map_err(|e| {
            fail(
                &self.status,
                ApiError::new(
                    422,
                    "reload_invalid",
                    format!("cannot read the config file: {}", e.kind()),
                ),
            )
        })?;
        let after = sha256_hex(&bytes);
        let before = control.initial_hash.clone();
        let Prepared {
            config: new,
            changes,
            mut plan,
        } = prepare_reload(
            &self.config,
            &bytes,
            &self.state_dir,
            self.epoch,
            self.started,
        )
        .map_err(|e| fail(&self.status, e))?;
        let Lists {
            added,
            removed,
            restarted,
            unchanged,
        } = changes.lists();
        let mut result = ReloadResult {
            result: if changes.is_empty() {
                "unchanged"
            } else {
                "applied"
            }
            .to_owned(),
            added,
            removed,
            restarted,
            unchanged,
            config_sha256_before: Some(before.clone()),
            config_sha256_after: Some(after.clone()),
        };
        if changes.is_empty() {
            control.initial_hash = after;
            self.status.reload_ok.inc();
            return Ok(result);
        }

        let new = Arc::new(new);
        let old_config = Arc::clone(&self.config);
        // Sinks first: only they can fail, and nothing else was touched then.
        self.replace_sinks(&old_config, &new, &changes)
            .await
            .map_err(|e| fail(&self.status, e))?;
        // 2. Added connections.
        if self.standing_by {
            plan.clear();
        }
        for id in &changes.connections.added {
            if let Some(p) = plan.remove(id) {
                self.start_connection(p);
            }
        }
        // 3. Changed connections: stop, start with the new settings. Points keep their seq.
        for id in &changes.connections.changed {
            if let Some(p) = plan.remove(id) {
                self.stop_connection(id).await;
                self.start_connection(p);
            }
        }
        // 4. Removed connections, then removed sinks.
        for id in &changes.connections.removed {
            self.stop_connection(id).await;
            self.status.unregister_connection(id);
        }
        for id in &changes.sinks.removed {
            self.stop_sink(id).await;
            self.status.unregister_sink(id);
        }

        // Tell the sinks that kept running which points and connections changed (meta).
        let shared = crate::shared::shared_config(&new);
        let _ = self.shared.send_if_modified(|old| {
            let changed = *old != shared;
            old.clone_from(&shared);
            changed
        });
        let mut update = Update {
            shared: Some(shared),
            ..Update::default()
        };
        let touched: Vec<&ConnectionConfig> = new
            .connections
            .iter()
            .filter(|c| {
                let id = c.id.to_string();
                changes.connections.added.contains(&id) || changes.connections.changed.contains(&id)
            })
            .collect();
        for c in &touched {
            update.points.extend(connection_metas(c));
            update.connections.push(ConnectionInfo {
                id: c.id.clone(),
                asset: c.asset.clone(),
            });
        }
        let new_points: std::collections::HashSet<_> = new
            .connections
            .iter()
            .flat_map(|c| c.points.iter().map(|p| c.point_id(p)))
            .collect();
        for c in &old_config.connections {
            let id = c.id.to_string();
            if changes.connections.removed.contains(&id)
                || changes.connections.changed.contains(&id)
            {
                update.removed_points.extend(
                    c.points
                        .iter()
                        .map(|p| c.point_id(p))
                        .filter(|p| !new_points.contains(p)),
                );
            }
            if changes.connections.removed.contains(&id) {
                update.removed_connections.push(c.id.clone());
            }
        }
        // Sinks that were started above already have the new lists in their setup; the update
        // is idempotent for them, so it goes to everyone.
        self.config = Arc::clone(&new);
        let warnings = new.replay_warnings().into_iter();
        for warning in warnings.chain(new.plaintext_password_warnings()) {
            tracing::warn!("{warning}");
        }
        self.broadcast(Input::Update(update)).await;

        (control.applied)(Arc::clone(&new));
        control.initial_hash = after;
        self.status.reload_ok.inc();
        result.result = "applied".to_owned();
        Ok(result)
    }
}

fn read_config_file(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(heptgon_config::MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > heptgon_config::MAX_CONFIG_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "config file too large",
        ));
    }
    Ok(bytes)
}

async fn stopped(rx: &mut watch::Receiver<bool>) {
    // A `true` value and a dropped sender both mean: stop.
    let _ = rx.wait_for(|stop| *stop).await;
}

/// Waits until every sink can take one more input. A sink that stops draining holds this for
/// good; a stopped one does not.
async fn make_room(targets: &[mpsc::Sender<Input>]) {
    for tx in targets {
        let _ = tx.reserve().await;
    }
}

/// Runs the daemon until `shutdown` turns `true`.
///
/// `connect` creates the MQTT client for a sink. The real one is
/// `heptgon_sink_json::client::connect`; tests pass a scripted one.
pub(crate) async fn run<P, E, F>(input: RunInput, connect: F) -> Result<(), RunError>
where
    P: Publisher,
    E: Events,
    F: Fn(&LinkSettings) -> Result<(P, E), LinkError>,
{
    let RunInput {
        config,
        shutdown,
        status,
        supervisor,
        mapper,
        plan,
        state_dir,
        control,
    } = input;
    let epoch = mapper
        .lock()
        .map_err(|_| RunError::Internal("state poisoned".into()))?
        .sequencer()
        .epoch();
    let (fanout, _) = watch::channel(Arc::new(Vec::new()));
    let (exits, mut exits_rx) = mpsc::unbounded_channel::<SinkExit>();
    let config = Arc::new(config);
    let mut daemon = Daemon::<P, E, F> {
        connect,
        status: Arc::clone(&status),
        supervisor,
        mapper,
        state_dir,
        epoch,
        started: status.started,
        config: Arc::clone(&config),
        fanout,
        sinks: HashMap::new(),
        conns: HashMap::new(),
        standing_by: config.node.standby.is_some(),
        shared: watch::channel(crate::shared::shared_config(&config)).0,
        next_generation: 0,
        exits,
        _types: std::marker::PhantomData,
    };

    status.event("started", config.node.id.as_str(), None, None);
    for sink in &config.sinks {
        daemon.start_sink(&config, sink)?;
    }
    let mut plans: HashMap<String, ConnectionPlan> =
        plan.into_iter().map(|p| (p.id.to_string(), p)).collect();
    for cfg in &config.connections {
        if daemon.standing_by {
            if let Ok(mut m) = daemon.mapper.lock() {
                m.unregister(&cfg.id);
            }
        } else if let Some(p) = plans.remove(cfg.id.as_str()) {
            daemon.start_connection(p);
        }
    }
    let (active_tx, mut active_rx) = watch::channel(false);
    let watcher = match &config.node.standby {
        Some(standby) => Some(daemon.watch_standby(standby, active_tx)?),
        None => None,
    };

    // Heartbeat and stale samples come from a timer, not from a reading.
    // Each round of it that gets through is one beat for the watchdog (FR-R07).
    let beats = Arc::new(AtomicU64::new(0));
    let (tick_stop, mut tick_stop_rx) = watch::channel(false);
    let ticker = {
        let mapper = Arc::clone(&daemon.mapper);
        let mut sinks_rx = daemon.fanout.subscribe();
        let beats = Arc::clone(&beats);
        let status = Arc::clone(&daemon.status);
        let now = UtcTime::now().unix_nanos();
        if !plausible(now) {
            status.clock_unset();
        }
        let mut clock = ClockWatch::new(now, Instant::now());
        tokio::spawn(async move {
            let mut timer = tokio::time::interval(TICK);
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    () = stopped(&mut tick_stop_rx) => return,
                    _ = timer.tick() => {}
                }
                if let Some(step) = clock.observe(UtcTime::now().unix_nanos(), Instant::now()) {
                    status.clock_step(step);
                }
                let (due, raised) = match mapper.lock() {
                    Ok(mut m) => (m.tick(Instant::now(), UtcTime::now()), m.take_alarms()),
                    Err(_) => return,
                };
                for report in raised {
                    status.alarm(&report);
                    let targets = sinks_rx.borrow_and_update().clone();
                    for tx in targets.iter() {
                        let _ = tx.send(Input::Alarm(Box::new(report.clone()))).await;
                    }
                }
                match due {
                    Ok(samples) => {
                        let targets = sinks_rx.borrow_and_update().clone();
                        for sample in samples {
                            for tx in targets.iter() {
                                let _ = tx.send(Input::Sample(sample.clone())).await;
                            }
                        }
                    }
                    Err(e) => tracing::error!(error = %e, "dropping a heartbeat"),
                }
                let targets = sinks_rx.borrow_and_update().clone();
                make_room(&targets).await;
                beats.fetch_add(1, Ordering::Relaxed);
            }
        })
    };

    if let Some(server) = config.node.time.ntp_server.clone() {
        let status = Arc::clone(&daemon.status);
        let max = config.node.time.max_offset_ms as f64 / 1000.0;
        let every = Duration::from_secs(config.node.time.interval_s);
        let mut stop = tick_stop.subscribe();
        tokio::spawn(async move {
            let mut timer = tokio::time::interval(every);
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    () = stopped(&mut stop) => return,
                    _ = timer.tick() => {}
                }
                match ntp_offset(&server).await {
                    Ok(seconds) => status.ntp_answered(seconds, max),
                    Err(e) => status.ntp_failed(&e),
                }
            }
        });
    }

    tracing::info!(
        node = %config.node.id,
        epoch = %epoch,
        connections = config.connections.len(),
        sinks = config.sinks.len(),
        "heptgond running"
    );
    let notifier = Arc::new(Notifier::from_env());
    notifier.send("READY=1");
    let pings = watchdog_interval(
        std::env::var_os("WATCHDOG_USEC").as_deref(),
        std::env::var_os("WATCHDOG_PID").as_deref(),
        std::process::id(),
    )
    .map(|every| tokio::spawn(watchdog(Arc::clone(&notifier), every, beats)));

    // Wait for a stop request, a sink failure, or reload requests.
    let mut stop = shutdown;
    let mut control = control;
    let mut failure: Option<RunError> = None;
    loop {
        let request = async {
            match control.as_mut() {
                Some(c) => c.requests.recv().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = stopped(&mut stop) => break,
            Ok(()) = active_rx.changed() => {
                if *active_rx.borrow_and_update() {
                    tracing::warn!("the active gateway is away: reading the devices");
                    daemon.take_over();
                } else {
                    tracing::warn!("the active gateway is back: standing by");
                    daemon.stand_by().await;
                }
            }
            Some((id, generation, result)) = exits_rx.recv() => {
                // Only a sink that is still the current one failing is a problem; a sink that
                // was stopped for a reload reports here too and is ignored.
                if daemon.sinks.get(&id).is_some_and(|h| h.generation == generation) {
                    failure = Some(match result {
                        Err(reason) => RunError::Sink { sink: id, reason },
                        Ok(()) => RunError::Internal(format!("sink '{id}' stopped unexpectedly")),
                    });
                    break;
                }
            }
            Some(req) = request => {
                let Some(ctl) = control.as_mut() else { continue };
                let outcome = daemon.reload(ctl).await;
                tracing::info!(
                    target: "audit",
                    actor = %req.actor,
                    action = "reload",
                    result = match &outcome {
                        Ok(r) => r.result.as_str(),
                        Err(e) => e.code,
                    },
                    config_sha256_before = outcome.as_ref().ok().and_then(|r| r.config_sha256_before.as_deref()),
                    config_sha256_after = outcome.as_ref().ok().and_then(|r| r.config_sha256_after.as_deref()),
                    "audit"
                );
                let (state, code) = match &outcome {
                    Ok(r) if r.result == "applied" => (Some("applied"), None),
                    Ok(_) => (None, None),
                    Err(e) => (Some("failed"), Some(e.code)),
                };
                if state.is_some() {
                    status.event("reload", daemon.config.node.id.as_str(), state, code);
                }
                let _ = req.reply.send(outcome);
            }
        }
    }

    tracing::info!("stopping");
    notifier.send("STOPPING=1");
    if let Some(pings) = pings {
        pings.abort();
    }
    if let Some(watcher) = watcher {
        watcher.abort();
    }
    // Connections first, so the sinks still flush the final states.
    let ids: Vec<String> = daemon.conns.keys().cloned().collect();
    for id in ids {
        daemon.stop_connection(&id).await;
    }
    let _ = tick_stop.send(true);
    let _ = ticker.await;
    let ids: Vec<String> = daemon.sinks.keys().cloned().collect();
    for id in &ids {
        if let Some(handle) = daemon.sinks.get(id) {
            let _ = handle.stop.send(true);
        }
    }
    for id in &ids {
        if let Some(handle) = daemon.sinks.remove(id) {
            let _ = handle.join.await;
        }
    }
    // Late exit reports of sinks that failed while stopping.
    while let Ok((id, _, result)) = exits_rx.try_recv() {
        if let Err(reason) = result
            && failure.is_none()
        {
            failure = Some(RunError::Sink { sink: id, reason });
        }
    }
    tracing::info!("stopped");
    failure.map_or(Ok(()), Err)
}

/// Builds the connectors and the mapper from a validated config.
pub(crate) fn prepare(config: &Config) -> Result<(Mapper, Vec<ConnectionPlan>), RunError> {
    let plan = build_plan(config)?;
    let mapper = Mapper::new(&plan).map_err(|e| RunError::Internal(e.to_string()))?;
    Ok((mapper, plan))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use std::os::unix::fs::PermissionsExt as _;

    use heptgon_api::StatusSource as _;
    use heptgon_sink_json::client::LinkEvent;
    use heptgon_sink_json::message::Message;
    use serde_json::Value as Json;
    use tokio::sync::oneshot;

    use super::*;
    use crate::control::Backend;

    #[derive(Clone, Default)]
    struct MockPublisher {
        sent: Arc<Mutex<Vec<Message>>>,
        disconnected: Arc<Mutex<bool>>,
        /// Acknowledges tracked publishes, like a broker that answers every PUBLISH.
        acks: Arc<Mutex<Option<mpsc::UnboundedSender<LinkEvent>>>>,
    }

    impl Publisher for MockPublisher {
        async fn publish(&self, m: &Message) -> Result<(), LinkError> {
            self.sent.lock().unwrap().push(m.clone());
            Ok(())
        }
        async fn publish_tracked(&self, m: &Message, token: u64) -> Result<(), LinkError> {
            self.sent.lock().unwrap().push(m.clone());
            if let Some(tx) = self.acks.lock().unwrap().as_ref() {
                let _ = tx.send(LinkEvent::Delivered { token });
            }
            Ok(())
        }
        async fn disconnect(&self) -> Result<(), LinkError> {
            *self.disconnected.lock().unwrap() = true;
            Ok(())
        }
    }

    struct MockEvents(mpsc::UnboundedReceiver<LinkEvent>);

    impl Events for MockEvents {
        async fn next(&mut self) -> LinkEvent {
            match self.0.recv().await {
                Some(e) => e,
                None => std::future::pending().await,
            }
        }
    }

    const YAML: &str = "\
node: { id: edge-01, enterprise: example, site: demo, hierarchy: [line, asset] }
sinks:
  - { id: json-uns, type: mqtt-json, url: 'mqtt://broker.test:1883', allow_password_without_tls: true, qos: 1, queue: { overflow: drop_oldest } }
connections:
  - id: sim01
    connector: sim
    asset: line1/press01
    interval_ms: 100
    points:
      - { path: speed, address: 'ramp:min=0,max=10,period_s=1', type: float64, unit: rpm }
      - { path: broken, address: 'sine:fault=bad', type: float64 }
      - { path: nan, address: 'sine:fault=nan', type: float64 }
";

    fn schema_for(topic: &str) -> &'static str {
        if topic.contains("/connections/") {
            "connection-status"
        } else if topic.contains("/_heptgon/") {
            "node-status"
        } else if topic.contains("/data/") {
            "data"
        } else if topic.contains("/meta/") {
            "meta"
        } else if topic.ends_with("/event/alarm") {
            "alarm-event"
        } else {
            "event"
        }
    }

    fn validate(m: &Message) {
        let name = schema_for(&m.topic);
        let path = format!(
            "{}/../../schemas/json-uns/v1/{name}.schema.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let schema: Json = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let doc: Json = serde_json::from_slice(&m.payload).unwrap();
        let v = jsonschema::validator_for(&schema).unwrap();
        let errors: Vec<String> = v.iter_errors(&doc).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "{} ({name}): {errors:?}", m.topic);
    }

    struct Outcome {
        sent: Vec<Message>,
        disconnected: bool,
        result: Result<(), RunError>,
        epoch: String,
    }

    fn scratch_dir() -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        std::env::temp_dir().join(format!(
            "heptgond-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ))
    }

    async fn run_for(yaml: &str, seconds: u64) -> Outcome {
        run_in(yaml, seconds, scratch_dir(), true).await
    }

    /// Runs the daemon on `state_dir`. With `ack` false the scripted broker never
    /// acknowledges, so everything published stays in the queue.
    async fn run_in(yaml: &str, seconds: u64, state_dir: PathBuf, ack: bool) -> Outcome {
        let config = Config::parse(yaml).unwrap();
        let (mapper, plan) = prepare(&config).unwrap();
        let epoch = mapper.sequencer().epoch().to_string();
        let status = Arc::new(DaemonStatus::new("edge-01".into(), epoch.clone()));
        let publisher = MockPublisher::default();
        let sent = Arc::clone(&publisher.sent);
        let disconnected = Arc::clone(&publisher.disconnected);
        let (link, link_rx) = mpsc::unbounded_channel();
        if ack {
            *publisher.acks.lock().unwrap() = Some(link.clone());
        }
        link.send(LinkEvent::Connected {
            session_present: false,
        })
        .unwrap();
        let link_rx = Mutex::new(Some(link_rx));
        let (stop_tx, stop_rx) = watch::channel(false);
        let task = tokio::spawn(run(
            RunInput {
                config,
                shutdown: stop_rx,
                status,
                supervisor: Settings::default(),
                mapper: Arc::new(Mutex::new(mapper)),
                plan,
                state_dir,
                control: None,
            },
            move |_: &LinkSettings| {
                let rx = link_rx.lock().unwrap().take().unwrap();
                Ok((publisher.clone(), MockEvents(rx)))
            },
        ));
        tokio::time::sleep(Duration::from_secs(seconds)).await;
        stop_tx.send(true).unwrap();
        let result = task.await.unwrap();
        drop(link);
        let sent = sent.lock().unwrap().clone();
        let disconnected = *disconnected.lock().unwrap();
        Outcome {
            sent,
            disconnected,
            result,
            epoch,
        }
    }

    fn doc(m: &Message) -> Json {
        serde_json::from_slice(&m.payload).unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_sink_channel_holds_the_beat_until_there_is_room() {
        let (tx, mut rx) = mpsc::channel::<Input>(1);
        let targets = [tx.clone()];
        make_room(&targets).await;
        let permit = tx.reserve_owned().await.unwrap();
        let waits = tokio::time::timeout(Duration::from_secs(1), make_room(&targets)).await;
        assert!(waits.is_err(), "the channel is full");
        drop(permit);
        make_room(&targets).await;
        rx.close();
        make_room(&targets).await;
    }

    #[tokio::test(start_paused = true)]
    async fn end_to_end_with_a_scripted_broker() {
        let out = run_for(YAML, 3).await;
        assert!(out.result.is_ok(), "{:?}", out.result.err());
        out.sent.iter().for_each(validate);

        // Order: node status first, every meta before the first data message.
        assert!(out.sent[0].topic.ends_with("/_heptgon/edge-01/status"));
        let first_data = out
            .sent
            .iter()
            .position(|m| m.topic.contains("/data/"))
            .unwrap();
        let last_meta = out
            .sent
            .iter()
            .rposition(|m| m.topic.contains("/meta/"))
            .unwrap();
        assert!(last_meta < first_data, "meta must arrive before data");
        let metas: Vec<_> = out
            .sent
            .iter()
            .filter(|m| m.topic.contains("/meta/"))
            .collect();
        assert_eq!(metas.len(), 3);

        // Topics follow the hierarchy.
        let data: Vec<&Message> = out
            .sent
            .iter()
            .filter(|m| m.topic.contains("/data/"))
            .collect();
        assert!(
            data.iter()
                .all(|m| m.topic.starts_with("example/demo/line1/press01/data/"))
        );

        // seq increases by one per point within one epoch, and the epoch matches the status.
        let speed: Vec<Json> = data
            .iter()
            .filter(|m| m.topic.ends_with("/data/speed"))
            .map(|m| doc(m))
            .collect();
        assert!(speed.len() >= 20, "{} samples", speed.len());
        for (i, d) in speed.iter().enumerate() {
            assert_eq!(d["seq"], i as u64 + 1, "gap in seq at {i}");
            assert_eq!(d["ep"], out.epoch.as_str());
            assert_eq!(d["q"], "good");
        }
        // Faults: bad has a null value, NaN is uncertain with the string "NaN".
        let broken = doc(data
            .iter()
            .find(|m| m.topic.ends_with("/data/broken"))
            .unwrap());
        assert_eq!(
            (broken["q"].as_str(), broken["qr"].as_str()),
            (Some("bad"), Some("simulated_fault"))
        );
        assert!(broken["v"].is_null());
        let nan = doc(data
            .iter()
            .find(|m| m.topic.ends_with("/data/nan"))
            .unwrap());
        assert_eq!(
            (nan["q"].as_str(), nan["qr"].as_str(), nan["v"].as_str()),
            (Some("uncertain"), Some("non_finite"), Some("NaN"))
        );

        // Connection status went connecting -> online -> stopped.
        let states: Vec<String> = out
            .sent
            .iter()
            .filter(|m| m.topic.ends_with("/connections/sim01/status"))
            .map(|m| doc(m)["state"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(states, ["connecting", "online", "stopped"]);

        // Graceful stop: the last message is the explicit offline status, then a clean disconnect.
        let last = out.sent.last().unwrap();
        assert!(last.topic.ends_with("/_heptgon/edge-01/status"));
        assert_eq!(
            (
                doc(last)["online"].clone(),
                doc(last)["reason"].as_str().map(str::to_owned)
            ),
            (Json::Bool(false), Some("shutdown".to_owned()))
        );
        assert!(out.disconnected);
    }

    #[tokio::test(start_paused = true)]
    async fn source_timestamps_follow_the_sim_option() {
        let with = run_for(YAML, 1).await;
        let d = with
            .sent
            .iter()
            .find(|m| m.topic.ends_with("/data/speed"))
            .map(doc)
            .unwrap();
        assert_eq!(d["tsrc"], "source");
        let off = YAML.replace(
            "    interval_ms: 100\n",
            "    interval_ms: 100\n    sim: { source_timestamps: false }\n",
        );
        let without = run_for(&off, 1).await;
        let d = without
            .sent
            .iter()
            .find(|m| m.topic.ends_with("/data/speed"))
            .map(doc)
            .unwrap();
        assert_eq!(
            (d["tsrc"].as_str(), d["ts"].clone()),
            (Some("edge"), d["ets"].clone())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_disconnecting_source_makes_every_point_bad_once() {
        let flaky = YAML.replace(
            "    interval_ms: 100\n",
            "    interval_ms: 100\n    sim: { disconnect_every_s: 8, disconnect_for_s: 2 }\n",
        );
        // The window is active in [6 s, 8 s) and [14 s, 16 s). Reconnect backoff (1 s, 2 s, with
        // jitter) ends the outage by about 10 s. Stopping at 12 s leaves margin on both sides, so
        // a slow machine sees exactly one outage and its recovery.
        let out = run_for(&flaky, 12).await;
        out.sent.iter().for_each(validate);
        let speed: Vec<Json> = out
            .sent
            .iter()
            .filter(|m| m.topic.ends_with("/data/speed"))
            .map(doc)
            .collect();
        let bad: Vec<&Json> = speed.iter().filter(|d| d["q"] == "bad").collect();
        assert_eq!(bad.len(), 1, "exactly one bad sample per disconnect");
        assert_eq!(bad[0]["qr"], "comm_failure");
        assert!(bad[0]["v"].is_null());
        // After recovery, good samples continue with the next seq: no gap, no stale value.
        let seqs: Vec<u64> = speed.iter().map(|d| d["seq"].as_u64().unwrap()).collect();
        assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "{seqs:?}");
        assert_eq!(speed.last().unwrap()["q"], "good");
    }

    #[tokio::test]
    async fn an_unset_secret_is_a_start_error_with_exit_code_2() {
        let yaml = YAML.replace(
            "qos: 1, queue",
            "qos: 1, username: u, password: '${env:HEPTGON_TEST_SURELY_UNSET}', queue",
        );
        let config = Config::parse(&yaml).unwrap();
        let (mapper, plan) = prepare(&config).unwrap();
        let status = Arc::new(DaemonStatus::new("n".into(), "e".into()));
        let (_tx, rx) = watch::channel(false);
        let err = run(
            RunInput {
                config,
                shutdown: rx,
                status,
                supervisor: Settings::default(),
                mapper: Arc::new(Mutex::new(mapper)),
                plan,
                state_dir: scratch_dir(),
                control: None,
            },
            |_: &LinkSettings| -> Result<(MockPublisher, MockEvents), LinkError> {
                Err(LinkError::Closed)
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
        let text = err.to_string();
        assert!(
            text.contains("HEPTGON_TEST_SURELY_UNSET") && text.contains("json-uns"),
            "{text}"
        );
    }

    #[test]
    fn a_wrong_sim_address_is_a_start_error_with_exit_code_2() {
        let config =
            Config::parse(&YAML.replace("ramp:min=0,max=10,period_s=1", "wobble")).unwrap();
        let err = prepare(&config).map(|_| ()).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("unknown signal 'wobble'"), "{err}");
    }

    #[tokio::test(start_paused = true)]
    async fn unacknowledged_records_survive_a_restart_and_come_back_as_replay() {
        let dir = scratch_dir();
        let first = run_in(YAML, 2, dir.clone(), false).await;
        assert!(first.result.is_ok());
        let live_first = first
            .sent
            .iter()
            .filter(|m| m.topic.contains("/data/speed"))
            .count();
        assert!(live_first >= 5, "{live_first}");

        // A new process: a new epoch and a broker that acknowledges everything.
        let second = run_in(YAML, 2, dir, true).await;
        assert!(second.result.is_ok());
        assert_ne!(first.epoch, second.epoch);
        second.sent.iter().for_each(validate);
        let speed: Vec<(bool, Json)> = second
            .sent
            .iter()
            .filter(|m| m.topic.ends_with("/data/speed"))
            .map(|m| (m.retain, doc(m)))
            .collect();
        let replayed: Vec<_> = speed.iter().filter(|(_, d)| d["replay"] == true).collect();
        assert!(!replayed.is_empty(), "the old records are delivered again");
        assert!(
            replayed
                .iter()
                .all(|(retain, d)| { !retain && d["ep"].as_str() == Some(first.epoch.as_str()) })
        );
        // The first message after the backlog restores retained state with replay:false.
        let last_old = speed
            .iter()
            .rposition(|(_, d)| d["ep"].as_str() == Some(first.epoch.as_str()))
            .unwrap();
        assert!(
            speed[last_old + 1..]
                .iter()
                .any(|(retain, d)| *retain && d["replay"] == false),
            "retained state follows the replay"
        );
        // Live data of the new run is never flagged.
        assert!(
            speed
                .iter()
                .filter(|(_, d)| d["ep"].as_str() == Some(second.epoch.as_str()))
                .all(|(_, d)| d["replay"] == false)
        );
        // Within one point, seq never goes backwards inside an epoch.
        for epoch in [&first.epoch, &second.epoch] {
            let seqs: Vec<u64> = speed
                .iter()
                .filter(|(_, d)| d["ep"].as_str() == Some(epoch.as_str()) && d["replay"] == false)
                .map(|(_, d)| d["seq"].as_u64().unwrap())
                .collect();
            assert!(seqs.windows(2).all(|w| w[1] > w[0]), "{seqs:?}");
        }
    }

    /// The events as `kind target state code`.
    fn logged(status: &DaemonStatus) -> Vec<String> {
        status
            .events(0)
            .events
            .into_iter()
            .map(|e| {
                [Some(e.kind), Some(e.target), e.state, e.code]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn events_carry_no_secret() {
        let dir = scratch_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let secret = dir.join("password");
        std::fs::write(&secret, "hunter2-secret").unwrap();
        let owner_only = std::os::unix::fs::PermissionsExt::from_mode(0o600);
        std::fs::set_permissions(&secret, owner_only).unwrap();
        let yaml = YAML.replace(
            "qos: 1, queue",
            &format!(
                "qos: 1, username: plant-user, password: '${{file:{}}}', queue",
                secret.display()
            ),
        );
        let config = Config::parse(&yaml).unwrap();
        let (mapper, plan) = prepare(&config).unwrap();
        let status = Arc::new(DaemonStatus::new("edge-01".into(), "e".into()));
        let (link, link_rx) = mpsc::unbounded_channel();
        link.send(LinkEvent::Disconnected {
            reason: "bad password hunter2-secret for plant-user".into(),
        })
        .unwrap();
        let link_rx = Mutex::new(Some(link_rx));
        let (stop, stop_rx) = watch::channel(false);
        let task = tokio::spawn(run(
            RunInput {
                config,
                shutdown: stop_rx,
                status: Arc::clone(&status),
                supervisor: Settings::default(),
                mapper: Arc::new(Mutex::new(mapper)),
                plan,
                state_dir: dir.join("state"),
                control: None,
            },
            move |_: &LinkSettings| {
                let rx = link_rx.lock().unwrap().take().unwrap();
                Ok((MockPublisher::default(), MockEvents(rx)))
            },
        ));
        tokio::time::sleep(Duration::from_secs(2)).await;
        let page = serde_json::to_string(&status.events(0)).unwrap();
        stop.send(true).unwrap();
        task.await.unwrap().unwrap();
        drop(link);
        assert!(
            logged(&status).contains(&"sink json-uns disconnected".to_owned()),
            "{page}"
        );
        assert!(logged(&status)[0] == "started edge-01", "{page}");
        assert!(
            !page.contains("hunter2-secret") && !page.contains("plant-user"),
            "{page}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn reloads_are_events_and_a_replaced_sink_is_not() {
        let d = Reloading::start(YAML).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        d.reload(YAML).await.unwrap();
        d.reload("nonsense: [").await.unwrap_err();
        d.reload(&YAML.replace("qos: 1", "qos: 0")).await.unwrap();
        tokio::time::sleep(Duration::from_secs(2)).await;
        let status = Arc::clone(&d.status);
        assert_eq!(
            logged(&status),
            [
                "started edge-01",
                "reload edge-01 failed reload_invalid",
                "reload edge-01 applied",
            ]
        );
        d.finish().await;
    }

    /// A running daemon that takes reloads from a config file.
    struct Reloading {
        status: Arc<DaemonStatus>,
        sent: Arc<Mutex<Vec<Message>>>,
        path: PathBuf,
        state_dir: PathBuf,
        mapper: Arc<Mutex<Mapper>>,
        requests: mpsc::Sender<ReloadRequest>,
        stop: watch::Sender<bool>,
        task: JoinHandle<Result<(), RunError>>,
    }

    impl Reloading {
        async fn start(yaml: &str) -> Self {
            let dir = scratch_dir();
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("heptgon.yaml");
            std::fs::write(&path, yaml).unwrap();
            let config = Config::parse(yaml).unwrap();
            let (mapper, plan) = prepare(&config).unwrap();
            let status = Arc::new(DaemonStatus::new("edge-01".into(), "e".into()));
            let publisher = MockPublisher::default();
            let once = std::sync::atomic::AtomicBool::new(false);
            let sent = Arc::clone(&publisher.sent);
            let (requests, rx) = mpsc::channel(4);
            let mapper = Arc::new(Mutex::new(mapper));
            let (stop, stop_rx) = watch::channel(false);
            let task = tokio::spawn(run(
                RunInput {
                    config,
                    shutdown: stop_rx,
                    status: Arc::clone(&status),
                    supervisor: Settings::default(),
                    mapper: Arc::clone(&mapper),
                    plan,
                    state_dir: dir.join("state"),
                    control: Some(Control {
                        requests: rx,
                        config_path: path.clone(),
                        initial_hash: sha256_hex(yaml.as_bytes()),
                        applied: Box::new(|_| {}),
                    }),
                },
                move |settings: &LinkSettings| {
                    // `once.test` can be set up one time: the old sink of it does not come back.
                    if settings.host == "fail.test"
                        || (settings.host == "once.test"
                            && once.swap(true, std::sync::atomic::Ordering::SeqCst))
                    {
                        return Err(LinkError::Closed);
                    }
                    // Every sink start gets its own broker link, connected and acknowledging.
                    let (link, link_rx) = mpsc::unbounded_channel();
                    *publisher.acks.lock().unwrap() = Some(link.clone());
                    link.send(LinkEvent::Connected {
                        session_present: false,
                    })
                    .unwrap();
                    std::mem::forget(link);
                    Ok((publisher.clone(), MockEvents(link_rx)))
                },
            ));
            Self {
                status,
                sent,
                path,
                state_dir: dir.join("state"),
                mapper,
                requests,
                stop,
                task,
            }
        }

        async fn reload(&self, yaml: &str) -> Result<ReloadResult, ApiError> {
            std::fs::write(&self.path, yaml).unwrap();
            let (reply, answer) = oneshot::channel();
            self.requests
                .send(ReloadRequest {
                    actor: "test".into(),
                    reply,
                })
                .await
                .unwrap();
            answer.await.unwrap()
        }

        /// The API side of the running daemon.
        fn backend(&self, running: &str) -> Backend {
            Backend::new(
                Arc::clone(&self.status),
                Arc::new(Config::parse(running).unwrap()),
                self.requests.clone(),
                Arc::clone(&self.mapper),
                self.state_dir.clone(),
            )
        }

        async fn finish(self) -> Vec<Message> {
            self.stop.send(true).unwrap();
            self.task.await.unwrap().unwrap();
            self.sent.lock().unwrap().clone()
        }
    }

    fn seqs(sent: &[Message], suffix: &str) -> Vec<u64> {
        sent.iter()
            .filter(|m| m.topic.ends_with(suffix))
            .filter_map(|m| doc(m)["seq"].as_u64())
            .collect()
    }

    const SECOND: &str =
        "      - { path: speed, address: 'ramp:min=0,max=10,period_s=1', type: float64 }\n";

    fn two_connections() -> String {
        format!(
            "{}  - id: sim02\n    connector: sim\n    asset: line1/press02\n    interval_ms: 100\n    points:\n{SECOND}",
            YAML
        )
    }

    #[tokio::test(start_paused = true)]
    async fn a_reload_adds_changes_and_removes_without_a_gap_in_seq() {
        let d = Reloading::start(YAML).await;
        tokio::time::sleep(Duration::from_secs(2)).await;

        // Add a connection and change the interval of the existing one.
        let both = two_connections().replace("interval_ms: 100\n    points:\n      - { path: speed, address: 'ramp:min=0,max=10,period_s=1', type: float64, unit: rpm }", "interval_ms: 200\n    points:\n      - { path: speed, address: 'ramp:min=0,max=10,period_s=1', type: float64, unit: rpm }");
        let r = d.reload(&both).await.unwrap();
        assert_eq!(r.result, "applied");
        assert_eq!(r.added, vec!["connection:sim02"]);
        assert_eq!(r.restarted, vec!["connection:sim01"]);
        tokio::time::sleep(Duration::from_secs(2)).await;

        // Remove the new one again.
        let r = d.reload(YAML).await.unwrap();
        assert_eq!(r.removed, vec!["connection:sim02"]);
        tokio::time::sleep(Duration::from_secs(1)).await;
        let sent = d.finish().await;

        sent.iter().for_each(validate);
        let first = seqs(&sent, "/line1/press01/data/speed");
        assert!(first.len() > 20, "{}", first.len());
        // The point kept its counter through both reloads: no gap, no repeat.
        assert!(first.windows(2).all(|w| w[1] == w[0] + 1), "{first:?}");
        let second = seqs(&sent, "/line1/press02/data/speed");
        assert!(second.len() > 5, "the new connection published");
        // The removed connection reported `stopped`.
        assert!(sent.iter().any(
            |m| m.topic.ends_with("/connections/sim02/status") && doc(m)["state"] == "stopped"
        ));
    }

    fn with_sinks(sinks: &[(&str, &str)]) -> String {
        let lines: String = sinks
            .iter()
            .map(|(id, url)| {
                format!("  - {{ id: {id}, type: mqtt-json, url: '{url}', queue: {{ overflow: drop_oldest }} }}\n")
            })
            .collect();
        let start = YAML.find("sinks:\n").unwrap() + "sinks:\n".len();
        let end = YAML.find("connections:").unwrap();
        format!("{}{lines}{}", &YAML[..start], &YAML[end..])
    }

    fn running_sinks(d: &Reloading, config: &str) -> Vec<String> {
        let mut ids: Vec<String> = d
            .backend(config)
            .report()
            .sinks
            .into_iter()
            .map(|s| s.id)
            .collect();
        ids.sort();
        ids
    }

    #[tokio::test(start_paused = true)]
    async fn an_old_sink_that_does_not_come_back_is_not_called_undone() {
        let d = Reloading::start(&with_sinks(&[("one", "mqtt://once.test")])).await;
        let e = d
            .reload(&with_sinks(&[("one", "mqtt://fail.test")]))
            .await
            .unwrap_err();
        assert_eq!((e.status, e.code), (500, "internal"), "{}", e.message);
        assert!(e.message.contains("NOT restored"), "{}", e.message);
        // `one` stays gone, so a later failed reload that leaves it alone is not undone either.
        let old = with_sinks(&[("one", "mqtt://once.test")]);
        assert_eq!(d.reload(&old).await.unwrap().result, "unchanged");
        let added = with_sinks(&[("one", "mqtt://once.test"), ("bad", "mqtt://fail.test")]);
        let e = d.reload(&added).await.unwrap_err();
        assert_eq!((e.status, e.code), (500, "internal"), "{}", e.message);
        assert!(
            e.message.contains("of one were NOT restored"),
            "{}",
            e.message
        );
        d.finish().await;
    }

    /// The broker of `fail.test` cannot be set up, which no check can foresee.
    #[tokio::test(start_paused = true)]
    async fn a_sink_that_does_not_start_undoes_the_whole_reload() {
        let old = with_sinks(&[("one", "mqtt://a.test"), ("two", "mqtt://b.test")]);
        let second = "  - id: sim02\n    connector: sim\n    asset: line1/press02\n    interval_ms: 100\n    points:\n";
        for draft in [
            // Added sinks.
            with_sinks(&[
                ("one", "mqtt://a.test"),
                ("two", "mqtt://b.test"),
                ("ghost", "mqtt://draft.test"),
                ("bad", "mqtt://fail.test"),
            ]),
            // Changed sinks, and an added one.
            with_sinks(&[
                ("one", "mqtt://draft.test"),
                ("two", "mqtt://fail.test"),
                ("ghost", "mqtt://draft.test"),
            ]),
            // An added sink fails after a changed one.
            with_sinks(&[
                ("one", "mqtt://draft.test"),
                ("two", "mqtt://b.test"),
                ("bad", "mqtt://fail.test"),
            ]),
        ] {
            let draft = format!("{draft}{second}{SECOND}");
            let d = Reloading::start(&old).await;
            tokio::time::sleep(Duration::from_secs(1)).await;
            let e = d.reload(&draft).await.unwrap_err();
            assert_eq!((e.status, e.code), (500, "reload_undone"), "{}", e.message);
            assert!(e.message.contains("did not start"), "{}", e.message);
            assert_eq!(running_sinks(&d, &old), ["one", "two"], "{draft}");
            assert!(!d.state_dir.join("queues/ghost").exists());
            assert!(!d.state_dir.join("queues/bad").exists());
            // The old config is what runs.
            let r = d.reload(&old).await.unwrap();
            assert_eq!(r.result, "unchanged");
            let before = d.sent.lock().unwrap().len();
            tokio::time::sleep(Duration::from_secs(1)).await;
            let sent = d.finish().await;
            assert!(sent.len() > before, "data kept flowing");
            assert!(
                !sent.iter().any(|m| m.topic.contains("/press02/")),
                "{draft}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_ca_file_that_is_no_certificate_is_a_problem_of_the_check() {
        let d = Reloading::start(YAML).await;
        let ca = d.path.with_file_name("junk.pem");
        std::fs::write(&ca, "junk").unwrap();
        let draft = YAML.replace(
            "url: 'mqtt://broker.test:1883'",
            &format!("url: 'mqtts://broker.test', ca_file: '{}'", ca.display()),
        );
        let check = d.backend(YAML).check(draft.as_bytes());
        let message = &check.diagnostics.first().expect("a diagnostic").message;
        assert!(message.contains("contains no certificate"), "{message}");
        let e = d.reload(&draft).await.unwrap_err();
        assert_eq!((e.status, e.code), (422, "reload_invalid"));
        d.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn an_invalid_file_is_refused_and_the_old_config_keeps_running() {
        let d = Reloading::start(YAML).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        let e = d.reload("node: [").await.unwrap_err();
        assert_eq!((e.status, e.code), (422, "reload_invalid"));
        let e = d
            .reload(&YAML.replace("id: edge-01", "id: edge-02"))
            .await
            .unwrap_err();
        assert_eq!((e.status, e.code), (409, "reload_refused"));
        let before = d.sent.lock().unwrap().len();
        tokio::time::sleep(Duration::from_secs(1)).await;
        let sent = d.finish().await;
        assert!(sent.len() > before, "data kept flowing");
        let speed = seqs(&sent, "/data/speed");
        assert!(speed.windows(2).all(|w| w[1] == w[0] + 1), "{speed:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_changed_sink_restarts_on_its_own_queue() {
        let d = Reloading::start(YAML).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        let r = d.reload(&YAML.replace("qos: 1", "qos: 0")).await.unwrap();
        assert_eq!(r.restarted, vec!["sink:json-uns"]);
        tokio::time::sleep(Duration::from_secs(1)).await;
        let sent = d.finish().await;
        let speed = seqs(&sent, "/data/speed");
        assert!(speed.windows(2).all(|w| w[1] == w[0] + 1), "{speed:?}");
        assert!(speed.len() > 10);
    }

    #[tokio::test(start_paused = true)]
    async fn an_unchanged_file_reloads_to_unchanged() {
        let d = Reloading::start(YAML).await;
        let r = d.reload(YAML).await.unwrap();
        assert_eq!(r.result, "unchanged");
        d.finish().await;
    }

    fn reload_metrics(status: &DaemonStatus) -> Vec<String> {
        let page = status.render_metrics();
        page.lines()
            .filter(|l| l.starts_with("heptgon_config_reloads_total"))
            .map(str::to_owned)
            .collect()
    }

    /// A second sink, so that a check has something that would be started.
    fn with_sink(extra: &str) -> String {
        YAML.replace(
            "connections:\n",
            &format!(
                "  - {{ id: two, type: mqtt-json, url: 'mqtt://h:1883', allow_password_without_tls: true, {extra} }}\nconnections:\n"
            ),
        )
    }

    #[tokio::test(start_paused = true)]
    async fn a_check_changes_nothing() {
        let d = Reloading::start(YAML).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        let api = d.backend(YAML);
        let state = |api: &Backend| {
            (
                api.config(),
                api.events(0).events,
                sha256_hex(&std::fs::read(&d.path).unwrap()),
                reload_metrics(&d.status),
                std::fs::read_dir(d.state_dir.join("queues"))
                    .unwrap()
                    .count(),
            )
        };
        let before = state(&api);
        assert!(!before.3.is_empty());

        let new = with_sink("queue: { overflow: drop_oldest }").replace("qos: 1", "qos: 0");
        let new = new.replace("id: sim01", "id: sim09");
        let check = api.check(new.as_bytes());
        assert_eq!(
            (check.diagnostics.len(), check.refused.as_deref()),
            (0, None)
        );
        assert_eq!(check.added, ["sink:two", "connection:sim09"]);
        assert_eq!(check.removed, ["connection:sim01"]);
        assert_eq!(check.restarted, ["sink:json-uns"]);
        assert!(check.unchanged.is_empty());
        let same = api.check(YAML.as_bytes());
        assert!(same.added.is_empty() && same.restarted.is_empty());
        assert_eq!(same.unchanged, ["sink:json-uns", "connection:sim01"]);
        // A queue directory that does not exist yet is checked, not created.
        let elsewhere = d.state_dir.join("elsewhere");
        let queue = format!(
            "queue: {{ overflow: drop_oldest, dir: '{}/q' }}",
            elsewhere.display()
        );
        assert!(
            api.check(with_sink(&queue).as_bytes())
                .diagnostics
                .is_empty()
        );
        assert!(!elsewhere.exists());

        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(state(&api), before);
        d.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_check_reports_what_reload_would_refuse() {
        let d = Reloading::start(YAML).await;
        // The running sink has its queue open before anything is checked.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let api = d.backend(YAML);
        std::fs::create_dir_all(&d.state_dir).unwrap();
        let blocker = d.state_dir.join("blocker");
        std::fs::write(&blocker, "a file, not a directory").unwrap();
        let queue = format!(
            "queue: {{ overflow: drop_oldest, dir: '{}/q' }}",
            blocker.display()
        );
        let running_queue = format!(
            "queue: {{ overflow: drop_oldest, dir: '{}' }}",
            d.state_dir.join("queues/json-uns").display()
        );
        let shared = format!(
            "queue: {{ overflow: drop_oldest, dir: '{}/shared' }}",
            d.state_dir.display()
        );
        let two_new = with_sink(&shared).replace(
            "connections:\n",
            &format!("  - {{ id: three, type: mqtt-json, url: 'mqtt://h:1883', {shared} }}\nconnections:\n"),
        );
        // Another process holds the lock of this one.
        let held_dir = d.state_dir.join("held");
        std::fs::create_dir_all(&held_dir).unwrap();
        let held = std::fs::File::open(&held_dir).unwrap();
        held.try_lock().unwrap();
        let held_queue = format!(
            "queue: {{ overflow: drop_oldest, dir: '{}' }}",
            held_dir.display()
        );
        let secret = "password: '${file:/nonexistent/heptgon-secret}', username: u, queue: { overflow: drop_oldest }";
        let cases = [
            ("parse error", "node: {\n  id: [".to_owned()),
            ("node.site", YAML.replace("site: demo", "site: other")),
            ("queue directory", with_sink(&queue)),
            ("queue of the running sink", with_sink(&running_queue)),
            ("two new sinks, one queue", two_new),
            ("queue in use", with_sink(&held_queue)),
            ("secret", with_sink(secret)),
        ];
        for (what, yaml) in cases {
            let check = api.check(yaml.as_bytes());
            let e = d.reload(&yaml).await.unwrap_err();
            if e.code == "reload_refused" {
                assert_eq!(check.refused.as_deref(), Some(e.message.as_str()), "{what}");
                assert!(check.diagnostics.is_empty(), "{what}");
            } else {
                assert_eq!(e.code, "reload_invalid", "{what}: {}", e.message);
                assert_eq!(check.refused, None, "{what}");
                if e.diagnostics.is_empty() {
                    assert_eq!(check.diagnostics.len(), 1, "{what}");
                    assert_eq!(check.diagnostics[0].message, e.message, "{what}");
                } else {
                    assert_eq!(check.diagnostics, e.diagnostics, "{what}");
                }
            }
            if what == "parse error" {
                assert!(check.diagnostics[0].line.is_some(), "{check:?}");
                assert!(check.diagnostics[0].column.is_some(), "{check:?}");
            }
        }
        d.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_check_answers_without_secret_values() {
        let d = Reloading::start(YAML).await;
        let api = d.backend(YAML);
        std::fs::create_dir_all(&d.state_dir).unwrap();
        let file = d.state_dir.join("secret");
        std::fs::write(&file, "hunter2-value").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let reference = format!(
            "username: u, password: '${{file:{}}}', queue: {{ overflow: drop_oldest }}",
            file.display()
        );
        for extra in [
            reference.as_str(),
            "password: hunter2-value, queue: { overflow: drop_oldest }",
            "password: [hunter2-value], queue: { overflow: drop_oldest }",
            "password: { v: hunter2-value }, queue: { overflow: drop_oldest }",
        ] {
            let check = api.check(with_sink(extra).as_bytes());
            if extra == reference {
                assert!(check.diagnostics.is_empty(), "{check:?}");
                assert_eq!(check.added, ["sink:two"]);
            }
            let json = serde_json::to_string(&check).unwrap();
            assert!(!json.contains("hunter2"), "{extra}: {json}");
        }
        d.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_sink_keeps_its_queue_however_the_directory_is_spelled() {
        let d = Reloading::start(YAML).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        let api = d.backend(YAML);
        let alias = d.state_dir.join("alias");
        std::os::unix::fs::symlink(d.state_dir.join("queues/json-uns"), &alias).unwrap();
        let yaml = YAML.replace(
            "queue: { overflow: drop_oldest }",
            &format!(
                "queue: {{ overflow: drop_oldest, dir: '{}' }}",
                alias.display()
            ),
        );
        let check = api.check(yaml.as_bytes());
        assert!(check.diagnostics.is_empty(), "{check:?}");
        assert_eq!(check.restarted, ["sink:json-uns"]);
        d.reload(&yaml).await.unwrap();
        d.finish().await;
    }

    /// The config names files the daemon reads; a check must not read just anything.
    #[tokio::test(start_paused = true)]
    async fn a_check_reads_only_small_regular_files() {
        let d = Reloading::start(YAML).await;
        let api = d.backend(YAML);
        std::fs::create_dir_all(&d.state_dir).unwrap();
        let small = d.state_dir.join("small");
        std::fs::write(&small, "x").unwrap();
        std::fs::set_permissions(&small, std::fs::Permissions::from_mode(0o600)).unwrap();
        let big = d.state_dir.join("big.pem");
        std::fs::write(&big, vec![b'x'; 2 * 1024 * 1024]).unwrap();
        std::fs::set_permissions(&big, std::fs::Permissions::from_mode(0o600)).unwrap();
        // A trust store of files that are each small enough, but not together.
        let store = d.state_dir.join("store");
        std::fs::create_dir_all(&store).unwrap();
        for name in ["a.pem", "b.pem"] {
            std::fs::write(store.join(name), vec![b'x'; 600 * 1024]).unwrap();
        }
        let (small, big, store) = (
            small.display().to_string(),
            big.display().to_string(),
            store.display().to_string(),
        );
        let sink_ca = |path: &str| {
            YAML.replace(
                "url: 'mqtt://broker.test:1883'",
                &format!("url: 'mqtts://broker.test:8883', ca_file: '{path}'"),
            )
        };
        let password = |path: &str| {
            YAML.replace(
                "qos: 1",
                &format!("qos: 1, username: u, password: '${{file:{path}}}'"),
            )
        };
        let ingest = |path: &str| {
            format!(
                "{YAML}  - id: i\n    connector: mqtt\n    asset: line1/in\n    mqtt: {{ url: 'mqtts://src:8883', ca_file: '{path}' }}\n    points:\n      - {{ path: t, address: 'plant/temp', type: float64 }}\n"
            )
        };
        let opcua = |cert: &str, key: &str, trust: &str| {
            format!(
                "{YAML}  - id: o\n    connector: opcua\n    asset: line1/ua\n    opcua: {{ endpoint: 'opc.tcp://srv:4840', security_policy: basic256sha256, security_mode: sign, client_certificate: '{cert}', private_key: '{key}', trust_store: '{trust}' }}\n    points:\n      - {{ path: p, address: 'ns=2;s=Temp', type: float64 }}\n"
            )
        };
        let mut cases = vec![("trust store total", opcua(&small, &small, &store), &store)];
        let device = "/dev/null".to_owned();
        // A device as password file fails the permission check before it is read.
        cases.push(("password file", password(&big), &big));
        for bad in [&big, &device] {
            cases.push(("sink ca_file", sink_ca(bad), bad));
            cases.push(("ingest ca_file", ingest(bad), bad));
            cases.push(("client_certificate", opcua(bad, &small, &small), bad));
            cases.push(("private_key", opcua(&small, bad, &small), bad));
            cases.push(("trust_store", opcua(&small, &small, bad), bad));
        }
        for (what, yaml, path) in cases {
            let check = api.check(yaml.as_bytes());
            let message = check.diagnostics.first().map_or("", |d| d.message.as_str());
            assert!(
                message.contains("cannot")
                    && message.contains(path.as_str())
                    && (message.contains("too large") || message.contains("invalid input")),
                "{what} {path}: {check:?}"
            );
        }
        d.finish().await;
    }
}
