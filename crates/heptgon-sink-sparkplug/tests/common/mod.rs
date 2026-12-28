//! Shared by the sink tests: a scripted MQTT client and a rig around `run`.
#![allow(dead_code, unreachable_pub, clippy::unwrap_used, clippy::expect_used)]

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
use heptgon_sink_sparkplug::mapping::MetricDef;
use heptgon_sink_sparkplug::proto::{Payload, metric};
use heptgon_sink_sparkplug::session::DeviceDef;
use heptgon_sink_sparkplug::sink::{DeliverySettings, Input, Setup, SinkStatus, run};
use heptgon_sink_sparkplug::topic::Topics;
use tokio::sync::{mpsc, watch};

pub const EP: u64 = 0x1111;
pub const BD: u64 = 40;

#[derive(Clone, Default)]
pub struct MockPublisher {
    pub sent: Arc<Mutex<Vec<Message>>>,
    pub disconnected: Arc<Mutex<bool>>,
    /// Where tracked publishes are acknowledged. `None` acknowledges nothing.
    pub acks: Option<mpsc::UnboundedSender<LinkEvent>>,
    pub subscriptions: Arc<Mutex<Vec<(String, u8)>>>,
    /// Largest payload that is taken.
    pub limit: Arc<Mutex<Option<usize>>>,
    /// Takes nothing, as a broker that stopped reading.
    pub stuck: Arc<Mutex<bool>>,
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
            let _ = tx.send(LinkEvent::Delivered { token });
        }
        Ok(())
    }
    async fn subscribe(&self, filter: &str, qos: u8) -> Result<(), LinkError> {
        self.subscriptions
            .lock()
            .unwrap()
            .push((filter.to_owned(), qos));
        Ok(())
    }
    async fn disconnect(&self) -> Result<(), LinkError> {
        *self.disconnected.lock().unwrap() = true;
        Ok(())
    }
}

pub struct MockEvents {
    pub rx: mpsc::UnboundedReceiver<LinkEvent>,
    pub wills: Arc<Mutex<Vec<Message>>>,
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

pub fn hierarchy() -> Hierarchy {
    Hierarchy::new(&[Level::Line, Level::Asset]).unwrap()
}

pub fn sample_at(asset: &str, point: &str, value: f64, seq: u64, epoch: u64) -> Sample {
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

pub fn sample(point: &str, value: f64, seq: u64) -> Sample {
    sample_at("line1/press", point, value, seq, EP)
}

pub fn def(name: &str) -> MetricDef {
    MetricDef {
        name: name.into(),
        data_type: DataType::Float64,
        unit: None,
        description: None,
        range: None,
    }
}

pub fn mem() -> MemQueue {
    MemQueue::new(QueueConfig {
        max_bytes: 1 << 20,
        max_age: Duration::from_secs(3600),
        overflow: Overflow::DropOldest,
    })
}

pub fn delivery() -> DeliverySettings {
    DeliverySettings {
        window: 8,
        replay_max_msgs_per_s: 0,
        expire_every: Duration::from_secs(1),
        sync_every: None,
    }
}

pub struct Rig {
    pub sent: Arc<Mutex<Vec<Message>>>,
    pub subscriptions: Arc<Mutex<Vec<(String, u8)>>>,
    pub wills: Arc<Mutex<Vec<Message>>>,
    pub disconnected: Arc<Mutex<bool>>,
    pub limit: Arc<Mutex<Option<usize>>>,
    pub stuck: Arc<Mutex<bool>>,
    pub link: mpsc::UnboundedSender<LinkEvent>,
    pub input: mpsc::Sender<Input>,
    pub stop: watch::Sender<bool>,
    pub status: watch::Receiver<SinkStatus>,
    pub task: tokio::task::JoinHandle<()>,
}

pub fn rig(qos: u8, auto_ack: bool) -> Rig {
    rig_with(mem(), qos, auto_ack, delivery())
}

pub fn rig_with<Q: Queue + Send + Sync + 'static>(
    queue: Q,
    qos: u8,
    auto_ack: bool,
    delivery: DeliverySettings,
) -> Rig {
    rig_full(queue, qos, auto_ack, delivery, None, Duration::from_secs(5))
}

/// A rig with a primary host and a rebirth interval.
pub fn rig_host(host: Option<&str>, rebirth_min_interval: Duration) -> Rig {
    rig_full(mem(), 1, true, delivery(), host, rebirth_min_interval)
}

pub fn setup(qos: u8, delivery: DeliverySettings, host: Option<&str>, interval: Duration) -> Setup {
    Setup {
        topics: Topics::new("acme-duisburg", "edge-01").unwrap(),
        devices: vec![DeviceDef {
            id: "line1.press".into(),
            metrics: vec![def("speed"), def("temp")],
        }],
        qos,
        own_epoch: EP,
        bd_seq_start: BD,
        primary_host_id: host.map(str::to_owned),
        rebirth_min_interval: interval,
        shutdown_grace: Duration::from_millis(50),
        delivery,
        publish_latency: None,
    }
}

pub fn rig_full<Q: Queue + Send + Sync + 'static>(
    queue: Q,
    qos: u8,
    auto_ack: bool,
    delivery: DeliverySettings,
    host: Option<&str>,
    interval: Duration,
) -> Rig {
    let setup = setup(qos, delivery, host, interval);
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
    let subscriptions = publisher.subscriptions.clone();
    let disconnected = publisher.disconnected.clone();
    let limit = publisher.limit.clone();
    let stuck = publisher.stuck.clone();
    let task = tokio::spawn(async move {
        run(
            setup, publisher, events, queue, input_rx, stop_rx, status_tx,
        )
        .await
        .unwrap();
    });
    Rig {
        sent,
        subscriptions,
        wills,
        disconnected,
        limit,
        stuck,
        link,
        input,
        stop,
        status,
        task,
    }
}

/// One decoded message.
#[derive(Debug)]
pub struct Got {
    pub kind: String,
    pub device: Option<String>,
    pub payload: Payload,
}

impl Got {
    pub fn seq(&self) -> Option<u64> {
        self.payload.seq
    }
    pub fn bd_seq(&self) -> Option<u64> {
        self.payload
            .metrics
            .iter()
            .find_map(|m| match (&m.name, &m.value) {
                (Some(n), Some(metric::Value::LongValue(v))) if n == "bdSeq" => Some(*v),
                _ => None,
            })
    }
    pub fn doubles(&self) -> Vec<(u64, f64, bool)> {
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

pub fn decode(m: &Message) -> Got {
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
    pub fn take(&self) -> Vec<Got> {
        std::mem::take(&mut *self.sent.lock().unwrap())
            .iter()
            .map(decode)
            .collect()
    }
    pub fn raw(&self) -> Vec<Message> {
        self.sent.lock().unwrap().clone()
    }
    /// Lets the tasks run until nothing more happens (time is paused in these tests).
    pub async fn settle(&self) {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    pub async fn connect(&self) {
        self.link
            .send(LinkEvent::Connected {
                session_present: false,
            })
            .unwrap();
        self.settle().await;
    }
    /// Connects once and drops the connection again, so what is queued next is history.
    pub async fn connect_then_lose(&self) {
        self.connect().await;
        self.lose().await;
        self.take();
    }
    pub async fn lose(&self) {
        self.link
            .send(LinkEvent::Disconnected {
                reason: "lost".into(),
            })
            .unwrap();
        self.settle().await;
    }
    pub async fn feed(&self, s: Sample) {
        self.input.send(Input::Sample(s)).await.unwrap();
        self.settle().await;
    }
    pub fn status(&self) -> SinkStatus {
        self.status.borrow().clone()
    }
    pub async fn shutdown(self) -> (Vec<Got>, bool) {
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

pub fn now_ms() -> i64 {
    i64::try_from(UtcTime::now().unix_nanos() / 1_000_000).unwrap()
}

pub fn kinds(got: &[Got]) -> Vec<&str> {
    got.iter().map(|g| g.kind.as_str()).collect()
}
