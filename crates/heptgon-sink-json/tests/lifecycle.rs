//! Sink lifecycle against a scripted client: ordering, backpressure, reconnect, heartbeat and
//! shutdown (FR-J05, FR-J06, ADR-0005 section 6). Every message is also validated against its
//! JSON Schema.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_buffer::{MemQueue, Overflow, Queue, QueueConfig};
use heptgon_connector_sdk::{ConnectionState, StateChange};
use heptgon_core::epoch::{Epoch, Seq};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::names::Segment;
use heptgon_core::quality::Quality;
use heptgon_core::sample::{Sample, SampleParts, SourceRef};
use heptgon_core::time::UtcTime;
use heptgon_core::topic::Namespace;
use heptgon_core::value::{DataType, Value};
use heptgon_sink_json::client::{Events, LinkError, LinkEvent, Publisher};
use heptgon_sink_json::encode::{NodeInfo, Options, PointMeta};
use heptgon_sink_json::message::Message;
use heptgon_sink_json::sink::{ConnectionInfo, DeliverySettings, Input, Setup, SinkStatus, run};
use serde_json::Value as Json;
use tokio::sync::{mpsc, watch};

#[derive(Clone, Default)]
struct MockPublisher {
    sent: Arc<Mutex<Vec<Message>>>,
    disconnected: Arc<Mutex<bool>>,
    /// Where tracked publishes are acknowledged. `None` acknowledges nothing.
    acks: Option<mpsc::UnboundedSender<LinkEvent>>,
    reject: Arc<Mutex<bool>>,
    /// Largest payload that is taken.
    limit: Arc<Mutex<Option<usize>>>,
    /// Takes nothing, as a broker that stopped reading.
    stuck: Arc<Mutex<bool>>,
}

impl MockPublisher {
    /// Fails or waits as `limit` and `stuck` say.
    async fn room(&self, m: &Message) -> Result<(), LinkError> {
        if m.payload.len() > self.max_payload() {
            return Err(LinkError::TooLarge);
        }
        if *self.stuck.lock().unwrap() {
            std::future::pending::<()>().await;
        }
        Ok(())
    }
}

impl Publisher for MockPublisher {
    fn max_payload(&self) -> usize {
        self.limit.lock().unwrap().unwrap_or(usize::MAX)
    }

    async fn publish(&self, m: &Message) -> Result<(), LinkError> {
        self.room(m).await?;
        self.sent.lock().unwrap().push(m.clone());
        Ok(())
    }
    async fn publish_tracked(&self, m: &Message, token: u64) -> Result<(), LinkError> {
        self.room(m).await?;
        self.sent.lock().unwrap().push(m.clone());
        if let Some(tx) = &self.acks {
            let _ = tx.send(if *self.reject.lock().unwrap() {
                LinkEvent::Rejected { token }
            } else {
                LinkEvent::Delivered { token }
            });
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

const EP: u64 = 0x1111_2222_3333_4444;

fn hierarchy() -> Hierarchy {
    Hierarchy::new(&[Level::Line, Level::Asset]).unwrap()
}

fn pid(path: &str) -> PointId {
    PointId::new(
        AssetPath::parse(&hierarchy(), "line1/cnc01").unwrap(),
        PointPath::parse(path).unwrap(),
    )
}

fn sample(path: &str, value: f64, seq: u64) -> Sample {
    Sample::new(SampleParts {
        point: pid(path),
        value: Some(Value::F64(value)),
        quality: Quality::Good,
        quality_reason: None,
        source_ts: None,
        edge_ts: UtcTime::now(),
        seq: Seq::new(seq).unwrap(),
        epoch: Epoch::from_u64(EP),
        source: SourceRef {
            connection: Segment::new("cnc01").unwrap(),
            address: "a".into(),
        },
    })
    .unwrap()
}

fn change(state: ConnectionState, code: Option<&'static str>) -> StateChange {
    StateChange {
        connection: Segment::new("cnc01").unwrap(),
        state,
        since: UtcTime::now(),
        error_code: code,
    }
}

struct Rig {
    sent: Arc<Mutex<Vec<Message>>>,
    disconnected: Arc<Mutex<bool>>,
    reject: Arc<Mutex<bool>>,
    limit: Arc<Mutex<Option<usize>>>,
    stuck: Arc<Mutex<bool>>,
    link: mpsc::UnboundedSender<LinkEvent>,
    input: mpsc::Sender<Input>,
    stop: watch::Sender<bool>,
    status: watch::Receiver<SinkStatus>,
    task: tokio::task::JoinHandle<()>,
}

fn rig(options: Options, capacity: usize) -> Rig {
    rig_with(options, capacity, mem(), delivery(), EP, true)
}

fn mem() -> MemQueue {
    MemQueue::new(QueueConfig {
        max_bytes: 1 << 20,
        max_age: Duration::from_secs(3600),
        overflow: Overflow::DropOldest,
    })
}

fn delivery() -> DeliverySettings {
    DeliverySettings {
        window: 8,
        replay_max_msgs_per_s: 0,
        expire_every: Duration::from_secs(1),
        sync_every: None,
        republish_state: true,
    }
}

fn rig_with<Q: Queue + Send + Sync + 'static>(
    options: Options,
    capacity: usize,
    queue: Q,
    delivery: DeliverySettings,
    epoch: u64,
    auto_ack: bool,
) -> Rig {
    let node = NodeInfo {
        node: Segment::new("edge-01").unwrap(),
        version: "0.1.0".into(),
        epoch: Epoch::from_u64(epoch),
        started: UtcTime::now(),
        heartbeat_s: 30,
        standby_of: None,
        shared: None,
    };
    let meta = |p: &str| PointMeta {
        id: pid(p),
        data_type: DataType::Float64,
        unit: None,
        description: None,
        range: None,
        connector: "sim".into(),
        address: "sine".into(),
    };
    let setup = Setup {
        ns: Namespace::new(
            Segment::new("example").unwrap(),
            Segment::new("duisburg").unwrap(),
            hierarchy(),
        ),
        node,
        options,
        points: vec![meta("a"), meta("b")],
        connections: vec![ConnectionInfo {
            id: Segment::new("cnc01").unwrap(),
            asset: pid("a").asset().clone(),
        }],
        shutdown_grace: Duration::from_millis(50),
        delivery,
        publish_latency: None,
    };
    let (link, link_rx) = mpsc::unbounded_channel();
    let publisher = MockPublisher {
        acks: auto_ack.then(|| link.clone()),
        ..MockPublisher::default()
    };
    let (input, input_rx) = mpsc::channel(capacity);
    let (stop, stop_rx) = watch::channel(false);
    let (status_tx, status) = watch::channel(SinkStatus::default());
    let sent = publisher.sent.clone();
    let disconnected = publisher.disconnected.clone();
    let reject = publisher.reject.clone();
    let limit = publisher.limit.clone();
    let stuck = publisher.stuck.clone();
    let task = tokio::spawn(async move {
        run(
            setup,
            publisher,
            MockEvents(link_rx),
            queue,
            input_rx,
            stop_rx,
            status_tx,
        )
        .await
        .unwrap();
    });
    Rig {
        sent,
        disconnected,
        reject,
        limit,
        stuck,
        link,
        input,
        stop,
        status,
        task,
    }
}

impl Rig {
    fn take(&self) -> Vec<Message> {
        std::mem::take(&mut *self.sent.lock().unwrap())
    }
    /// Lets the tasks run until nothing more happens (time is paused in these tests).
    async fn settle(&self) {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    /// Connects once and drops the connection again, so what is taken next is history.
    async fn connect_then_lose(&self) {
        self.connect().await;
        self.link
            .send(LinkEvent::Disconnected {
                reason: "lost".into(),
            })
            .unwrap();
        self.settle().await;
        self.take();
    }
    async fn connect(&self) {
        self.link
            .send(LinkEvent::Connected {
                session_present: false,
            })
            .unwrap();
        self.settle().await;
    }
}

fn opts() -> Options {
    Options {
        qos: 1,
        retain_data: true,
        include_source: false,
    }
}

fn topics(ms: &[Message]) -> Vec<String> {
    ms.iter()
        .map(|m| m.topic.replace("example/duisburg/", ""))
        .collect()
}

#[tokio::test(start_paused = true)]
async fn on_connect_it_publishes_status_then_meta() {
    let rig = rig(opts(), 8);
    rig.connect().await;
    let sent = rig.take();
    sent.iter().for_each(validate);
    assert_eq!(
        topics(&sent),
        [
            "_heptgon/edge-01/status",
            "line1/cnc01/meta/a",
            "line1/cnc01/meta/b"
        ]
    );
    assert!(sent.iter().all(|m| m.retain));
    let status = rig.status.borrow().clone();
    assert_eq!(
        (status.connected, status.connects, status.published),
        (true, 1, 3)
    );
}

fn data(ms: &[Message]) -> Vec<&Message> {
    ms.iter().filter(|m| m.topic.contains("/data/")).collect()
}

fn text(m: &Message) -> String {
    String::from_utf8_lossy(&m.payload).into_owned()
}

#[tokio::test(start_paused = true)]
async fn input_is_never_blocked_and_data_taken_while_down_goes_out_as_replay() {
    let rig = rig(opts(), 2);
    rig.connect_then_lose().await;
    for i in 1..=5u32 {
        rig.input
            .send(Input::Sample(sample("a", f64::from(i), u64::from(i))))
            .await
            .unwrap();
        rig.settle().await;
    }
    assert!(
        rig.take().is_empty(),
        "nothing is published while disconnected"
    );
    assert_eq!(rig.status.borrow().queue.depth, 5);

    rig.connect().await;
    let sent = rig.take();
    sent.iter().for_each(validate);
    let d = data(&sent);
    // The retained state comes from the status refresh, the backlog is replay, non-retained.
    let replayed: Vec<_> = d
        .iter()
        .filter(|m| text(m).contains(r#""replay":true"#))
        .collect();
    assert_eq!(replayed.len(), 5, "{:?}", topics(&sent));
    assert!(replayed.iter().all(|m| !m.retain));
    assert!(d.iter().any(|m| m.retain && text(m).contains(r#""v":5.0"#)));
    assert_eq!(
        rig.status.borrow().queue.depth,
        0,
        "acknowledged records are gone"
    );
}

#[tokio::test(start_paused = true)]
async fn live_samples_are_retained_with_replay_false_and_leave_the_queue_on_ack() {
    let rig = rig(opts(), 8);
    rig.connect().await;
    rig.take();
    rig.input
        .send(Input::Sample(sample("a", 1.0, 1)))
        .await
        .unwrap();
    rig.settle().await;
    let sent = rig.take();
    assert!(sent[0].retain && text(&sent[0]).contains(r#""replay":false"#));
    assert_eq!(rig.status.borrow().queue.depth, 0);
}

#[tokio::test(start_paused = true)]
async fn without_acks_records_stay_queued_and_are_sent_again_after_a_reconnect() {
    let rig = rig_with(opts(), 8, mem(), delivery(), EP, false);
    rig.connect().await;
    rig.take();
    rig.input
        .send(Input::Sample(sample("a", 1.0, 1)))
        .await
        .unwrap();
    rig.settle().await;
    assert_eq!(data(&rig.take()).len(), 1);
    assert_eq!(
        rig.status.borrow().queue.depth,
        1,
        "not acknowledged, not removed"
    );

    rig.link
        .send(LinkEvent::Disconnected {
            reason: "reset".into(),
        })
        .unwrap();
    rig.settle().await;
    rig.connect().await;
    let sent = rig.take();
    let replayed: Vec<_> = data(&sent)
        .into_iter()
        .filter(|m| text(m).contains(r#""replay":true"#))
        .collect();
    assert_eq!(
        replayed.len(),
        1,
        "the unacknowledged record is delivered again as replay"
    );
    assert!(!replayed[0].retain);
}

#[tokio::test(start_paused = true)]
async fn the_replay_rate_is_limited_then_live_data_flows_unflagged() {
    let rig = rig_with(
        opts(),
        64,
        mem(),
        DeliverySettings {
            replay_max_msgs_per_s: 10,
            ..delivery()
        },
        EP,
        true,
    );
    rig.connect_then_lose().await;
    for i in 1..=30u64 {
        rig.input
            .send(Input::Sample(sample("a", 1.0, i)))
            .await
            .unwrap();
    }
    rig.settle().await;
    rig.connect().await;
    let first = data(&rig.take())
        .iter()
        .filter(|m| text(m).contains(r#""replay":true"#))
        .count();
    assert!(first <= 11, "burst limited to the rate, got {first}");
    tokio::time::sleep(Duration::from_secs(1)).await;
    rig.settle().await;
    let second = rig
        .take()
        .iter()
        .filter(|m| text(m).contains(r#""replay":true"#))
        .count();
    assert!(
        (9..=11).contains(&second),
        "about the rate per second, got {second}"
    );
    tokio::time::sleep(Duration::from_secs(5)).await;
    rig.settle().await;
    assert_eq!(
        rig.status.borrow().queue.depth,
        0,
        "everything delivered in the end"
    );
    // Once the backlog is gone, live data is not limited and not marked replay.
    rig.input
        .send(Input::Sample(sample("b", 7.0, 1)))
        .await
        .unwrap();
    rig.settle().await;
    let live = rig.take();
    assert!(
        live.iter()
            .any(|m| text(m).contains(r#""v":7.0"#) && text(m).contains(r#""replay":false"#))
    );
}

#[tokio::test(start_paused = true)]
async fn a_rejected_record_is_counted_and_removed() {
    let rig = rig(opts(), 8);
    rig.connect().await;
    rig.take();
    *rig.reject.lock().unwrap() = true;
    rig.input
        .send(Input::Sample(sample("a", 1.0, 1)))
        .await
        .unwrap();
    rig.settle().await;
    assert_eq!(rig.status.borrow().rejected, 1);
    assert_eq!(rig.status.borrow().queue.depth, 0);
}

#[tokio::test(start_paused = true)]
async fn backlog_of_an_earlier_run_is_replay_and_leaves_retained_state_alone() {
    // A queue left behind by another process (different epoch).
    let mut q = mem();
    {
        let ns = Namespace::new(
            Segment::new("example").unwrap(),
            Segment::new("duisburg").unwrap(),
            hierarchy(),
        );
        let old = Sample::new(SampleParts {
            point: pid("a"),
            value: Some(Value::F64(41.0)),
            quality: Quality::Good,
            quality_reason: None,
            source_ts: None,
            edge_ts: UtcTime::now(),
            seq: Seq::new(9).unwrap(),
            epoch: Epoch::from_u64(0x9999),
            source: SourceRef {
                connection: Segment::new("cnc01").unwrap(),
                address: "a".into(),
            },
        })
        .unwrap();
        let bytes = heptgon_sink_json::record::encode(&ns, &old, &opts()).unwrap();
        q.append(
            i64::try_from(UtcTime::now().unix_nanos() / 1_000_000).unwrap(),
            &bytes,
        )
        .unwrap();
    }
    let rig = rig_with(opts(), 8, q, delivery(), EP, true);
    rig.connect().await;
    let sent = rig.take();
    sent.iter().for_each(validate);
    let d = data(&sent);
    // A warm standby may have published newer state while this process was down.
    assert_eq!(d.len(), 1, "{:?}", topics(&sent));
    assert!(text(d[0]).contains(r#""replay":true"#) && !d[0].retain);
}

#[tokio::test(start_paused = true)]
async fn replay_does_not_overwrite_a_newer_retained_state() {
    let rig = rig(opts(), 8);
    rig.connect_then_lose().await;
    rig.input
        .send(Input::Sample(sample("a", 1.0, 1)))
        .await
        .unwrap();
    rig.settle().await;
    rig.connect().await;
    let sent = rig.take();
    let on_a: Vec<_> = data(&sent)
        .into_iter()
        .filter(|m| m.topic.ends_with("/data/a"))
        .collect();
    // One retained live state from the reconnect refresh, one non-retained replay, no more.
    assert_eq!(
        on_a.iter().filter(|m| m.retain).count(),
        1,
        "{:?}",
        topics(&sent)
    );
    assert_eq!(on_a.iter().filter(|m| !m.retain).count(), 1);
}

#[tokio::test(start_paused = true)]
async fn without_republished_state_a_reconnect_puts_no_old_value_back_as_retained() {
    let delivery = DeliverySettings {
        republish_state: false,
        ..delivery()
    };
    let rig = rig_with(opts(), 8, mem(), delivery, EP, true);
    rig.connect_then_lose().await;
    rig.input
        .send(Input::Sample(sample("a", 1.0, 1)))
        .await
        .unwrap();
    rig.settle().await;
    rig.connect().await;
    let sent = rig.take();
    let on_a: Vec<_> = data(&sent)
        .into_iter()
        .filter(|m| m.topic.ends_with("/data/a"))
        .collect();
    assert_eq!(on_a.len(), 1, "{:?}", topics(&sent));
    assert!(!on_a[0].retain);

    // The next value is state again.
    rig.input
        .send(Input::Sample(sample("a", 2.0, 2)))
        .await
        .unwrap();
    rig.settle().await;
    let sent = rig.take();
    assert!(data(&sent).iter().any(|m| m.retain), "{:?}", topics(&sent));
}

#[tokio::test(start_paused = true)]
async fn shutdown_keeps_undelivered_records_in_the_queue() {
    let q = mem();
    let rig = rig_with(opts(), 8, q, delivery(), EP, true);
    rig.settle().await;
    rig.input
        .send(Input::Sample(sample("a", 1.0, 1)))
        .await
        .unwrap();
    rig.settle().await;
    rig.stop.send(true).unwrap();
    rig.task.await.unwrap();
    assert!(rig.sent.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn samples_are_published_retained_and_cached() {
    let rig = rig(opts(), 8);
    rig.connect().await;
    rig.take();
    rig.input
        .send(Input::Sample(sample("a", 1.5, 1)))
        .await
        .unwrap();
    rig.settle().await;
    let sent = rig.take();
    sent.iter().for_each(validate);
    assert_eq!(topics(&sent), ["line1/cnc01/data/a"]);
    assert!(sent[0].retain && sent[0].qos == 1);
    assert!(String::from_utf8_lossy(&sent[0].payload).contains(r#""v":1.5"#));
}

#[tokio::test(start_paused = true)]
async fn data_retain_can_be_switched_off_but_status_and_meta_stay_retained() {
    let rig = rig(
        Options {
            retain_data: false,
            ..opts()
        },
        8,
    );
    rig.connect().await;
    rig.input
        .send(Input::Sample(sample("a", 1.0, 1)))
        .await
        .unwrap();
    rig.settle().await;
    for m in rig.take() {
        assert_eq!(m.retain, !m.topic.contains("/data/"), "{}", m.topic);
    }
}

#[tokio::test(start_paused = true)]
async fn reconnect_republishes_everything_with_the_latest_value() {
    let rig = rig(opts(), 8);
    rig.connect().await;
    rig.input
        .send(Input::Connection(change(ConnectionState::Online, None)))
        .await
        .unwrap();
    rig.input
        .send(Input::Sample(sample("a", 1.0, 1)))
        .await
        .unwrap();
    rig.input
        .send(Input::Sample(sample("a", 2.0, 2)))
        .await
        .unwrap();
    rig.input
        .send(Input::Sample(sample("b", 9.0, 1)))
        .await
        .unwrap();
    rig.settle().await;
    rig.take();

    rig.link
        .send(LinkEvent::Disconnected {
            reason: "reset".into(),
        })
        .unwrap();
    rig.settle().await;
    assert_eq!(rig.status.borrow().last_error.as_deref(), Some("reset"));
    assert!(!rig.status.borrow().connected);
    rig.connect().await;

    let sent = rig.take();
    sent.iter().for_each(validate);
    let t = topics(&sent);
    assert_eq!(t[0], "_heptgon/edge-01/status");
    assert_eq!(t[1], "_heptgon/edge-01/connections/cnc01/status");
    assert!(t[2].contains("/meta/") && t[3].contains("/meta/"));
    let data: Vec<_> = sent.iter().filter(|m| m.topic.contains("/data/")).collect();
    assert_eq!(data.len(), 2, "one retained state per point");
    let a = data.iter().find(|m| m.topic.ends_with("/data/a")).unwrap();
    assert!(
        String::from_utf8_lossy(&a.payload).contains(r#""v":2.0"#),
        "latest value, not the first"
    );
    assert!(
        data.iter()
            .all(|m| m.retain && String::from_utf8_lossy(&m.payload).contains(r#""replay":false"#))
    );
    assert_eq!(rig.status.borrow().connects, 2);
}

#[tokio::test(start_paused = true)]
async fn connection_change_publishes_status_and_a_non_retained_event_with_from_and_to() {
    let rig = rig(opts(), 8);
    rig.connect().await;
    rig.take();
    rig.input
        .send(Input::Connection(change(ConnectionState::Online, None)))
        .await
        .unwrap();
    rig.input
        .send(Input::Connection(change(
            ConnectionState::Retrying,
            Some("timeout"),
        )))
        .await
        .unwrap();
    rig.settle().await;
    let sent = rig.take();
    sent.iter().for_each(validate);
    assert_eq!(sent.len(), 4);
    assert!(sent[0].retain && sent[0].topic.ends_with("/connections/cnc01/status"));
    assert!(
        !sent[1].retain
            && sent[1]
                .topic
                .ends_with("/line1/cnc01/event/connection_state")
    );
    let ev: Json = serde_json::from_slice(&sent[3].payload).unwrap();
    assert_eq!(
        (
            ev["from"].as_str(),
            ev["to"].as_str(),
            ev["error_code"].as_str()
        ),
        (Some("online"), Some("retrying"), Some("timeout"))
    );
    let first: Json = serde_json::from_slice(&sent[1].payload).unwrap();
    assert_eq!(first["from"], "disconnected");
}

#[tokio::test(start_paused = true)]
async fn heartbeat_republishes_node_status_only_while_connected() {
    let rig = rig(opts(), 8);
    tokio::time::sleep(Duration::from_secs(65)).await;
    assert!(rig.take().is_empty(), "no heartbeat while disconnected");
    rig.connect().await;
    rig.take();
    tokio::time::sleep(Duration::from_secs(31)).await;
    let sent = rig.take();
    assert_eq!(topics(&sent), ["_heptgon/edge-01/status"]);
    validate(&sent[0]);
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert_eq!(rig.take().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn graceful_shutdown_publishes_offline_with_ts_then_disconnects() {
    let rig = rig(opts(), 8);
    rig.connect().await;
    rig.take();
    rig.stop.send(true).unwrap();
    rig.task.await.unwrap();
    let sent = rig.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    validate(&sent[0]);
    let doc: Json = serde_json::from_slice(&sent[0].payload).unwrap();
    assert_eq!(
        (doc["online"].clone(), doc["reason"].as_str()),
        (Json::Bool(false), Some("shutdown"))
    );
    assert!(
        doc["ts"].is_string(),
        "a graceful stop has a ts, the will does not"
    );
    assert!(sent[0].retain);
    assert!(
        *rig.disconnected.lock().unwrap(),
        "clean DISCONNECT so the broker does not send the will"
    );
}

#[tokio::test(start_paused = true)]
async fn shutdown_without_a_broker_publishes_nothing() {
    let rig = rig(opts(), 8);
    rig.settle().await;
    rig.stop.send(true).unwrap();
    rig.task.await.unwrap();
    assert!(rig.sent.lock().unwrap().is_empty());
    assert!(!*rig.disconnected.lock().unwrap());
}

#[tokio::test(start_paused = true)]
async fn closing_the_input_ends_the_sink_cleanly() {
    let rig = rig(opts(), 8);
    rig.connect().await;
    drop(rig.input);
    rig.task.await.unwrap();
    assert!(*rig.disconnected.lock().unwrap());
}

#[test]
fn the_will_has_no_timestamp() {
    use heptgon_sink_json::encode::will_message;
    let node = NodeInfo {
        node: Segment::new("edge-01").unwrap(),
        version: "0.1.0".into(),
        epoch: Epoch::from_u64(EP),
        started: UtcTime::now(),
        heartbeat_s: 30,
        standby_of: None,
        shared: None,
    };
    let ns = Namespace::new(
        Segment::new("example").unwrap(),
        Segment::new("duisburg").unwrap(),
        hierarchy(),
    );
    let will = will_message(&ns, &node, &opts()).unwrap();
    validate(&will);
    assert_eq!(will.topic, "example/duisburg/_heptgon/edge-01/status");
    assert!(will.retain && will.qos == 1);
    let doc: Json = serde_json::from_slice(&will.payload).unwrap();
    assert_eq!(doc["reason"], "connection_lost");
    assert!(doc.get("ts").is_none());
}

/// Another output, and the watchdog, wait for a sink that takes no input.
#[tokio::test(start_paused = true)]
async fn a_client_that_takes_nothing_does_not_hold_up_the_input_or_the_stop() {
    let rig = rig(opts(), 2);
    *rig.stuck.lock().unwrap() = true;
    rig.connect().await;
    for i in 1..=100_u32 {
        let next = rig
            .input
            .send(Input::Sample(sample("a", f64::from(i), u64::from(i))));
        tokio::time::timeout(Duration::from_secs(1), next)
            .await
            .expect("the sink does not read its input")
            .unwrap();
    }
    rig.settle().await;
    assert_eq!(rig.status.borrow().queue.depth, 100);
    rig.stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), rig.task)
        .await
        .expect("the sink does not stop")
        .unwrap();
}

/// A device can send a value that no broker takes.
#[tokio::test(start_paused = true)]
async fn a_message_that_is_too_large_is_dropped_and_the_next_one_goes_out() {
    let rig = rig(opts(), 8);
    *rig.limit.lock().unwrap() = Some(2_000);
    rig.connect().await;
    rig.take();
    let good = sample("b", 1.0, 1);
    let large = Sample::new(SampleParts {
        point: pid("a"),
        value: Some(Value::String("x".repeat(3_000))),
        quality: Quality::Good,
        quality_reason: None,
        source_ts: None,
        edge_ts: UtcTime::now(),
        seq: Seq::new(1).unwrap(),
        epoch: Epoch::from_u64(EP),
        source: good.source().clone(),
    })
    .unwrap();
    rig.input.send(Input::Sample(large)).await.unwrap();
    rig.input.send(Input::Sample(good)).await.unwrap();
    rig.settle().await;
    assert_eq!(topics(&rig.take()), ["line1/cnc01/data/b"]);
    let status = rig.status.borrow().clone();
    assert_eq!((status.rejected, status.queue.depth), (1, 0));
    // The last value of the point is sent as state after a reconnect: that goes on too.
    rig.connect_then_lose().await;
    rig.connect().await;
    assert_eq!(rig.take().len(), 4);
    assert!(rig.status.borrow().connected);
}
