//! Wires connectors, the mapping pipeline and the sinks together and runs them (FR-D01).
//!
//! `connections --> forwarder (mapping, seq/epoch) --> sink input --> MQTT`
//!
//! Every channel is bounded. When a sink is slow or the broker is down, its input channel
//! fills, the forwarders wait, the supervisors wait, and the connectors stop reading. Nothing
//! is dropped silently and nothing is buffered on disk in Phase 1.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use heptgon_buffer::{DiskOptions, DiskQueue};
use heptgon_config::Config;
use heptgon_connector_sdk::{ConnectionState, Event, Settings, supervise};
use heptgon_core::quality::Quality;
use heptgon_core::time::UtcTime;
use heptgon_sink_json::client::{Events, LinkError, LinkSettings, Publisher};
use heptgon_sink_json::sink::{Input, SinkError, SinkStatus, run as run_sink};
use thiserror::Error;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use crate::pipeline::{ConnectionPlan, Mapper, build_plan};
use crate::settings::{
    StartError, link_settings, node_info, queue_config, queue_fsync, sink_setup,
};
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
    #[error("sink '{sink}' failed: {source}")]
    Sink { sink: String, source: SinkError },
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

/// Runs the daemon until `shutdown` turns `true`.
///
/// `connect` creates the MQTT client for a sink. The real one is
/// `heptgon_sink_json::client::connect`; tests pass a scripted one.
// The argument list is regrouped when hot reload (task 15) reshapes the runtime.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run<P, E, F>(
    config: Config,
    connect: F,
    shutdown: watch::Receiver<bool>,
    status: Arc<DaemonStatus>,
    supervisor: Settings,
    mapper: Mapper,
    plan: Vec<ConnectionPlan>,
    state_dir: PathBuf,
) -> Result<(), RunError>
where
    P: Publisher,
    E: Events,
    F: Fn(&LinkSettings) -> Result<(P, E), LinkError>,
{
    let started = status.started;
    let epoch = mapper.sequencer().epoch();
    let mapper = Arc::new(Mutex::new(mapper));

    // Two stop signals, so the sinks outlive the connections and flush the final states.
    let (conn_stop_tx, conn_stop_rx) = watch::channel(false);
    let (sink_stop_tx, sink_stop_rx) = watch::channel(false);

    // Sinks.
    let mut sink_inputs = Vec::new();
    let mut sinks: JoinSet<(String, Result<(), SinkError>)> = JoinSet::new();
    for sink in &config.sinks {
        let node = node_info(&config, sink, epoch, started);
        let link = link_settings(&config, sink, &node)?;
        let (publisher, events) =
            connect(&link).map_err(|e| StartError::Other(format!("sink '{}': {e}", sink.id)))?;
        let (tx, rx) = mpsc::channel::<Input>(CHANNEL);
        let (status_tx, status_rx) = watch::channel(SinkStatus::default());
        status.register_sink(sink.id.as_str(), status_rx);
        let setup = sink_setup(
            &config,
            sink,
            node,
            Some(status.sink_latency(sink.id.as_str())),
        );
        let queue_dir = sink
            .queue
            .dir
            .clone()
            .unwrap_or_else(|| state_dir.join("queues").join(sink.id.as_str()));
        let queue = DiskQueue::open_dir(
            &queue_dir,
            queue_config(sink),
            DiskOptions {
                fsync: queue_fsync(sink),
                ..DiskOptions::default()
            },
        )
        .map_err(|e| StartError::Other(format!("sink '{}': queue: {e}", sink.id)))?;
        let stop = sink_stop_rx.clone();
        let id = sink.id.to_string();
        sinks.spawn(async move {
            (
                id,
                run_sink(setup, publisher, events, queue, rx, stop, status_tx).await,
            )
        });
        sink_inputs.push(tx);
    }

    // Connections: supervisor -> forwarder -> every sink.
    let mut forwarders: JoinSet<()> = JoinSet::new();
    let mut supervisors: JoinSet<()> = JoinSet::new();
    for ConnectionPlan {
        id,
        offset,
        specs,
        transforms: _,
        connector,
        schedule,
        interval,
    } in plan
    {
        let conn_metrics = status.register_connection(id.as_str(), specs.len());
        let (tx, mut rx) = mpsc::channel::<Event>(CHANNEL);
        supervisors.spawn(supervise(
            connector,
            id.clone(),
            specs,
            {
                let mut settings =
                    crate::settings::connection_settings(&supervisor, &schedule, interval);
                settings.metrics = Some(Arc::clone(&conn_metrics.read));
                settings
            },
            tx,
            conn_stop_rx.clone(),
        ));
        let mapper = Arc::clone(&mapper);
        let sinks_tx = sink_inputs.clone();
        let status = Arc::clone(&status);
        forwarders.spawn(async move {
            while let Some(event) = rx.recv().await {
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
                        Input::Connection(change)
                    }
                    Event::Reading(r) => {
                        let mapped = match mapper.lock() {
                            Ok(mut m) => {
                                m.map(offset + r.index, r.reading, r.edge_ts, Instant::now())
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
                                Input::Sample(sample)
                            }
                            // A transform suppressed it (deadband): nothing to publish.
                            Ok(None) => continue,
                            Err(e) => {
                                tracing::error!(error = %e, "dropping a reading");
                                continue;
                            }
                        }
                    }
                };
                for tx in &sinks_tx {
                    if tx.send(input.clone()).await.is_err() {
                        return;
                    }
                }
            }
        });
    }
    // Heartbeat and stale samples come from a timer, not from a reading.
    {
        let mapper = Arc::clone(&mapper);
        let sinks_tx = sink_inputs.clone();
        let mut stop = conn_stop_rx.clone();
        forwarders.spawn(async move {
            let mut timer = tokio::time::interval(TICK);
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = stop.wait_for(|s| *s) => return,
                    _ = timer.tick() => {}
                }
                let due = match mapper.lock() {
                    Ok(mut m) => m.tick(Instant::now(), UtcTime::now()),
                    Err(_) => return,
                };
                match due {
                    Ok(samples) => {
                        for sample in samples {
                            for tx in &sinks_tx {
                                if tx.send(Input::Sample(sample.clone())).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                    Err(e) => tracing::error!(error = %e, "dropping a heartbeat"),
                }
            }
        });
    }
    drop(sink_inputs);

    tracing::info!(
        node = %config.node.id,
        epoch = %epoch,
        connections = config.connections.len(),
        sinks = config.sinks.len(),
        "heptgond running"
    );

    // Wait for a stop request or a sink failure.
    let mut stop = shutdown;
    let mut failure: Option<RunError> = None;
    tokio::select! {
        _ = stop.wait_for(|s| *s) => {}
        Some(done) = sinks.join_next() => {
            // A sink only ends early when something is broken.
            failure = Some(match done {
                Ok((sink, Err(source))) => RunError::Sink { sink, source },
                Ok((sink, Ok(()))) => RunError::Internal(format!("sink '{sink}' stopped unexpectedly")),
                Err(e) => RunError::Internal(e.to_string()),
            });
        }
    }

    tracing::info!("stopping");
    let _ = conn_stop_tx.send(true);
    while supervisors.join_next().await.is_some() {}
    while forwarders.join_next().await.is_some() {}
    let _ = sink_stop_tx.send(true);
    while let Some(done) = sinks.join_next().await {
        if let Ok((sink, Err(source))) = done
            && failure.is_none()
        {
            failure = Some(RunError::Sink { sink, source });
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

    use heptgon_sink_json::client::LinkEvent;
    use heptgon_sink_json::message::Message;
    use serde_json::Value as Json;

    use super::*;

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
  - { id: json-uns, type: mqtt-json, url: 'mqtt://broker.test:1883', qos: 1, queue: { overflow: drop_oldest } }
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
            config,
            move |_: &LinkSettings| {
                let rx = link_rx.lock().unwrap().take().unwrap();
                Ok((publisher.clone(), MockEvents(rx)))
            },
            stop_rx,
            status,
            Settings::default(),
            mapper,
            plan,
            state_dir,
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
            config,
            |_: &LinkSettings| -> Result<(MockPublisher, MockEvents), LinkError> {
                Err(LinkError::Closed)
            },
            rx,
            status,
            Settings::default(),
            mapper,
            plan,
            scratch_dir(),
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
}
