//! The Sparkplug B sink lifecycle and delivery loop (FR-S02, FR-S03, FR-S05, FR-R01, FR-R02,
//! ADR-0010, ADR-0014).
//!
//! One task owns the publishing. A second task only drives the MQTT event loop, so a full
//! request queue can never stop the connection from being serviced, and it sets the will with
//! the next `bdSeq` before each reconnect.
//!
//! * Every sample is appended to the sink's own durable queue, whether or not the broker is
//!   reachable. Connectors are never held back by a slow or absent broker.
//! * On every connection: NBIRTH, then a DBIRTH per device with the newest known values, and only
//!   then data (ADR-0014). `bdSeq` is the one in the will of that connection.
//! * Data is read from the oldest un-acked record. A record leaves the queue when the broker
//!   acknowledged it (QoS 1), or when the client wrote it (QoS 0): at-least-once for QoS 1.
//!   After a reconnect everything un-acked is sent again, inside the new session.
//! * A record is historical (`is_historical`) if it was queued before the current connection was
//!   established or by an earlier run of the daemon. Historical records are rate limited; live
//!   records are not.
//! * On shutdown the queue keeps what was not delivered. The sink sends NDEATH itself, so a host
//!   does not wait for the will, and disconnects cleanly.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use heptgon_buffer::{AppendOutcome, DropReason, Queue};
use heptgon_core::sample::Sample;
use heptgon_core::time::UtcTime;
use heptgon_mqtt::client::{Events, LinkError, LinkEvent, Publisher};
use heptgon_mqtt::message::Message;
use thiserror::Error;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::time::{Instant, MissedTickBehavior};
use tracing::warn;

use crate::mapping::Reading;
use crate::proto::{Payload, metric};
use crate::record;
use crate::session::{
    BD_SEQ_MODULUS, Datum, DeviceDef, NodeSession, REBIRTH, SessionError, ndeath_message,
};
use crate::topic::{Incoming, MessageType, Topics, device_id, parse_host_state, state_topic};

/// How the delivery loop reads the queue (ADR-0010).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeliverySettings {
    /// Records handed to the client and not yet acknowledged.
    pub window: usize,
    /// Historical records per second; `0` means unlimited. Live records are never limited.
    pub replay_max_msgs_per_s: u32,
    /// How often old records are expired.
    pub expire_every: Duration,
    /// How often the queue is synced to disk. `None` leaves it to the queue's own policy.
    pub sync_every: Option<Duration>,
}

impl Default for DeliverySettings {
    fn default() -> Self {
        Self {
            window: 32,
            replay_max_msgs_per_s: 10_000,
            expire_every: Duration::from_secs(1),
            sync_every: Some(Duration::from_secs(1)),
        }
    }
}

/// What the sink needs to know about the node.
#[derive(Debug, Clone)]
pub struct Setup {
    /// Topics of this edge node.
    pub topics: Topics,
    /// The devices (one per mapped asset) and their metrics.
    pub devices: Vec<DeviceDef>,
    /// QoS of births, data and the clean NDEATH (0 or 1). The will is always QoS 1.
    pub qos: u8,
    /// The epoch of this run (ADR-0007). Records of another epoch are history.
    pub own_epoch: u64,
    /// `bdSeq` of the first connection (0 to 255).
    pub bd_seq_start: u64,
    /// The primary host to wait for (FR-S05), if any.
    pub primary_host_id: Option<String>,
    /// At most one rebirth per this time. Further requests are counted and ignored (FR-S07).
    pub rebirth_min_interval: Duration,
    /// Time allowed for the broker to take the final messages on shutdown.
    pub shutdown_grace: Duration,
    /// Queue delivery settings.
    pub delivery: DeliverySettings,
    /// Receives the time from handing a record to the client until the broker acknowledged it.
    pub publish_latency: Option<Arc<heptgon_obs::Histogram>>,
}

impl Setup {
    /// The Last Will for the first connection: NDEATH with `bd_seq_start`.
    #[must_use]
    pub fn will(&self) -> Message {
        ndeath_message(&self.topics, self.bd_seq_start, 1)
    }
}

/// What flows into the sink.
#[derive(Debug, Clone)]
pub enum Input {
    /// A sample.
    Sample(Sample),
    /// The complete list of devices after a hot reload (ADR-0011). A device that is new is born; one
    /// whose metrics changed dies and is born again; one that is gone is retired once the data
    /// already queued for it has been sent. Other devices are not touched, and the node is not reborn.
    Devices(Vec<DeviceDef>),
    /// The connection of this device stopped: its DDEATH follows the data already queued for it.
    DeviceStopped(String),
    /// The connection of this device runs again: a pending DDEATH is cancelled, or the device is born again.
    DeviceRunning(String),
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
    /// A backlog is being delivered as historical data.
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
    /// Samples or records for a device, metric or type this node does not have. Dropped.
    pub unmapped: u64,
    /// NBIRTH messages sent (first birth and rebirths).
    pub births: u64,
    /// Rebirth commands carried out.
    pub rebirths_accepted: u64,
    /// Rebirth commands ignored because the last rebirth was too recent.
    pub rebirths_rate_limited: u64,
    /// Rebirth commands ignored because the node had not sent its births yet.
    pub rebirths_not_ready: u64,
    /// Commands ignored: every metric of an NCMD that is not a rebirth request, every `DCMD`,
    /// every command that cannot be decoded. There is no path that acts on them (FR-S07).
    pub ignored_commands: u64,
    /// The state of the primary host, `None` until it announced one or if none is configured.
    pub host_online: Option<bool>,
    /// The node is connected and waits for the primary host before it sends its births.
    pub awaiting_host: bool,
    /// `bdSeq` of the current connection.
    pub bd_seq: u64,
    /// The queue.
    pub queue: QueueStatus,
    /// The last connection problem, for logs and `status`. No credentials.
    pub last_error: Option<String>,
}

/// Why the sink stopped.
#[derive(Debug, Error)]
pub enum SinkError {
    /// The MQTT client is gone.
    #[error(transparent)]
    Link(#[from] LinkError),
    /// The queue failed in a way it could not turn into a counted drop.
    #[error(transparent)]
    Queue(#[from] heptgon_buffer::QueueError),
    /// A birth could not be built.
    #[error(transparent)]
    Session(#[from] SessionError),
    /// The primary host id cannot be used in a topic.
    #[error(transparent)]
    Topic(#[from] crate::topic::IdError),
}

/// Token bucket for historical records.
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

/// What is to be sent, in order: `seq` is given when a message is built.
enum Out {
    /// A message, and the id if it is a record of the queue.
    Message(Message, Option<u64>),
    /// Leave: the primary host is gone.
    Disconnect,
}

/// Largest command or host state that is read. A rebirth command has some 50 bytes.
const MAX_COMMAND: usize = 16 * 1024;
/// Commands and states that may wait. A client of the broker can send them faster than they are
/// handled.
const MAX_WAITING: usize = 64;
/// Host states that may wait, apart from the commands, so that commands cannot push them out.
const MAX_WAITING_STATES: usize = 8;
/// Time between two commands. Up to [`COMMAND_BURST`] may follow each other without it.
const COMMAND_INTERVAL: Duration = Duration::from_millis(100);
const COMMAND_BURST: u32 = 10;
/// A host time further ahead of the local clock than this is not remembered: every later state
/// would look older.
const HOST_CLOCK_TOLERANCE_MS: u64 = 300_000;

struct State<P: Publisher, Q: Queue> {
    setup: Setup,
    outbox: VecDeque<Out>,
    publisher: P,
    queue: Q,
    session: NodeSession,
    status: watch::Sender<SinkStatus>,
    connected: bool,
    /// Next queue id to hand to the client.
    next_read: u64,
    /// Ids handed to the client in order, and whether the broker acknowledged them.
    inflight: VecDeque<Inflight>,
    /// Ids from here on are live, below are historical. `u64::MAX` while the broker is unreachable.
    live_from: u64,
    bucket: Bucket,
    /// What the primary host last announced on this connection.
    host_online: Option<bool>,
    host_ts: Option<u64>,
    /// The NDEATH is queued: nothing may follow it on this connection.
    leaving: bool,
    last_rebirth: Option<Instant>,
    /// Deaths and retirements that wait until the records queued before them have been handed
    /// over, so a device never dies with data still waiting behind its DDEATH.
    pending: VecDeque<Pending>,
    /// Devices whose connection stopped: no DBIRTH until they run again.
    dead: HashSet<String>,
}

/// A DDEATH, and for a retirement the removal of the device, that waits for the queue.
struct Pending {
    /// Records with an id below this were queued before the request.
    boundary: u64,
    device: String,
    /// The device is gone for good (reload) instead of only stopped.
    retire: bool,
}

fn unix_ms() -> u64 {
    u64::try_from(UtcTime::now().unix_nanos().div_euclid(1_000_000)).unwrap_or(0)
}

fn now_ms() -> i64 {
    i64::try_from(unix_ms()).unwrap_or(i64::MAX)
}

impl<P: Publisher, Q: Queue> State<P, Q> {
    fn send(&mut self, message: Message) {
        self.outbox.push_back(Out::Message(message, None));
    }

    /// The client took the first of the outbox, or refused it. `true` if a record was refused, so
    /// that there is room for another one.
    fn sent(&mut self, result: Result<(), LinkError>) -> Result<bool, SinkError> {
        let Some(Out::Message(message, token)) = self.outbox.pop_front() else {
            return Ok(false);
        };
        match (result, token) {
            (Ok(()), token) => {
                self.status.send_modify(|s| s.published += 1);
                if let Some(entry) = self.inflight.iter_mut().find(|e| Some(e.id) == token) {
                    entry.sent = Instant::now();
                }
                Ok(false)
            }
            (Err(LinkError::TooLarge), Some(id)) => self.on_ack(id, true).map(|()| true),
            (Err(LinkError::TooLarge), None) => {
                warn!(topic = %message.topic, "a message is larger than the broker takes");
                self.status.send_modify(|s| {
                    s.rejected += 1;
                    s.last_error = Some("a birth is larger than the broker takes".into());
                });
                Ok(false)
            }
            (Err(e), _) => Err(e.into()),
        }
    }

    fn count_unmapped(&self) {
        self.status.send_modify(|s| s.unmapped += 1);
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

    /// A sample goes into the queue. Whether it can be sent now is decided by `deliver`.
    fn append(&mut self, sample: &Sample) -> Result<(), SinkError> {
        let Ok(device) = device_id(&sample.point().asset().to_string()) else {
            self.count_unmapped();
            return Ok(());
        };
        let metric = sample.point().point().to_string();
        let reading = Reading::from_sample(sample);
        let typed = self
            .session
            .metric_def(&device, &metric)
            .is_some_and(|def| {
                reading
                    .value
                    .as_ref()
                    .is_none_or(|v| v.data_type() == def.data_type)
            });
        if !typed {
            self.count_unmapped();
            return Ok(());
        }
        let bytes = record::encode(
            sample.epoch().as_u64(),
            sample.seq().get(),
            &device,
            &metric,
            &reading,
        );
        let ts =
            i64::try_from(sample.edge_ts().unix_nanos().div_euclid(1_000_000)).unwrap_or(i64::MAX);
        // The newest value is what a birth carries, whether or not the record is stored.
        self.session.observe(&device, &metric, reading);
        // A rejected record is counted by the queue and shows in the status.
        let _: AppendOutcome = self.queue.append(ts, &bytes)?;
        self.refresh_status();
        Ok(())
    }

    fn handle(&mut self, input: Input) -> Result<(), SinkError> {
        match input {
            Input::Sample(sample) => self.append(&sample),
            Input::Devices(list) => self.apply_devices(list),
            Input::DeviceStopped(device) => {
                self.request_death(&device, false);
                Ok(())
            }
            Input::DeviceRunning(device) => self.device_running(&device),
        }
    }

    fn boundary(&self) -> u64 {
        self.queue.stats().next_id
    }

    /// Queues a DDEATH (and, for `retire`, the removal) behind the data queued so far.
    fn request_death(&mut self, device: &str, retire: bool) {
        if !self.session.has_device(device) {
            return;
        }
        if let Some(p) = self.pending.iter_mut().find(|p| p.device == device) {
            p.retire |= retire;
            return;
        }
        let boundary = self.boundary();
        self.pending.push_back(Pending {
            boundary,
            device: device.to_owned(),
            retire,
        });
    }

    fn device_running(&mut self, device: &str) -> Result<(), SinkError> {
        // The stop was not carried out yet: the device never died.
        let before = self.pending.len();
        self.pending.retain(|p| p.device != device || p.retire);
        if self.pending.len() != before {
            return Ok(());
        }
        if self.dead.remove(device) && self.session.is_born() && self.session.has_device(device) {
            let m = self.session.dbirth(device, unix_ms())?;
            self.send(m);
        }
        Ok(())
    }

    /// Hot reload: new, changed and removed devices (ADR-0011). Other devices keep their
    /// aliases and the node is not reborn.
    fn apply_devices(&mut self, list: Vec<DeviceDef>) -> Result<(), SinkError> {
        let wanted: HashSet<&str> = list.iter().map(|d| d.id.as_str()).collect();
        for gone in self
            .session
            .device_ids()
            .into_iter()
            .filter(|id| !wanted.contains(id.as_str()))
        {
            self.request_death(&gone, true);
        }
        let now = unix_ms();
        for def in list {
            let known = self.session.device_def(&def.id);
            if known.as_ref() == Some(&def) {
                // Back after being retired: the retirement is cancelled.
                self.pending.retain(|p| p.device != def.id || !p.retire);
                continue;
            }
            // The device is reborn right now; a death that waited for the queue has no point.
            self.pending.retain(|p| p.device != def.id);
            let live = self.session.is_born() && !self.dead.contains(&def.id);
            if live && known.is_some() && self.session.device_is_born(&def.id) {
                let m = self.session.ddeath(&def.id, now)?;
                self.send(m);
            }
            let id = def.id.clone();
            self.session.upsert_device(def);
            if live {
                let m = self.session.dbirth(&id, now)?;
                self.send(m);
            }
        }
        Ok(())
    }

    /// Carries out the deaths whose data has been handed over (`handed`: every record below it).
    fn run_pending(&mut self, handed: u64) -> Result<(), SinkError> {
        while self.pending.front().is_some_and(|p| p.boundary <= handed) {
            let Some(p) = self.pending.pop_front() else {
                break;
            };
            if self.session.device_is_born(&p.device) {
                let m = self.session.ddeath(&p.device, unix_ms())?;
                self.send(m);
            }
            if p.retire {
                self.session.remove_device(&p.device);
                self.dead.remove(&p.device);
            } else {
                self.dead.insert(p.device);
            }
        }
        Ok(())
    }

    /// The broker connection came up with `bd_seq` in its will.
    async fn on_connected(&mut self, bd_seq: u64) -> Result<(), SinkError> {
        self.connected = true;
        let st = self.queue.stats();
        self.inflight.clear();
        self.outbox.clear();
        self.session.set_max_payload(self.publisher.max_payload());
        self.next_read = st.head_id;
        if self.live_from == u64::MAX {
            // Everything queued while the broker was away is history.
            self.live_from = st.next_id;
        }
        self.bucket = Bucket::new(self.setup.delivery.replay_max_msgs_per_s);
        self.session.begin_connection(bd_seq);
        // The retained STATE of the host arrives again after the subscription.
        self.host_online = None;
        self.host_ts = None;
        self.leaving = false;
        self.last_rebirth = None;
        self.status.send_modify(|s| {
            s.connected = true;
            s.connects += 1;
            s.bd_seq = bd_seq;
            s.last_error = None;
            s.host_online = None;
        });
        let qos = 1;
        self.publisher
            .subscribe(&self.setup.topics.node_topic(MessageType::NCmd), qos)
            .await?;
        self.publisher
            .subscribe(&self.setup.topics.device_command_filter(), qos)
            .await?;
        if let Some(host) = &self.setup.primary_host_id {
            self.publisher.subscribe(&state_topic(host)?, qos).await?;
        }
        self.try_birth()
    }

    /// Whether the node may send its births: no host configured, or the host is online.
    fn host_gate_open(&self) -> bool {
        self.setup.primary_host_id.is_none() || self.host_online == Some(true)
    }

    /// Sends the births if the node is connected, not yet born and the host (if any) is online.
    fn try_birth(&mut self) -> Result<(), SinkError> {
        if !self.connected || self.leaving || self.session.is_born() {
            return Ok(());
        }
        let waiting = !self.host_gate_open();
        self.status.send_modify(|s| s.awaiting_host = waiting);
        if waiting {
            return Ok(());
        }
        self.birth()
    }

    /// A message arrived on one of the subscriptions.
    fn on_message(&mut self, topic: &str, payload: &[u8]) -> Result<(), SinkError> {
        match self
            .setup
            .topics
            .classify(topic, self.setup.primary_host_id.as_deref())
        {
            Incoming::NodeCommand => self.on_node_command(payload),
            Incoming::DeviceCommand => {
                // Southbound is read-only: a device command is counted and dropped (FR-S07).
                warn!(
                    topic = %topic.chars().take(200).collect::<String>().escape_debug(),
                    "ignored a Sparkplug device command (read-only gateway)"
                );
                self.status.send_modify(|s| s.ignored_commands += 1);
                Ok(())
            }
            Incoming::HostState => self.on_host_state(payload),
            Incoming::Other => Ok(()),
        }
    }

    /// The one command the node accepts is `Node Control/Rebirth` = true. Everything else is
    /// counted and dropped; no value of the command is logged or acted on (FR-S07).
    fn on_node_command(&mut self, payload: &[u8]) -> Result<(), SinkError> {
        let command = (payload.len() <= MAX_COMMAND)
            .then(|| Payload::from_bytes(payload).ok())
            .flatten();
        let Some(command) = command else {
            warn!("ignored an NCMD that is too large or does not decode");
            self.status.send_modify(|s| s.ignored_commands += 1);
            return Ok(());
        };
        let mut rebirth = false;
        let mut ignored = 0_u64;
        let mut first = String::new();
        for m in &command.metrics {
            let wants = m.name.as_deref() == Some(REBIRTH)
                && m.value == Some(metric::Value::BooleanValue(true));
            if wants {
                rebirth = true;
            } else {
                if ignored == 0 {
                    first = m.name.as_deref().unwrap_or("").chars().take(64).collect();
                }
                ignored += 1;
            }
        }
        if ignored > 0 {
            warn!(ignored, first = %first.escape_debug(), "ignored NCMD metrics (only Node Control/Rebirth is accepted)");
            self.status.send_modify(|s| s.ignored_commands += ignored);
        }
        if rebirth {
            self.rebirth()?;
        }
        Ok(())
    }

    fn rebirth(&mut self) -> Result<(), SinkError> {
        if !self.session.is_born() {
            self.status.send_modify(|s| s.rebirths_not_ready += 1);
            return Ok(());
        }
        // Births that wait would only be sent twice.
        if self
            .outbox
            .iter()
            .any(|o| matches!(o, Out::Message(_, None)))
        {
            self.status.send_modify(|s| s.rebirths_rate_limited += 1);
            return Ok(());
        }
        let now = Instant::now();
        if let Some(last) = self.last_rebirth
            && now.duration_since(last) < self.setup.rebirth_min_interval
        {
            self.status.send_modify(|s| s.rebirths_rate_limited += 1);
            return Ok(());
        }
        self.last_rebirth = Some(now);
        self.status.send_modify(|s| s.rebirths_accepted += 1);
        self.birth()
    }

    fn on_host_state(&mut self, payload: &[u8]) -> Result<(), SinkError> {
        let Some(state) = parse_host_state(payload) else {
            warn!("ignored a primary host STATE that does not parse");
            return Ok(());
        };
        // An older announcement than the one already seen is a late delivery.
        if let (Some(new), Some(seen)) = (state.timestamp, self.host_ts)
            && new < seen
        {
            return Ok(());
        }
        if state
            .timestamp
            .is_some_and(|t| t <= unix_ms().saturating_add(HOST_CLOCK_TOLERANCE_MS))
        {
            self.host_ts = state.timestamp;
        }
        self.host_online = Some(state.online);
        self.status
            .send_modify(|s| s.host_online = Some(state.online));
        if state.online {
            return self.try_birth();
        }
        if self.session.is_born() {
            // The host is gone: say so, leave, and start a new session when it is back. Data
            // stays in the queue meanwhile.
            self.send(self.session.ndeath());
            // Nothing may follow the NDEATH on this connection.
            self.session.reset();
            self.outbox.push_back(Out::Disconnect);
            self.leaving = true;
        }
        Ok(())
    }

    /// NBIRTH and every DBIRTH, in that order, before any data.
    fn birth(&mut self) -> Result<(), SinkError> {
        let now = unix_ms();
        let nbirth = self.session.nbirth(now);
        self.send(nbirth);
        for device in self.session.device_ids() {
            // A device whose connection stopped stays out until it runs again.
            if !self.dead.contains(&device) {
                let m = self.session.dbirth(&device, now)?;
                self.send(m);
            }
        }
        self.status.send_modify(|s| s.births += 1);
        Ok(())
    }

    fn on_disconnected(&mut self, reason: String) {
        self.connected = false;
        self.live_from = u64::MAX;
        self.inflight.clear();
        self.outbox.clear();
        self.session.reset();
        self.status.send_modify(|s| {
            s.connected = false;
            s.last_error = Some(reason);
        });
        self.refresh_status();
    }

    /// Removes the acknowledged prefix of the in-flight records from the queue.
    fn release_acked(&mut self) -> Result<(), SinkError> {
        let mut upto = None;
        while let Some(&Inflight {
            id, acked: true, ..
        }) = self.inflight.front()
        {
            upto = Some(id);
            self.inflight.pop_front();
        }
        if let Some(u) = upto {
            self.queue.ack(u)?;
            self.refresh_status();
        }
        Ok(())
    }

    /// The broker acknowledged (or refused) record `id`.
    fn on_ack(&mut self, id: u64, rejected: bool) -> Result<(), SinkError> {
        if let Some(entry) = self.inflight.iter_mut().find(|e| e.id == id) {
            entry.acked = true;
            if rejected {
                self.status.send_modify(|s| s.rejected += 1);
            }
            if let Some(h) = &self.setup.publish_latency {
                h.observe(entry.sent.elapsed());
            }
            if !rejected {
                self.status.send_modify(|s| s.acked += 1);
            }
        }
        self.release_acked()
    }

    /// A record that will not be sent: it counts as done so the ones behind it can go.
    fn skip(&mut self, id: u64) {
        self.inflight.push_back(Inflight {
            id,
            acked: true,
            sent: Instant::now(),
        });
        self.next_read = id + 1;
    }

    /// Puts records in the outbox while the window has room and the devices are born. Returns
    /// how long to wait before historical records may go on, if the rate limit stopped the loop.
    fn deliver(&mut self) -> Result<Option<Duration>, SinkError> {
        if !self.connected || !self.session.is_born() {
            return Ok(None);
        }
        let window = self.setup.delivery.window.max(1);
        let mut wait = None;
        self.run_pending(self.next_read)?;
        'outer: while self.inflight.len() < window {
            let room = window - self.inflight.len();
            let records = self.queue.read(self.next_read, room)?;
            let exhausted = records.len() < room;
            for rec in &records {
                // Deaths that were requested before this record go out first.
                self.run_pending(rec.id)?;
                let Some(r) = record::decode(&rec.data) else {
                    // Not ours or damaged: nothing to send, nothing to keep.
                    self.status.send_modify(|s| s.bad_records += 1);
                    self.skip(rec.id);
                    continue;
                };
                if !self.session.has_metric(&r.device, &r.metric) {
                    // The device or metric was removed since the record was stored.
                    self.count_unmapped();
                    self.skip(rec.id);
                    continue;
                }
                if !self.session.device_is_born(&r.device) {
                    // Wait for its DBIRTH; nothing behind this record may overtake it.
                    break 'outer;
                }
                let historical = rec.id < self.live_from || r.ep != self.setup.own_epoch;
                if historical && let Err(w) = self.bucket.take() {
                    wait = Some(w);
                    break 'outer;
                }
                // Looked at before the message is built: a `seq` that is given and never sent makes
                // the host ask for a rebirth.
                if rec.data.len() + 256 > self.publisher.max_payload() {
                    self.status.send_modify(|s| s.rejected += 1);
                    self.skip(rec.id);
                    continue;
                }
                let datum = Datum {
                    metric: &r.metric,
                    reading: &r.reading,
                    historical,
                };
                let message = match self.session.ddata(&r.device, &[datum], unix_ms()) {
                    Ok(m) => m,
                    Err(SessionError::Map(_)) => {
                        // A value that cannot be mapped is dropped, counted, not retried.
                        self.count_unmapped();
                        self.skip(rec.id);
                        continue;
                    }
                    Err(e) => return Err(e.into()),
                };
                self.outbox.push_back(Out::Message(message, Some(rec.id)));
                self.inflight.push_back(Inflight {
                    id: rec.id,
                    acked: false,
                    sent: Instant::now(),
                });
                self.next_read = rec.id + 1;
            }
            if exhausted {
                break;
            }
        }
        self.run_pending(self.next_read)?;
        // An acked prefix (for example only skipped records) can be removed at once.
        self.release_acked()?;
        self.refresh_status();
        Ok(wait)
    }

    fn maintain(&mut self) -> Result<(), SinkError> {
        self.queue.expire(now_ms())?;
        self.refresh_status();
        Ok(())
    }
}

/// Hands `next` to the client. Nothing is lost if this is dropped before it ends.
async fn publish<P: Publisher>(publisher: &P, next: Option<&Out>) -> Result<(), LinkError> {
    match next {
        Some(Out::Message(message, Some(id))) => publisher.publish_tracked(message, *id).await,
        Some(Out::Message(message, None)) => publisher.publish(message).await,
        Some(Out::Disconnect) => {
            let _ = publisher.disconnect().await;
            Ok(())
        }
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
/// `queue` is this sink's own queue (FR-S06). Records it still holds on exit are delivered on the
/// next start. On exit NDEATH has been sent and the client disconnected cleanly (if the broker was
/// reachable).
///
/// The client must have been created with [`Setup::will`] as its Last Will.
///
/// # Errors
/// Returns an error if the queue fails, a birth cannot be built, or the MQTT client has shut down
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
    type Event = (LinkEvent, u64, Option<OwnedSemaphorePermit>);
    let (event_tx, mut event_rx) = mpsc::unbounded_channel::<Event>();
    let (command_tx, mut command_rx) =
        mpsc::unbounded_channel::<(String, Vec<u8>, OwnedSemaphorePermit)>();
    let waiting = Arc::new(Semaphore::new(MAX_WAITING));
    let states = Arc::new(Semaphore::new(MAX_WAITING_STATES));
    let host_id = setup.primary_host_id.clone();
    let pump_status = status.clone();
    let pump_topics = setup.topics.clone();
    let bd_start = setup.bd_seq_start;
    let pump = tokio::spawn(async move {
        let mut events = events;
        // `bdSeq` of the connection the next event belongs to. A failed attempt counts too: the
        // will it registered (if any) is gone, and the next attempt gets a new value.
        let mut bd = bd_start;
        loop {
            match events.next().await {
                LinkEvent::Other => {}
                LinkEvent::Disconnected { reason } => {
                    let finished = bd;
                    bd = (bd + 1) % BD_SEQ_MODULUS;
                    events.set_will(&ndeath_message(&pump_topics, bd, 1));
                    if event_tx
                        .send((LinkEvent::Disconnected { reason }, finished, None))
                        .is_err()
                    {
                        break;
                    }
                }
                LinkEvent::Message { topic, mut payload } => {
                    // One more byte than is read, so that it still counts as too large.
                    payload.truncate(MAX_COMMAND + 1);
                    payload.shrink_to_fit();
                    let is_state = matches!(
                        pump_topics.classify(&topic, host_id.as_deref()),
                        Incoming::HostState
                    );
                    let slots = if is_state { &states } else { &waiting };
                    let Ok(permit) = Arc::clone(slots).try_acquire_owned() else {
                        pump_status.send_modify(|s| s.ignored_commands += 1);
                        continue;
                    };
                    let gone = if is_state {
                        let message = LinkEvent::Message { topic, payload };
                        event_tx.send((message, bd, Some(permit))).is_err()
                    } else {
                        command_tx.send((topic, payload, permit)).is_err()
                    };
                    if gone {
                        break;
                    }
                }
                other => {
                    if event_tx.send((other, bd, None)).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let grace = setup.shutdown_grace;
    let delivery = setup.delivery;
    let mut expire = tokio::time::interval(delivery.expire_every.max(Duration::from_millis(10)));
    expire.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut sync_timer = delivery.sync_every.map(|d| {
        let mut t = tokio::time::interval(d.max(Duration::from_millis(10)));
        t.set_missed_tick_behavior(MissedTickBehavior::Delay);
        t
    });

    let stats = queue.stats();
    let session = NodeSession::new(
        setup.topics.clone(),
        setup.devices.clone(),
        setup.bd_seq_start,
        setup.qos,
    );
    let mut state = State {
        bucket: Bucket::new(delivery.replay_max_msgs_per_s),
        setup,
        outbox: VecDeque::new(),
        publisher,
        queue,
        session,
        status,
        connected: false,
        next_read: stats.head_id,
        inflight: VecDeque::new(),
        // Records of this run before the first connect are the first attempt, not history.
        // Whatever the queue held when it was opened is history (its epoch differs).
        live_from: stats.next_id,
        host_online: None,
        host_ts: None,
        leaving: false,
        last_rebirth: None,
        pending: VecDeque::new(),
        dead: HashSet::new(),
    };
    state
        .status
        .send_modify(|s| s.bd_seq = state.setup.bd_seq_start);
    state.refresh_status();
    let mut throttled: Option<Instant> = None;
    // When the command after the burst is due.
    let mut command_due = Instant::now();

    let result: Result<(), SinkError> = async {
        loop {
            tokio::select! {
                biased;
                () = shutdown_requested(&mut shutdown) => return Ok(()),
                event = event_rx.recv() => match event {
                    Some((LinkEvent::Connected { .. }, bd, _)) => {
                        state.on_connected(bd).await?;
                        throttled = state.deliver()?.map(|w| Instant::now() + w);
                    }
                    Some((LinkEvent::Disconnected { reason }, _, _)) => {
                        state.on_disconnected(reason);
                        throttled = None;
                    }
                    Some((LinkEvent::Delivered { token }, _, _)) => {
                        state.on_ack(token, false)?;
                        throttled = state.deliver()?.map(|w| Instant::now() + w);
                    }
                    Some((LinkEvent::Rejected { token }, _, _)) => {
                        state.on_ack(token, true)?;
                        throttled = state.deliver()?.map(|w| Instant::now() + w);
                    }
                    Some((LinkEvent::Message { topic, payload }, _, _)) => {
                        state.on_message(&topic, &payload)?;
                        throttled = state.deliver()?.map(|w| Instant::now() + w);
                    }
                    Some((LinkEvent::Other, _, _)) => {}
                    None => return Ok(()),
                },
                command = async {
                    let burst = COMMAND_INTERVAL * (COMMAND_BURST - 1);
                    if let Some(at) = command_due.checked_sub(burst) {
                        tokio::time::sleep_until(at).await;
                    }
                    command_rx.recv().await
                } => {
                    // The sender is gone only when the events are; that branch ends the loop.
                    let Some((topic, payload, _permit)) = command else { return Ok(()) };
                    command_due = command_due.max(Instant::now()) + COMMAND_INTERVAL;
                    state.on_message(&topic, &payload)?;
                    throttled = state.deliver()?.map(|w| Instant::now() + w);
                }
                () = sleep_or_pending(throttled), if throttled.is_some() => {
                    throttled = state.deliver()?.map(|w| Instant::now() + w);
                }
                _ = expire.tick() => state.maintain()?,
                // A failing sync (disk full) shows as `degraded` in the queue status; it is
                // retried on the next tick and never stops the sink.
                () = tick_or_pending(&mut sync_timer) => { let _ = state.queue.sync(); }
                taken = publish(&state.publisher, state.outbox.front()), if !state.outbox.is_empty() => {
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
                while !state.outbox.is_empty() || !state.inflight.is_empty() {
                    tokio::select! {
                        biased;
                        event = event_rx.recv() => match event {
                            Some((LinkEvent::Delivered { token }, _, _)) => {
                                let _ = state.on_ack(token, false);
                            }
                            Some((LinkEvent::Rejected { token }, _, _)) => {
                                let _ = state.on_ack(token, true);
                            }
                            Some((LinkEvent::Disconnected { .. }, _, _)) | None => break,
                            _ => {}
                        },
                        taken = publish(&state.publisher, state.outbox.front()) => {
                            if state.sent(taken).is_err() {
                                break;
                            }
                        }
                    }
                }
            })
            .await;
            let _ = tokio::time::timeout(grace, async {
                // If this fails the will covers it.
                if state.session.is_born()
                    && state
                        .publisher
                        .publish(&state.session.ndeath())
                        .await
                        .is_ok()
                {
                    state.status.send_modify(|s| s.published += 1);
                }
                let _ = state.publisher.disconnect().await;
                // Keep servicing the connection until the client reports it is closed.
                while let Some((e, _, _)) = event_rx.recv().await {
                    if matches!(e, LinkEvent::Disconnected { .. }) {
                        break;
                    }
                }
            })
            .await;
        }
    }
    // Whatever happened, make what is queued durable before the process goes away. A sync that
    // fails here (disk full) is not an error of the sink: the next start recovers from disk.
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
