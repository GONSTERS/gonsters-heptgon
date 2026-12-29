//! Kafka: the messages of the JSON sink as records of one topic (ADR-0047).
//!
//! A transport for `heptgon_sink_json::sink::run`, like the HTTPS push. The record key is the
//! JSON UNS topic and the value its payload, so data, metadata, status and events all arrive.
//! Records of one key go to one partition, chosen as the Java client does. A message is
//! acknowledged once all in-sync replicas have it. The output creates no topic.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use heptgon_mqtt::client::{Events, LinkError, LinkEvent, Password, Publisher, TlsSettings};
use heptgon_mqtt::message::Message;
use rskafka::BackoffConfig;
use rskafka::chrono::{DateTime, Utc};
use rskafka::client::error::{Error, ProtocolError};
use rskafka::client::partition::{Compression, PartitionClient, UnknownTopicHandling};
use rskafka::client::{Client, ClientBuilder, Credentials, SaslConfig};
use rskafka::record::Record;
use tokio::sync::mpsc;
use tokio::time::timeout;

const QUEUE: usize = 1024;
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_LAST: Duration = Duration::from_secs(60);

/// How the user and password are shown to the broker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mechanism {
    /// `PLAIN`: the password itself, so use it with TLS.
    Plain,
    /// `SCRAM-SHA-256`.
    ScramSha256,
    /// `SCRAM-SHA-512`.
    ScramSha512,
}

/// A SASL login.
#[derive(Debug, Clone)]
pub struct Login {
    /// Mechanism the broker expects.
    pub mechanism: Mechanism,
    /// User name. It needs `Write` and `Describe` on the topic and nothing else.
    pub username: String,
    /// Its password.
    pub password: Password,
}

/// Where and how to produce.
#[derive(Debug, Clone)]
pub struct Options {
    /// Bootstrap brokers as `host:port`.
    pub brokers: Vec<String>,
    /// The topic, which must exist.
    pub topic: String,
    /// `Some`: TLS is required.
    pub tls: Option<TlsSettings>,
    /// `Some`: SASL authentication.
    pub login: Option<Login>,
    /// Most records in one request.
    pub batch_max: usize,
    /// Time for the connection and for one request.
    pub timeout: Duration,
}

/// Why the options cannot be used. Never holds a secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SettingsError(String);

/// `true` for a legal Kafka topic name.
#[must_use]
pub fn topic_name_ok(name: &str) -> bool {
    (1..=249).contains(&name.len())
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

#[derive(Clone)]
struct Target {
    brokers: Vec<String>,
    topic: String,
    tls: Option<Arc<rustls::ClientConfig>>,
    login: Option<Login>,
    timeout: Duration,
}

fn target(o: Options) -> Result<Target, SettingsError> {
    if !topic_name_ok(&o.topic) {
        return Err(SettingsError("the topic name is not usable".into()));
    }
    if o.brokers.is_empty() {
        return Err(SettingsError("no broker is given".into()));
    }
    let tls = match &o.tls {
        None => None,
        Some(settings) => Some(Arc::new(
            heptgon_sink_http::client_config(settings).map_err(|e| SettingsError(e.to_string()))?,
        )),
    };
    Ok(Target {
        brokers: o.brokers,
        topic: o.topic,
        tls,
        login: o.login,
        timeout: o.timeout,
    })
}

/// Checks the options without opening anything.
///
/// # Errors
/// Says which setting cannot be used.
pub fn check(options: Options) -> Result<(), SettingsError> {
    target(options).map(drop)
}

/// The broker's message can quote data or names, so only the error code is passed on.
fn reason(what: &str, e: &Error) -> String {
    match e {
        Error::ServerError { protocol_error, .. } => format!("{what}: {protocol_error:?}"),
        _ => format!("{what}: the broker cannot be reached or refuses the login"),
    }
}

/// `true` if the record itself is refused: sending it again would never work.
fn refuses_data(e: &Error) -> bool {
    matches!(
        e,
        Error::ServerError {
            protocol_error: ProtocolError::MessageTooLarge
                | ProtocolError::RecordListTooLarge
                | ProtocolError::InvalidRecord,
            ..
        }
    )
}

/// The hash of the Java client's default partitioner, so that consumers who compute the
/// partition of a key find the record there.
fn murmur2(data: &[u8]) -> u32 {
    const M: u32 = 0x5bd1_e995;
    let mut h = 0x9747_b28c ^ u32::try_from(data.len()).unwrap_or(u32::MAX);
    let (words, tail) = data.as_chunks::<4>();
    for w in words {
        let mut k = u32::from_le_bytes(*w).wrapping_mul(M);
        k ^= k >> 24;
        h = h.wrapping_mul(M) ^ k.wrapping_mul(M);
    }
    if !tail.is_empty() {
        for (i, byte) in tail.iter().enumerate() {
            h ^= u32::from(*byte) << (8 * i);
        }
        h = h.wrapping_mul(M);
    }
    h ^= h >> 13;
    h = h.wrapping_mul(M);
    h ^ (h >> 15)
}

fn partition_of(key: &[u8], partitions: usize) -> usize {
    (murmur2(key) & 0x7fff_ffff) as usize % partitions.max(1)
}

async fn open(target: &Target) -> Result<Vec<Arc<PartitionClient>>, String> {
    let mut builder = ClientBuilder::new(target.brokers.clone())
        .client_id("heptgon")
        // Without a deadline the library retries for ever and the outage is never reported.
        .backoff_config(BackoffConfig {
            deadline: Some(target.timeout),
            ..BackoffConfig::default()
        });
    if let Some(tls) = &target.tls {
        builder = builder.tls_config(Arc::clone(tls));
    }
    if let Some(login) = &target.login {
        let credentials =
            Credentials::new(login.username.clone(), login.password.expose().to_owned());
        builder = builder.sasl_config(match login.mechanism {
            Mechanism::Plain => SaslConfig::Plain(credentials),
            Mechanism::ScramSha256 => SaslConfig::ScramSha256(credentials),
            Mechanism::ScramSha512 => SaslConfig::ScramSha512(credentials),
        });
    }
    let client: Client = builder.build().await.map_err(|e| reason("connect", &e))?;
    let topics = client
        .list_topics()
        .await
        .map_err(|e| reason("connect", &e))?;
    let Some(topic) = topics.iter().find(|t| t.name == target.topic) else {
        return Err("connect: the topic does not exist or may not be described".into());
    };
    let mut partitions = Vec::with_capacity(topic.partitions.len());
    for id in &topic.partitions {
        partitions.push(Arc::new(
            client
                .partition_client(&target.topic, *id, UnknownTopicHandling::Error)
                .await
                .map_err(|e| reason("connect", &e))?,
        ));
    }
    if partitions.is_empty() {
        return Err("connect: the topic has no partition".into());
    }
    Ok(partitions)
}

/// A request also ends near this size: a large one can time out again and again.
const MAX_BATCH_BYTES: usize = 512 * 1024;

enum Item {
    Message(Vec<u8>, Vec<u8>, Option<u64>),
    Stop,
}

/// Puts messages into the next request.
#[derive(Clone)]
pub struct KafkaPublisher {
    tx: mpsc::Sender<Item>,
}

impl KafkaPublisher {
    async fn put(&self, item: Item) -> Result<(), LinkError> {
        self.tx.send(item).await.map_err(|_| LinkError::Closed)
    }

    async fn message(&self, m: &Message, token: Option<u64>) -> Result<(), LinkError> {
        self.put(Item::Message(
            m.topic.clone().into_bytes(),
            m.payload.clone(),
            token,
        ))
        .await
    }
}

impl Publisher for KafkaPublisher {
    async fn publish(&self, m: &Message) -> Result<(), LinkError> {
        self.message(m, None).await
    }

    async fn publish_tracked(&self, m: &Message, token: u64) -> Result<(), LinkError> {
        self.message(m, Some(token)).await
    }

    async fn disconnect(&self) -> Result<(), LinkError> {
        self.put(Item::Stop).await
    }
}

/// Records for one partition, in the order they were published.
struct Batch {
    partition: usize,
    records: Vec<(Record, Option<u64>)>,
}

impl Batch {
    fn tokens(&self) -> impl Iterator<Item = u64> + '_ {
        self.records.iter().filter_map(|(_, t)| *t)
    }
}

/// Runs the requests. Nothing goes out unless [`Events::next`] is being polled.
pub struct KafkaEvents {
    rx: mpsc::Receiver<Item>,
    target: Target,
    batch_max: usize,
    partitions: Vec<Arc<PartitionClient>>,
    ready: VecDeque<LinkEvent>,
    work: VecDeque<Batch>,
    wait: Duration,
    stopped: bool,
}

/// A transport and its event stream.
///
/// # Errors
/// The options cannot be used.
pub fn connect(options: Options) -> Result<(KafkaPublisher, KafkaEvents), SettingsError> {
    let batch_max = options.batch_max.max(1);
    let (tx, rx) = mpsc::channel(QUEUE);
    let events = KafkaEvents {
        rx,
        target: target(options)?,
        batch_max,
        partitions: Vec::new(),
        ready: VecDeque::new(),
        work: VecDeque::new(),
        wait: Duration::ZERO,
        stopped: false,
    };
    Ok((KafkaPublisher { tx }, events))
}

impl KafkaEvents {
    async fn gather(&mut self) {
        let Some(first) = self.rx.recv().await else {
            self.stopped = true;
            return;
        };
        let mut by_partition: BTreeMap<usize, Vec<(Record, Option<u64>)>> = BTreeMap::new();
        let now = now();
        let mut count = 0;
        let mut bytes = 0;
        let mut next = Some(first);
        while let Some(item) = next.take() {
            match item {
                Item::Message(key, value, token) => {
                    bytes += key.len() + value.len();
                    let partition = partition_of(&key, self.partitions.len());
                    // The time of sending: retention by the source time would delete a replay.
                    let record = Record {
                        key: Some(key),
                        value: Some(value),
                        headers: BTreeMap::new(),
                        timestamp: now,
                    };
                    by_partition
                        .entry(partition)
                        .or_default()
                        .push((record, token));
                    count += 1;
                }
                Item::Stop => {
                    self.stopped = true;
                    break;
                }
            }
            if count < self.batch_max && bytes < MAX_BATCH_BYTES {
                next = self.rx.try_recv().ok();
            }
        }
        self.work.extend(
            by_partition
                .into_iter()
                .map(|(partition, records)| Batch { partition, records }),
        );
    }

    fn lost(&mut self, reason: String) {
        self.partitions.clear();
        self.work.clear();
        self.wait = (self.wait * 2).clamp(RETRY_FIRST, RETRY_LAST);
        self.ready.push_back(LinkEvent::Disconnected { reason });
    }

    async fn send(&mut self, mut batch: Batch) {
        let Some(partition) = self.partitions.get(batch.partition) else {
            return;
        };
        let records = batch.records.iter().map(|(r, _)| r.clone()).collect();
        let outcome = timeout(
            self.target.timeout,
            partition.produce(records, Compression::NoCompression),
        )
        .await;
        match outcome {
            Ok(Ok(_)) => {
                self.wait = Duration::ZERO;
                self.ready
                    .extend(batch.tokens().map(|token| LinkEvent::Delivered { token }));
            }
            // Halve until the record that is refused stands alone.
            Ok(Err(e)) if refuses_data(&e) && batch.records.len() > 1 => {
                let rest = batch.records.split_off(batch.records.len() / 2);
                self.work.push_front(Batch {
                    partition: batch.partition,
                    records: rest,
                });
                self.work.push_front(batch);
            }
            Ok(Err(e)) if refuses_data(&e) => {
                self.ready
                    .extend(batch.tokens().map(|token| LinkEvent::Rejected { token }));
            }
            Ok(Err(e)) => self.lost(reason("produce", &e)),
            Err(_) => self.lost("produce: no answer in time".into()),
        }
    }
}

impl Events for KafkaEvents {
    async fn next(&mut self) -> LinkEvent {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return event;
            }
            if let Some(batch) = self.work.pop_front() {
                self.send(batch).await;
                continue;
            }
            if self.stopped {
                self.stopped = false;
                self.rx.close();
                self.ready.push_back(LinkEvent::Disconnected {
                    reason: "stopped".into(),
                });
                continue;
            }
            if self.rx.is_closed() && self.rx.is_empty() {
                std::future::pending::<()>().await;
            }
            if !self.partitions.is_empty() {
                self.gather().await;
                continue;
            }
            tokio::time::sleep(self.wait).await;
            match timeout(self.target.timeout, open(&self.target)).await {
                Ok(Ok(partitions)) => {
                    // What was queued for the lost link is sent again by the sink.
                    while let Ok(item) = self.rx.try_recv() {
                        self.stopped |= matches!(item, Item::Stop);
                    }
                    self.partitions = partitions;
                    return LinkEvent::Connected {
                        session_present: false,
                    };
                }
                Ok(Err(why)) => self.lost(why),
                Err(_) => self.lost("connect: no answer in time".into()),
            }
        }
    }
}

/// The time of a record. From the standard clock: `chrono` comes only through `rskafka`.
fn now() -> DateTime<Utc> {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    DateTime::from_timestamp_millis(i64::try_from(since.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// The values of `org.apache.kafka.common.utils.UtilsTest.testMurmur2`.
    #[test]
    fn keys_hash_as_in_the_java_client() {
        for (key, expected) in [
            ("21", -973_932_308_i32),
            ("foobar", -790_332_482),
            ("a-little-bit-long-string", -985_981_536),
            ("a-little-bit-longer-string", -1_486_304_829),
            (
                "lkjh234lh9fiuh90y23oiuhsafujhadof229phr9h19h89h8",
                -58_897_971,
            ),
        ] {
            assert_eq!(murmur2(key.as_bytes()).cast_signed(), expected, "{key}");
        }
        assert_eq!(murmur2(b"abc").cast_signed(), 479_470_107);
    }

    #[test]
    fn only_legal_topic_names_are_taken() {
        for good in ["heptgon", "plant.line-1_data"] {
            assert!(topic_name_ok(good), "{good}");
        }
        for bad in ["", ".", "..", "a/b", "a b", &"x".repeat(250)] {
            assert!(!topic_name_ok(bad), "{bad}");
        }
    }

    #[test]
    fn debug_of_the_options_hides_the_password() {
        let login = Login {
            mechanism: Mechanism::Plain,
            username: "u".into(),
            password: Password::new("hunter2".into()),
        };
        assert!(!format!("{login:?}").contains("hunter2"));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod batch_tests {
    use super::*;

    #[test]
    fn a_batch_of_large_values_ends_early() {
        let (publisher, mut events) = connect(Options {
            brokers: vec!["127.0.0.1:9092".into()],
            topic: "t".into(),
            tls: None,
            login: None,
            batch_max: 100,
            timeout: Duration::from_secs(1),
        })
        .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        events.partitions.clear();
        runtime.block_on(async {
            for _ in 0..3 {
                let value = vec![0; MAX_BATCH_BYTES];
                let item = Item::Message(b"k".to_vec(), value, None);
                publisher.tx.send(item).await.unwrap();
            }
            events.gather().await;
        });
        assert_eq!(events.work[0].records.len(), 1);
    }
}
