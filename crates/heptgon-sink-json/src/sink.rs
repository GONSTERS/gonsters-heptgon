//! The sink lifecycle and delivery loop (FR-J05, FR-J06, FR-R02, FR-R03, ADR-0005 section 6,
//! ADR-0006, ADR-0010).
//!
//! One task owns the publishing. A second task only drives the MQTT event loop, so a full
//! request queue can never stop the connection from being serviced. The first task never waits
//! for the client either: what is to be sent stands in a list of its own, and input, the timers
//! and the shutdown are served while the client takes nothing. Other sinks and the watchdog
//! depend on that.
//!
//! * Every sample is appended to the sink's own durable queue, whether or not the broker is
//!   reachable. Connectors are never held back by a slow or absent broker.
//! * While connected, the sink reads the queue from the oldest un-acked record, publishes up to
//!   `window` records, and removes a record only after the broker acknowledged it
//!   (at-least-once). After a reconnect everything un-acked is sent again.
//! * A record is a replay (`replay:true`, never retained) if it was queued before the current
//!   connection was established, or was created by an earlier run of the daemon. Replays are
//!   rate limited; live records are not.
//! * On every (re)connect the sink republishes node status, connection statuses, `meta`, then
//!   the latest sample of every point as retained state. When a backlog has been delivered it
//!   refreshes the retained state of points whose newest delivered record was a replay.
//! * The node status is republished every `heartbeat_s`.
//! * On shutdown the queue keeps what was not delivered. The sink publishes an explicit offline
//!   status and disconnects cleanly.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use heptgon_buffer::{AppendOutcome, DropReason, Queue};
use heptgon_connector_sdk::{AlarmReport, ConnectionState, StateChange};
use heptgon_core::hierarchy::{AssetPath, PointId};
use heptgon_core::names::Segment;
use heptgon_core::sample::Sample;
use heptgon_core::time::UtcTime;
use heptgon_core::topic::Namespace;
use thiserror::Error;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, MissedTickBehavior};

use crate::client::{Events, LinkError, LinkEvent, Publisher};
use crate::encode::{
    EncodeError, NodeInfo, OfflineReason, Options, PointMeta, SharedConfig, alarm_message,
    connection_event_message, connection_event_payload, connection_status_message,
    connection_status_payload, data_message, meta_message, node_offline_payload,
    node_online_payload, node_status_message,
};
use crate::message::Message;
use crate::record;

/// What the sink needs to know about the node.
#[derive(Debug, Clone)]
pub struct Setup {
    /// Topic namespace.
    pub ns: Namespace,
    /// Node identity.
    pub node: NodeInfo,
    /// Publication options.
    pub options: Options,
    /// Every configured point, for `meta`.
    pub points: Vec<PointMeta>,
    /// Every connection and the asset it maps to, for events.
    pub connections: Vec<ConnectionInfo>,
    /// Time allowed for the broker to take the final messages on shutdown.
    pub shutdown_grace: Duration,
    /// Queue delivery settings.
    pub delivery: DeliverySettings,
    /// Receives the time from handing a record to the client until the broker acknowledged it.
    pub publish_latency: Option<std::sync::Arc<heptgon_obs::Histogram>>,
}

/// How the delivery loop reads the queue (ADR-0010).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeliverySettings {
    /// Records handed to the client and not yet acknowledged.
    pub window: usize,
    /// Replay records per second; `0` means unlimited. Live records are never limited.
    pub replay_max_msgs_per_s: u32,
    /// How often old records are expired.
    pub expire_every: Duration,
    /// How often the queue is synced to disk. `None` leaves it to the queue's own policy.
    pub sync_every: Option<Duration>,
    /// Send the last value of every point again after a reconnect, as state. A broker needs it;
    /// an endpoint that takes each message once does not, and an active gateway with a standby
    /// switches it off (ADR-0010 section 5).
    pub republish_state: bool,
}

impl Default for DeliverySettings {
    fn default() -> Self {
        Self {
            window: 32,
            replay_max_msgs_per_s: 10_000,
            expire_every: Duration::from_secs(1),
            sync_every: Some(Duration::from_secs(1)),
            republish_state: true,
        }
    }
}

/// A connection and its asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionInfo {
    /// Connection id.
    pub id: Segment,
    /// The asset its points belong to.
    pub asset: AssetPath,
}

/// What flows into the sink.
#[derive(Debug, Clone)]
pub enum Input {
    /// A sample.
    Sample(Sample),
    /// A connection changed state.
    Connection(StateChange),
    /// An alarm of a source (FR-C10). Queued like a sample, never retained.
    Alarm(Box<AlarmReport>),
    /// The set of points or connections changed (hot reload, ADR-0011).
    Update(Update),
}

/// A change of the point and connection lists of a running sink.
#[derive(Debug, Clone, Default)]
pub struct Update {
    /// Points added or changed. Their `meta` is published again (retained).
    pub points: Vec<PointMeta>,
    /// Points removed. Old retained messages stay on the broker.
    pub removed_points: Vec<PointId>,
    /// Connections added or changed (asset mapping for events).
    pub connections: Vec<ConnectionInfo>,
    /// Connections removed.
    pub removed_connections: Vec<Segment>,
    /// New hashes of the shared config, told in the node status.
    pub shared: Option<SharedConfig>,
}

/// The queue, for the status API and metrics.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QueueStatus {
    /// Records stored and not yet acknowledged.
    pub depth: u64,
    /// Bytes stored.
    pub bytes: u64,
    /// Age of the oldest record in milliseconds, as of the last queue operation.
    pub oldest_age_ms: Option<u64>,
    /// Records dropped, by [`DropReason::index`].
    pub dropped: [u64; 5],
    /// Damaged records or segments skipped.
    pub corrupt_records: u64,
    /// A backlog is being delivered as replay.
    pub replaying: bool,
    /// The queue could not write its last record (disk full or I/O error).
    pub degraded: bool,
}

/// The sink's state, for the status API.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SinkStatus {
    /// Connected to the broker.
    pub connected: bool,
    /// Times the broker connection was (re)established.
    pub connects: u64,
    /// Messages handed to the MQTT client.
    pub published: u64,
    /// Queue records the broker acknowledged (and that were removed from the queue).
    pub acked: u64,
    /// Records the broker refused (MQTT 5 PUBACK failure). They are dropped.
    pub rejected: u64,
    /// Queue records that could not be decoded. They are dropped.
    pub bad_records: u64,
    /// The queue.
    pub queue: QueueStatus,
    /// The last connection problem, for logs and `status`. No credentials.
    pub last_error: Option<String>,
}

/// Why the sink stopped.
#[derive(Debug, Error)]
pub enum SinkError {
    /// A topic could not be built.
    #[error(transparent)]
    Encode(#[from] EncodeError),
    /// The MQTT client is gone.
    #[error(transparent)]
    Link(#[from] LinkError),
    /// The queue failed in a way it could not turn into a counted drop.
    #[error(transparent)]
    Queue(#[from] heptgon_buffer::QueueError),
}

/// Token bucket for replay records.
struct Bucket {
    rate: f64,
    tokens: f64,
    at: Instant,
}

impl Bucket {
    fn new(per_second: u32) -> Self {
        Self {
            rate: f64::from(per_second),
            tokens: f64::from(per_second.max(1)),
            at: Instant::now(),
        }
    }

    /// `Ok` if a record may go now, otherwise how long to wait.
    fn take(&mut self) -> Result<(), Duration> {
        if self.rate == 0.0 {
            return Ok(());
        }
        let now = Instant::now();
        let burst = self.rate.max(1.0);
        self.tokens = (self.tokens + (now - self.at).as_secs_f64() * self.rate).min(burst);
        self.at = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            Ok(())
        } else {
            Err(Duration::from_secs_f64((1.0 - self.tokens) / self.rate))
        }
    }
}

/// A record handed to the client.
struct Inflight {
    id: u64,
    acked: bool,
    sent: Instant,
}

/// What is to be sent, in order. State is built when its turn comes, so the list stays small.
enum Out {
    Node,
    Connection(Segment),
    Meta(Box<PointMeta>),
    /// The latest sample of a point, as state.
    Latest(PointId),
    Message(Message),
    /// A record of the queue, with its id.
    Record(Message, u64),
}

struct State<P: Publisher, Q: Queue> {
    setup: Setup,
    outbox: VecDeque<Out>,
    /// The first of the outbox, built.
    next: Option<(Message, Option<u64>)>,
    publisher: P,
    queue: Q,
    own_ep: u64,
    /// The newest sample per point and the queue id of its record (`None` if it was dropped).
    latest: HashMap<PointId, (Sample, Option<u64>)>,
    latest_topics: HashSet<String>,
    connections: HashMap<Segment, StateChange>,
    status: watch::Sender<SinkStatus>,
    connected: bool,
    /// Next queue id to hand to the client.
    next_read: u64,
    /// Ids handed to the client in order, and whether the broker acknowledged them.
    inflight: VecDeque<Inflight>,
    /// Ids from here on are live, below are replay. `u64::MAX` while the broker is unreachable.
    live_from: u64,
    /// Topic to live payload of the newest replayed record of each point (ADR-0010 section 5).
    refresh: HashMap<String, Vec<u8>>,
    bucket: Bucket,
}

fn now_ms() -> i64 {
    i64::try_from(UtcTime::now().unix_nanos() / 1_000_000).unwrap_or(i64::MAX)
}

impl<P: Publisher, Q: Queue> State<P, Q> {
    /// Puts the next message of the outbox at `next`.
    fn load(&mut self) -> Result<(), SinkError> {
        while self.next.is_none()
            && let Some(out) = self.outbox.pop_front()
        {
            self.next = self.build(out)?;
        }
        Ok(())
    }

    fn build(&self, out: Out) -> Result<Option<(Message, Option<u64>)>, SinkError> {
        let setup = &self.setup;
        let message = match out {
            Out::Node => {
                let payload = node_online_payload(&setup.node, UtcTime::now());
                node_status_message(&setup.ns, &setup.node, payload, &setup.options)?
            }
            Out::Connection(id) => match self.connections.get(&id) {
                Some(change) => self.connection_status(change)?,
                None => return Ok(None),
            },
            Out::Meta(meta) => meta_message(&setup.ns, &setup.node.node, &meta, &setup.options)?,
            Out::Latest(point) => match self.latest.get(&point) {
                // A record of this run that has not been sent yet goes out as live data itself;
                // sending the state as well would duplicate it.
                Some((_, Some(id))) if *id >= self.live_from => return Ok(None),
                // Live state, never a replay (ADR-0006 rule 7).
                Some((sample, _)) => data_message(&setup.ns, sample, false, &setup.options)?,
                None => return Ok(None),
            },
            Out::Message(message) => message,
            Out::Record(message, id) => return Ok(Some((message, Some(id)))),
        };
        Ok(Some((message, None)))
    }

    /// The client took the message at `next`, or refused it. `true` if a record was refused, so
    /// that there is room for another one.
    fn sent(&mut self, result: Result<(), LinkError>) -> Result<bool, SinkError> {
        let token = self.next.take().and_then(|(_, token)| token);
        match (result, token) {
            (Ok(()), token) => {
                self.status.send_modify(|s| s.published += 1);
                if let Some(entry) = self.inflight.iter_mut().find(|e| Some(e.id) == token) {
                    entry.sent = Instant::now();
                }
                Ok(false)
            }
            // A device can send a value that no broker takes. It must not stop the rest.
            (Err(LinkError::TooLarge), Some(id)) => self.on_ack(id, true).map(|()| true),
            (Err(LinkError::TooLarge), None) => {
                self.status.send_modify(|s| s.rejected += 1);
                Ok(false)
            }
            (Err(e), _) => Err(e.into()),
        }
    }

    fn refresh_status(&self) {
        let st = self.queue.stats();
        let age = st
            .oldest_ts_ms
            .map(|t| u64::try_from(now_ms().saturating_sub(t)).unwrap_or(0));
        let replaying =
            self.connected && st.depth > 0 && st.head_id < self.live_from.min(st.next_id);
        let queue = QueueStatus {
            depth: st.depth,
            bytes: st.bytes,
            oldest_age_ms: age,
            dropped: st.dropped,
            corrupt_records: st.corrupt_records,
            replaying,
            degraded: st.degraded,
        };
        self.status.send_if_modified(|s| {
            // The age changes every call; only report it when something else changed or it
            // moved by a second, so watchers are not woken for nothing.
            let same = s.queue.depth == queue.depth
                && s.queue.bytes == queue.bytes
                && s.queue.dropped == queue.dropped
                && s.queue.corrupt_records == queue.corrupt_records
                && s.queue.replaying == queue.replaying
                && s.queue.degraded == queue.degraded
                && s.queue.oldest_age_ms.unwrap_or(0) / 1000
                    == queue.oldest_age_ms.unwrap_or(0) / 1000;
            if !same {
                s.queue = queue;
            }
            !same
        });
    }

    fn connection_status(&self, change: &StateChange) -> Result<Message, SinkError> {
        let payload = connection_status_payload(
            &change.connection,
            change.state,
            change.since,
            UtcTime::now(),
            change.error_code,
        );
        Ok(connection_status_message(
            &self.setup.ns,
            &self.setup.node.node,
            &change.connection,
            payload,
            &self.setup.options,
        )?)
    }

    /// Everything the broker may have lost, in the order ADR-0005 prescribes.
    fn republish_all(&mut self) {
        self.outbox.push_back(Out::Node);
        let connections = self.connections.keys().cloned().map(Out::Connection);
        self.outbox.extend(connections);
        let meta = self.setup.points.iter().cloned();
        self.outbox.extend(meta.map(|m| Out::Meta(Box::new(m))));
        if self.setup.delivery.republish_state {
            self.outbox
                .extend(self.latest.keys().cloned().map(Out::Latest));
        }
    }

    /// A sample goes into the queue. Whether it can be sent now is decided by `deliver`.
    fn append(&mut self, sample: Sample) -> Result<(), SinkError> {
        let bytes = record::encode(&self.setup.ns, &sample, &self.setup.options)?;
        let ts = i64::try_from(sample.edge_ts().unix_nanos() / 1_000_000).unwrap_or(i64::MAX);
        // A rejected record is counted by the queue and shows in the status.
        let id = match self.queue.append(ts, &bytes)? {
            AppendOutcome::Stored(id) => Some(id),
            AppendOutcome::Rejected(_) => None,
        };
        if let Ok(m) = data_message(&self.setup.ns, &sample, false, &self.setup.options) {
            self.latest_topics.insert(m.topic);
        }
        self.latest.insert(sample.point().clone(), (sample, id));
        self.refresh_status();
        Ok(())
    }

    fn append_alarm(&mut self, report: &AlarmReport) -> Result<(), SinkError> {
        let Some(info) = self
            .setup
            .connections
            .iter()
            .find(|c| c.id == report.connection)
        else {
            return Ok(());
        };
        let bytes = record::encode_event(
            &alarm_message(&self.setup.ns, &info.asset, report, &self.setup.options)?,
            self.own_ep,
        );
        let ts = i64::try_from(report.edge_ts.unix_nanos() / 1_000_000).unwrap_or(i64::MAX);
        // A rejected record is counted by the queue and shows in the status.
        self.queue.append(ts, &bytes)?;
        self.refresh_status();
        Ok(())
    }

    fn connection_change(&mut self, change: StateChange) -> Result<(), SinkError> {
        let from = self
            .connections
            .get(&change.connection)
            .map_or(ConnectionState::Disconnected, |c| c.state);
        if self.connected {
            let status = self.connection_status(&change)?;
            self.outbox.push_back(Out::Message(status));
            if let Some(info) = self
                .setup
                .connections
                .iter()
                .find(|c| c.id == change.connection)
            {
                let payload = connection_event_payload(
                    &change.connection,
                    from,
                    change.state,
                    change.since,
                    change.error_code,
                );
                let m = connection_event_message(
                    &self.setup.ns,
                    &info.asset,
                    payload,
                    &self.setup.options,
                )?;
                self.outbox.push_back(Out::Message(m));
            }
        }
        // While the broker is away only the latest state is kept; it is published on connect.
        self.connections.insert(change.connection.clone(), change);
        Ok(())
    }

    fn apply_update(&mut self, update: Update) {
        for id in &update.removed_points {
            self.setup.points.retain(|p| &p.id != id);
            // The point is gone: nothing of it is republished on a reconnect.
            self.latest.remove(id);
        }
        for meta in update.points {
            match self.setup.points.iter_mut().find(|p| p.id == meta.id) {
                Some(slot) => *slot = meta.clone(),
                None => self.setup.points.push(meta.clone()),
            }
            if self.connected {
                self.outbox.push_back(Out::Meta(Box::new(meta)));
            }
        }
        for id in &update.removed_connections {
            self.setup.connections.retain(|c| &c.id != id);
            self.connections.remove(id);
        }
        if let Some(shared) = update.shared
            && self.setup.node.shared.as_ref() != Some(&shared)
        {
            self.setup.node.shared = Some(shared);
            if self.connected {
                self.outbox.push_back(Out::Node);
            }
        }
        for info in update.connections {
            match self.setup.connections.iter_mut().find(|c| c.id == info.id) {
                Some(slot) => *slot = info,
                None => self.setup.connections.push(info),
            }
        }
    }

    fn handle(&mut self, input: Input) -> Result<(), SinkError> {
        match input {
            Input::Sample(sample) => self.append(sample),
            Input::Connection(change) => self.connection_change(change),
            Input::Alarm(report) => self.append_alarm(&report),
            Input::Update(update) => {
                self.apply_update(update);
                Ok(())
            }
        }
    }

    /// The broker connection came up.
    fn on_connected(&mut self) {
        self.connected = true;
        self.status.send_modify(|s| {
            s.connected = true;
            s.connects += 1;
            s.last_error = None;
        });
        let st = self.queue.stats();
        self.inflight.clear();
        self.outbox.clear();
        self.next = None;
        self.refresh.clear();
        self.next_read = st.head_id;
        if self.live_from == u64::MAX {
            // Everything queued while the broker was away is history.
            self.live_from = st.next_id;
        }
        self.bucket = Bucket::new(self.setup.delivery.replay_max_msgs_per_s);
        self.republish_all();
    }

    fn on_disconnected(&mut self, reason: String) {
        self.connected = false;
        self.live_from = u64::MAX;
        self.inflight.clear();
        self.outbox.clear();
        self.next = None;
        self.status.send_modify(|s| {
            s.connected = false;
            s.last_error = Some(reason);
        });
        self.refresh_status();
    }

    /// The broker acknowledged (or refused) record `id`. Removes the acknowledged prefix.
    fn on_ack(&mut self, id: u64, rejected: bool) -> Result<(), SinkError> {
        if rejected {
            self.status.send_modify(|s| s.rejected += 1);
        }
        if let Some(entry) = self.inflight.iter_mut().find(|e| e.id == id) {
            entry.acked = true;
            if let Some(h) = &self.setup.publish_latency {
                h.observe(entry.sent.elapsed());
            }
            if !rejected {
                self.status.send_modify(|s| s.acked += 1);
            }
        }
        let mut upto = None;
        while let Some(&Inflight {
            id: i, acked: true, ..
        }) = self.inflight.front()
        {
            upto = Some(i);
            self.inflight.pop_front();
        }
        if let Some(u) = upto {
            self.queue.ack(u)?;
            self.refresh_status();
        }
        Ok(())
    }

    /// Puts records in the outbox while the window has room. Returns how long to wait before
    /// replay records may go on, if the rate limit stopped the loop.
    fn deliver(&mut self) -> Result<Option<Duration>, SinkError> {
        if !self.connected {
            return Ok(None);
        }
        let window = self.setup.delivery.window.max(1);
        let mut exhausted = false;
        let mut wait = None;
        'outer: while self.inflight.len() < window {
            let room = window - self.inflight.len();
            let records = self.queue.read(self.next_read, room)?;
            exhausted = records.len() < room;
            for rec in &records {
                let Some(r) = record::decode(&rec.data) else {
                    // Not ours or damaged: nothing to send, nothing to keep.
                    self.status.send_modify(|s| s.bad_records += 1);
                    self.inflight.push_back(Inflight {
                        id: rec.id,
                        acked: true,
                        sent: Instant::now(),
                    });
                    self.next_read = rec.id + 1;
                    continue;
                };
                let replay = rec.id < self.live_from || r.ep != self.own_ep;
                if replay && let Err(w) = self.bucket.take() {
                    wait = Some(w);
                    exhausted = false;
                    break 'outer;
                }
                let m = Message {
                    topic: r.topic.to_owned(),
                    payload: record::payload(&r, replay),
                    retain: self.setup.options.retain_data && !replay && !r.event,
                    qos: self.setup.options.qos,
                };
                self.inflight.push_back(Inflight {
                    id: rec.id,
                    acked: false,
                    sent: Instant::now(),
                });
                self.next_read = rec.id + 1;
                let topic = m.topic.clone();
                self.outbox.push_back(Out::Record(m, rec.id));
                if r.event {
                    // An event is no state: there is nothing to refresh.
                } else if replay {
                    // What an earlier run left is not put back: a warm standby may have
                    // published newer state while this process was down.
                    if r.ep == self.own_ep {
                        self.refresh.insert(topic, r.live_payload.to_vec());
                    }
                } else {
                    self.refresh.remove(&topic);
                }
            }
            if exhausted {
                break;
            }
        }
        // An empty acked prefix (for example only bad records) can be removed at once.
        let mut upto = None;
        while let Some(&Inflight {
            id: i, acked: true, ..
        }) = self.inflight.front()
        {
            upto = Some(i);
            self.inflight.pop_front();
        }
        if let Some(u) = upto {
            self.queue.ack(u)?;
        }
        if (exhausted || self.next_read >= self.live_from) && !self.refresh.is_empty() {
            self.flush_refresh();
        }
        self.refresh_status();
        Ok(wait)
    }

    /// The backlog has been handed over: put the newest replayed value of each point of this run
    /// back as retained state, unless there is a newer one already (ADR-0010 section 5).
    fn flush_refresh(&mut self) {
        let pending = std::mem::take(&mut self.refresh);
        if !self.setup.options.retain_data || !self.setup.delivery.republish_state {
            return;
        }
        for (topic, payload) in pending {
            if self.latest_topics.contains(&topic) {
                continue;
            }
            self.outbox.push_back(Out::Message(Message {
                topic,
                payload,
                retain: true,
                qos: self.setup.options.qos,
            }));
        }
    }

    fn maintain(&mut self) -> Result<(), SinkError> {
        self.queue.expire(now_ms())?;
        self.refresh_status();
        Ok(())
    }
}

/// Hands `next` to the client. Nothing is lost if this is dropped before it ends.
async fn publish<P: Publisher>(
    publisher: &P,
    next: Option<&(Message, Option<u64>)>,
) -> Result<(), LinkError> {
    match next {
        Some((message, Some(id))) => publisher.publish_tracked(message, *id).await,
        Some((message, None)) => publisher.publish(message).await,
        None => std::future::pending().await,
    }
}

async fn shutdown_requested(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|stop| *stop).await;
}

async fn tick_or_pending(timer: &mut Option<tokio::time::Interval>) {
    match timer {
        Some(t) => {
            t.tick().await;
        }
        None => std::future::pending().await,
    }
}

async fn sleep_or_pending(until: Option<Instant>) {
    match until {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending().await,
    }
}

/// Runs the sink until `shutdown` turns `true` or the input channel closes.
///
/// `queue` is this sink's own queue (FR-S06). Records it still holds on exit are delivered on
/// the next start. On exit the offline status has been published and the client disconnected
/// cleanly (if the broker was reachable).
///
/// # Errors
/// Returns an error if a topic is invalid, the queue fails, or the MQTT client has shut down
/// unexpectedly.
pub async fn run<P: Publisher, E: Events, Q: Queue + Send + Sync>(
    setup: Setup,
    publisher: P,
    events: E,
    queue: Q,
    mut input: mpsc::Receiver<Input>,
    mut shutdown: watch::Receiver<bool>,
    status: watch::Sender<SinkStatus>,
) -> Result<(), SinkError> {
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let pump = tokio::spawn(async move {
        let mut events = events;
        loop {
            match events.next().await {
                LinkEvent::Other | LinkEvent::Message { .. } => {}
                other => {
                    if event_tx.send(other).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let period = Duration::from_secs(u64::from(setup.node.heartbeat_s.max(1)));
    let grace = setup.shutdown_grace;
    let delivery = setup.delivery;
    let mut heartbeat = tokio::time::interval_at(Instant::now() + period, period);
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut expire = tokio::time::interval(delivery.expire_every.max(Duration::from_millis(10)));
    expire.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut sync_timer = delivery.sync_every.map(|d| {
        let mut t = tokio::time::interval(d.max(Duration::from_millis(10)));
        t.set_missed_tick_behavior(MissedTickBehavior::Delay);
        t
    });

    let stats = queue.stats();
    let mut state = State {
        own_ep: setup.node.epoch.as_u64(),
        bucket: Bucket::new(delivery.replay_max_msgs_per_s),
        setup,
        outbox: VecDeque::new(),
        next: None,
        publisher,
        queue,
        latest: HashMap::new(),
        latest_topics: HashSet::new(),
        connections: HashMap::new(),
        status,
        connected: false,
        next_read: stats.head_id,
        inflight: VecDeque::new(),
        // Records of this run before the first connect are the first attempt, not a replay.
        // Whatever the queue held when it was opened is history.
        live_from: stats.next_id,
        refresh: HashMap::new(),
    };
    state.refresh_status();
    let mut throttled: Option<Instant> = None;

    let result: Result<(), SinkError> = async {
        loop {
            state.load()?;
            tokio::select! {
                biased;
                () = shutdown_requested(&mut shutdown) => return Ok(()),
                event = event_rx.recv() => match event {
                    Some(LinkEvent::Connected { .. }) => {
                        state.on_connected();
                        throttled = state.deliver()?.map(|w| Instant::now() + w);
                    }
                    Some(LinkEvent::Disconnected { reason }) => {
                        state.on_disconnected(reason);
                        throttled = None;
                    }
                    Some(LinkEvent::Delivered { token }) => {
                        state.on_ack(token, false)?;
                        throttled = state.deliver()?.map(|w| Instant::now() + w);
                    }
                    Some(LinkEvent::Rejected { token }) => {
                        state.on_ack(token, true)?;
                        throttled = state.deliver()?.map(|w| Instant::now() + w);
                    }
                    Some(LinkEvent::Other | LinkEvent::Message { .. }) => {}
                    None => return Ok(()),
                },
                () = sleep_or_pending(throttled), if throttled.is_some() => {
                    throttled = state.deliver()?.map(|w| Instant::now() + w);
                }
                _ = heartbeat.tick(), if state.connected && state.outbox.is_empty() => {
                    state.outbox.push_back(Out::Node);
                }
                _ = expire.tick() => state.maintain()?,
                // A failing sync (disk full) shows as `degraded` in the queue status; it is
                // retried on the next tick and never stops the sink.
                () = tick_or_pending(&mut sync_timer) => { let _ = state.queue.sync(); }
                taken = publish(&state.publisher, state.next.as_ref()), if state.next.is_some() => {
                    if state.sent(taken)? && throttled.is_none() {
                        throttled = state.deliver()?.map(|w| Instant::now() + w);
                    }
                }
                next = input.recv() => match next {
                    Some(i) => {
                        state.handle(i)?;
                        if throttled.is_none() {
                            throttled = state.deliver()?.map(|w| Instant::now() + w);
                        }
                    }
                    None => return Ok(()),
                },
            }
        }
    }
    .await;

    if result.is_ok() {
        // Whatever the connectors produced last goes into the queue.
        while let Ok(pending) = input.try_recv() {
            let _ = state.handle(pending);
        }
        if state.connected {
            // The broker may be gone already; whatever is not delivered stays queued.
            let _ = state.deliver();
            // Give the broker a moment to take and acknowledge what is in flight.
            let _ = tokio::time::timeout(grace, async {
                while state.load().is_ok() && (state.next.is_some() || !state.inflight.is_empty()) {
                    tokio::select! {
                        biased;
                        event = event_rx.recv() => match event {
                            Some(LinkEvent::Delivered { token }) => {
                                let _ = state.on_ack(token, false);
                            }
                            Some(LinkEvent::Rejected { token }) => {
                                let _ = state.on_ack(token, true);
                            }
                            Some(LinkEvent::Disconnected { .. }) | None => break,
                            _ => {}
                        },
                        taken = publish(&state.publisher, state.next.as_ref()) => {
                            if state.sent(taken).is_err() {
                                break;
                            }
                        }
                    }
                }
            })
            .await;
            let payload = node_offline_payload(
                &state.setup.node,
                OfflineReason::Shutdown,
                Some(UtcTime::now()),
            );
            let offline = node_status_message(
                &state.setup.ns,
                &state.setup.node,
                payload,
                &state.setup.options,
            )?;
            // If this fails the will message covers it.
            let _ = tokio::time::timeout(grace, async {
                if state.publisher.publish(&offline).await.is_ok() {
                    state.status.send_modify(|s| s.published += 1);
                }
                let _ = state.publisher.disconnect().await;
                // Keep servicing the connection until the client reports it is closed.
                while let Some(e) = event_rx.recv().await {
                    if matches!(e, LinkEvent::Disconnected { .. }) {
                        break;
                    }
                }
            })
            .await;
        }
    }
    // Whatever happened, make what is queued durable before the process goes away.
    // A sync that fails here (disk full) is not an error of the sink: what could not be synced
    // is in the operating system's hands, and the next start recovers from what is on disk.
    let _ = state.queue.sync();
    pump.abort();
    state.status.send_modify(|s| s.connected = false);
    result?;
    Ok(())
}

/// Counters per [`DropReason`], for metrics.
#[must_use]
pub fn dropped_by_reason(status: &QueueStatus) -> [(DropReason, u64); 5] {
    DropReason::ALL.map(|r| (r, status.dropped[r.index()]))
}
