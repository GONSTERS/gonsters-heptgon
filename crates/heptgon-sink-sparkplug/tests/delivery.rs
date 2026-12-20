//! Delivery against a scripted MQTT client: births before data, `bdSeq`, `seq`, historical replay,
//! the acknowledgement rule and shutdown (FR-S02, FR-S03, FR-S05, FR-R01, FR-R02).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_buffer::{MemQueue, Overflow, Queue, QueueConfig};
use heptgon_core::epoch::{Epoch, Seq};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::names::Segment;
use heptgon_core::quality::Quality;
use heptgon_core::sample::{Sample, SampleParts, SourceRef};
use heptgon_core::time::UtcTime;
use heptgon_core::value::{DataType, Value};
use heptgon_mqtt::client::{Events, LinkError, LinkEvent, Publisher};
use heptgon_mqtt::message::Message;
use heptgon_sink_sparkplug::mapping::{MetricDef, Reading};
use heptgon_sink_sparkplug::proto::{Payload, metric};
use heptgon_sink_sparkplug::record;
use heptgon_sink_sparkplug::session::DeviceDef;
use heptgon_sink_sparkplug::sink::{DeliverySettings, Input, Setup, SinkStatus, run};
use heptgon_sink_sparkplug::topic::Topics;
use tokio::sync::{mpsc, watch};

const EP: u64 = 0x1111;
const BD: u64 = 40;

#[derive(Clone, Default)]
struct MockPublisher {
    sent: Arc<Mutex<Vec<Message>>>,
    disconnected: Arc<Mutex<bool>>,
    /// Where tracked publishes are acknowledged. `None` acknowledges nothing.
    acks: Option<mpsc::UnboundedSender<LinkEvent>>,
}

impl Publisher for MockPublisher {
    async fn publish(&self, m: &Message) -> Result<(), LinkError> {
        self.sent.lock().unwrap().push(m.clone());
        Ok(())
    }
    async fn publish_tracked(&self, m: &Message, token: u64) -> Result<(), LinkError> {
        self.sent.lock().unwrap().push(m.clone());
        if let Some(tx) = &self.acks {
            let _ = tx.send(LinkEvent::Delivered { token });
        }
        Ok(())
    }
    async fn disconnect(&self) -> Result<(), LinkError> {
        *self.disconnected.lock().unwrap() = true;
        Ok(())
    }
}

struct MockEvents {
    rx: mpsc::UnboundedReceiver<LinkEvent>,
    wills: Arc<Mutex<Vec<Message>>>,
}

impl Events for MockEvents {
    async fn next(&mut self) -> LinkEvent {
        match self.rx.recv().await {
            Some(e) => e,
            None => std::future::pending().await,
        }
    }
    fn set_will(&mut self, will: &Message) {
        self.wills.lock().unwrap().push(will.clone());
    }
}

fn hierarchy() -> Hierarchy {
    Hierarchy::new(&[Level::Line, Level::Asset]).unwrap()
}

fn sample_at(asset: &str, point: &str, value: f64, seq: u64, epoch: u64) -> Sample {
    Sample::new(SampleParts {
        point: PointId::new(
            AssetPath::parse(&hierarchy(), asset).unwrap(),
            PointPath::parse(point).unwrap(),
        ),
        value: Some(Value::F64(value)),
        quality: Quality::Good,
        quality_reason: None,
        source_ts: None,
        edge_ts: UtcTime::now(),
        seq: Seq::new(seq).unwrap(),
        epoch: Epoch::from_u64(epoch),
        source: SourceRef {
            connection: Segment::new("c").unwrap(),
            address: "a".into(),
        },
    })
    .unwrap()
}

fn sample(point: &str, value: f64, seq: u64) -> Sample {
    sample_at("line1/press", point, value, seq, EP)
}

fn def(name: &str) -> MetricDef {
    MetricDef {
        name: name.into(),
        data_type: DataType::Float64,
        unit: None,
        description: None,
        range: None,
    }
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
    }
}

struct Rig {
    sent: Arc<Mutex<Vec<Message>>>,
    wills: Arc<Mutex<Vec<Message>>>,
    disconnected: Arc<Mutex<bool>>,
    link: mpsc::UnboundedSender<LinkEvent>,
    input: mpsc::Sender<Input>,
    stop: watch::Sender<bool>,
    status: watch::Receiver<SinkStatus>,
    task: tokio::task::JoinHandle<()>,
}

fn rig(qos: u8, auto_ack: bool) -> Rig {
    rig_with(mem(), qos, auto_ack, delivery())
}

fn rig_with<Q: Queue + Send + Sync + 'static>(
    queue: Q,
    qos: u8,
    auto_ack: bool,
    delivery: DeliverySettings,
) -> Rig {
    let setup = Setup {
        topics: Topics::new("acme-duisburg", "edge-01").unwrap(),
        devices: vec![DeviceDef {
            id: "line1.press".into(),
            metrics: vec![def("speed"), def("temp")],
        }],
        qos,
        own_epoch: EP,
        bd_seq_start: BD,
        shutdown_grace: Duration::from_millis(50),
        delivery,
        publish_latency: None,
    };
    let (link, link_rx) = mpsc::unbounded_channel();
    let publisher = MockPublisher {
        acks: auto_ack.then(|| link.clone()),
        ..MockPublisher::default()
    };
    let wills = Arc::new(Mutex::new(Vec::new()));
    let events = MockEvents {
        rx: link_rx,
        wills: wills.clone(),
    };
    let (input, input_rx) = mpsc::channel(256);
    let (stop, stop_rx) = watch::channel(false);
    let (status_tx, status) = watch::channel(SinkStatus::default());
    let sent = publisher.sent.clone();
    let disconnected = publisher.disconnected.clone();
    let task = tokio::spawn(async move {
        run(
            setup, publisher, events, queue, input_rx, stop_rx, status_tx,
        )
        .await
        .unwrap();
    });
    Rig {
        sent,
        wills,
        disconnected,
        link,
        input,
        stop,
        status,
        task,
    }
}

/// One decoded message.
#[derive(Debug)]
struct Got {
    kind: String,
    device: Option<String>,
    payload: Payload,
}

impl Got {
    fn seq(&self) -> Option<u64> {
        self.payload.seq
    }
    fn bd_seq(&self) -> Option<u64> {
        self.payload
            .metrics
            .iter()
            .find_map(|m| match (&m.name, &m.value) {
                (Some(n), Some(metric::Value::LongValue(v))) if n == "bdSeq" => Some(*v),
                _ => None,
            })
    }
    fn doubles(&self) -> Vec<(u64, f64, bool)> {
        self.payload
            .metrics
            .iter()
            .filter_map(|m| match m.value {
                Some(metric::Value::DoubleValue(v)) => {
                    Some((m.alias.unwrap_or(0), v, m.is_historical.unwrap_or(false)))
                }
                _ => None,
            })
            .collect()
    }
}

fn decode(m: &Message) -> Got {
    let parts: Vec<&str> = m.topic.split('/').collect();
    assert_eq!(&parts[..2], ["spBv1.0", "acme-duisburg"], "{}", m.topic);
    assert_eq!(parts[3], "edge-01");
    assert!(!m.retain, "Sparkplug messages are never retained");
    Got {
        kind: parts[2].to_owned(),
        device: parts.get(4).map(|s| (*s).to_owned()),
        payload: Payload::from_bytes(&m.payload).unwrap(),
    }
}

impl Rig {
    fn take(&self) -> Vec<Got> {
        std::mem::take(&mut *self.sent.lock().unwrap())
            .iter()
            .map(decode)
            .collect()
    }
    fn raw(&self) -> Vec<Message> {
        self.sent.lock().unwrap().clone()
    }
    /// Lets the tasks run until nothing more happens (time is paused in these tests).
    async fn settle(&self) {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    async fn connect(&self) {
        self.link
            .send(LinkEvent::Connected {
                session_present: false,
            })
            .unwrap();
        self.settle().await;
    }
    /// Connects once and drops the connection again, so what is queued next is history.
    async fn connect_then_lose(&self) {
        self.connect().await;
        self.lose().await;
        self.take();
    }
    async fn lose(&self) {
        self.link
            .send(LinkEvent::Disconnected {
                reason: "lost".into(),
            })
            .unwrap();
        self.settle().await;
    }
    async fn feed(&self, s: Sample) {
        self.input.send(Input::Sample(s)).await.unwrap();
        self.settle().await;
    }
    fn status(&self) -> SinkStatus {
        self.status.borrow().clone()
    }
    async fn shutdown(self) -> (Vec<Got>, bool) {
        self.stop.send(true).unwrap();
        let sent = self.sent.clone();
        let disconnected = self.disconnected.clone();
        self.task.await.unwrap();
        let got = std::mem::take(&mut *sent.lock().unwrap())
            .iter()
            .map(decode)
            .collect();
        let d = *disconnected.lock().unwrap();
        (got, d)
    }
}

fn now_ms() -> i64 {
    i64::try_from(UtcTime::now().unix_nanos() / 1_000_000).unwrap()
}

fn kinds(got: &[Got]) -> Vec<&str> {
    got.iter().map(|g| g.kind.as_str()).collect()
}

#[tokio::test(start_paused = true)]
async fn will_for_the_first_connection_carries_the_start_bdseq() {
    let r = rig(1, true);
    drop(r.link.clone());
    let setup_will = {
        let s = Setup {
            topics: Topics::new("acme-duisburg", "edge-01").unwrap(),
            devices: Vec::new(),
            qos: 1,
            own_epoch: EP,
            bd_seq_start: BD,
            shutdown_grace: Duration::ZERO,
            delivery: delivery(),
            publish_latency: None,
        };
        s.will()
    };
    let g = decode(&setup_will);
    assert_eq!(
        (g.kind.as_str(), g.bd_seq(), g.seq()),
        ("NDEATH", Some(BD), None)
    );
    assert_eq!(setup_will.qos, 1);
}

#[tokio::test(start_paused = true)]
async fn births_come_before_data_and_live_data_is_not_historical() {
    let r = rig(1, true);
    r.connect().await;
    let births = r.take();
    assert_eq!(kinds(&births), ["NBIRTH", "DBIRTH"]);
    assert_eq!(births[0].bd_seq(), Some(BD));
    assert_eq!((births[0].seq(), births[1].seq()), (Some(0), Some(1)));
    assert_eq!(births[1].device.as_deref(), Some("line1.press"));
    let names: Vec<_> = births[1]
        .payload
        .metrics
        .iter()
        .map(|m| m.name.clone().unwrap())
        .collect();
    assert_eq!(names, ["speed", "temp"]);

    r.feed(sample("speed", 3.5, 1)).await;
    let data = r.take();
    assert_eq!(kinds(&data), ["DDATA"]);
    assert_eq!(data[0].seq(), Some(2));
    assert_eq!(data[0].doubles(), [(1, 3.5, false)]);
    assert_eq!(
        r.status().queue.depth,
        0,
        "acknowledged records leave the queue"
    );
    assert_eq!(r.status().acked, 1);
}

#[tokio::test(start_paused = true)]
async fn the_backlog_follows_the_births_as_historical_data_in_order() {
    let r = rig(1, true);
    r.connect_then_lose().await;
    for (i, v) in [1.0, 2.0, 3.0].into_iter().enumerate() {
        r.feed(sample("speed", v, i as u64 + 1)).await;
    }
    assert!(
        r.take().is_empty(),
        "nothing is sent while the broker is away"
    );
    assert_eq!(r.status().queue.depth, 3);

    r.connect().await;
    let got = r.take();
    assert_eq!(kinds(&got), ["NBIRTH", "DBIRTH", "DDATA", "DDATA", "DDATA"]);
    // The birth carries the newest value, not a historical one.
    assert_eq!(got[1].doubles(), [(1, 3.0, false)]);
    let hist: Vec<_> = got[2..].iter().flat_map(Got::doubles).collect();
    assert_eq!(hist, [(1, 1.0, true), (1, 2.0, true), (1, 3.0, true)]);
    let seqs: Vec<_> = got.iter().map(|g| g.seq().unwrap()).collect();
    assert_eq!(seqs, [0, 1, 2, 3, 4]);
    assert_eq!(r.status().queue.depth, 0);

    r.feed(sample("speed", 4.0, 4)).await;
    assert_eq!(
        r.take()[0].doubles(),
        [(1, 4.0, false)],
        "a record created while up is live"
    );
}

#[tokio::test(start_paused = true)]
async fn records_of_an_earlier_run_are_historical_even_on_the_first_connect() {
    let mut q = mem();
    let old = Reading {
        value: Some(Value::F64(9.0)),
        quality: Quality::Good,
        ts_ms: 1_600_000_000_000,
    };
    q.append(
        now_ms(),
        &record::encode(0xdead, 1, "line1.press", "speed", &old),
    )
    .unwrap();
    let r = rig_with(q, 1, true, delivery());
    r.connect().await;
    let got = r.take();
    assert_eq!(kinds(&got), ["NBIRTH", "DBIRTH", "DDATA"]);
    let m = &got[2].payload.metrics[0];
    assert_eq!(m.is_historical, Some(true));
    assert_eq!(
        m.timestamp,
        Some(1_600_000_000_000),
        "the original time is kept"
    );
}

#[tokio::test(start_paused = true)]
async fn a_reconnect_takes_a_new_bdseq_and_resends_unacknowledged_records_after_the_births() {
    let r = rig(1, false); // the broker never acknowledges
    r.connect().await;
    r.take();
    r.feed(sample("speed", 1.0, 1)).await;
    r.feed(sample("speed", 2.0, 2)).await;
    assert_eq!(kinds(&r.take()), ["DDATA", "DDATA"]);
    assert_eq!(r.status().queue.depth, 2, "no PUBACK, no removal");

    r.lose().await;
    {
        let wills = r.wills.lock().unwrap();
        assert_eq!(wills.len(), 1);
        let w = decode(&wills[0]);
        assert_eq!((w.kind.as_str(), w.bd_seq()), ("NDEATH", Some(BD + 1)));
        assert_eq!(wills[0].qos, 1);
    }
    r.connect().await;
    let got = r.take();
    assert_eq!(kinds(&got), ["NBIRTH", "DBIRTH", "DDATA", "DDATA"]);
    assert_eq!(got[0].bd_seq(), Some(BD + 1), "the NBIRTH matches the will");
    assert_eq!(got[0].seq(), Some(0));
    let again: Vec<_> = got[2..].iter().flat_map(Got::doubles).collect();
    assert_eq!(
        again,
        [(1, 1.0, true), (1, 2.0, true)],
        "resent inside the new session as history"
    );
    assert_eq!(r.status().bd_seq, BD + 1);
    assert_eq!(r.status().connects, 2);
}

#[tokio::test(start_paused = true)]
async fn qos_setting_applies_to_births_and_data() {
    for qos in [0u8, 1] {
        let r = rig(qos, true);
        r.connect().await;
        r.feed(sample("speed", 1.0, 1)).await;
        assert!(r.raw().iter().all(|m| m.qos == qos), "qos {qos}");
    }
}

#[tokio::test(start_paused = true)]
async fn historical_records_are_rate_limited_and_live_ones_are_not() {
    let r = rig_with(
        mem(),
        1,
        true,
        DeliverySettings {
            replay_max_msgs_per_s: 2,
            ..delivery()
        },
    );
    r.connect_then_lose().await;
    for i in 1..=6 {
        r.feed(sample("speed", f64::from(i as u32), i)).await;
    }
    r.connect().await;
    let first = r.take();
    let historical = first.iter().filter(|g| g.kind == "DDATA").count();
    assert_eq!(historical, 2, "the burst is the rate");
    tokio::time::sleep(Duration::from_secs(3)).await;
    r.settle().await;
    let rest = r.take();
    assert_eq!(rest.iter().filter(|g| g.kind == "DDATA").count(), 4);
    r.feed(sample("speed", 7.0, 7)).await;
    assert_eq!(r.take().len(), 1, "live data goes at once");
}

#[tokio::test(start_paused = true)]
async fn unknown_devices_metrics_and_types_are_counted_not_queued() {
    let r = rig(1, true);
    r.feed(sample("ghost", 1.0, 1)).await;
    r.feed(sample_at("line1/other", "speed", 1.0, 2, EP)).await;
    let s = Sample::new(SampleParts {
        point: PointId::new(
            AssetPath::parse(&hierarchy(), "line1/press").unwrap(),
            PointPath::parse("speed").unwrap(),
        ),
        value: Some(Value::I32(1)),
        quality: Quality::Good,
        quality_reason: None,
        source_ts: None,
        edge_ts: UtcTime::now(),
        seq: Seq::new(3).unwrap(),
        epoch: Epoch::from_u64(EP),
        source: SourceRef {
            connection: Segment::new("c").unwrap(),
            address: "a".into(),
        },
    })
    .unwrap();
    r.feed(s).await;
    assert_eq!(r.status().unmapped, 3);
    assert_eq!(r.status().queue.depth, 0);
}

#[tokio::test(start_paused = true)]
async fn a_bad_sample_is_sent_as_a_null_metric_with_quality_bad() {
    let r = rig(1, true);
    r.connect().await;
    r.take();
    let s = Sample::new(SampleParts {
        point: PointId::new(
            AssetPath::parse(&hierarchy(), "line1/press").unwrap(),
            PointPath::parse("speed").unwrap(),
        ),
        value: None,
        quality: Quality::Bad,
        quality_reason: Some(heptgon_core::quality::QualityReason::CommFailure),
        source_ts: None,
        edge_ts: UtcTime::now(),
        seq: Seq::new(1).unwrap(),
        epoch: Epoch::from_u64(EP),
        source: SourceRef {
            connection: Segment::new("c").unwrap(),
            address: "a".into(),
        },
    })
    .unwrap();
    r.feed(s).await;
    let got = r.take();
    let m = &got[0].payload.metrics[0];
    assert_eq!((m.is_null, m.value.is_none()), (Some(true), true));
    assert_eq!(m.datatype, Some(10));
}

#[tokio::test(start_paused = true)]
async fn clean_shutdown_sends_ndeath_with_the_same_bdseq_then_disconnects() {
    let r = rig(1, true);
    r.connect().await;
    r.take();
    r.feed(sample("speed", 1.0, 1)).await;
    r.take();
    let (got, disconnected) = r.shutdown().await;
    assert_eq!(kinds(&got), ["NDEATH"]);
    assert_eq!((got[0].bd_seq(), got[0].seq()), (Some(BD), None));
    assert!(disconnected);
}

#[tokio::test(start_paused = true)]
async fn shutdown_while_offline_keeps_the_queue_and_sends_nothing() {
    let r = rig(1, true);
    r.feed(sample("speed", 1.0, 1)).await;
    let (got, disconnected) = r.shutdown().await;
    assert!(got.is_empty());
    assert!(!disconnected);
}
