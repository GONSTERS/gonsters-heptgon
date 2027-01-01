//! AMQP 0-9-1, as RabbitMQ speaks it: every message of the JSON sink, published to an exchange.
//!
//! A transport for `heptgon_sink_json::sink::run`. The routing key is the topic with `.` in place
//! of `/`, so a topic exchange filters by hierarchy. Messages are persistent, and a message is
//! acknowledged once the broker confirmed it. The output declares nothing: the exchange has to
//! exist, and the broker drops what no queue is bound for.

use std::collections::VecDeque;
use std::time::Duration;

use heptgon_mqtt::client::{Events, LinkError, LinkEvent, Password, Publisher, TlsSettings};
use heptgon_mqtt::message::Message;
use lapin::options::{BasicPublishOptions, ConfirmSelectOptions};
use lapin::tcp::OwnedTLSConfig;
use lapin::uri::{AMQPAuthority, AMQPScheme, AMQPUri, AMQPUserInfo};
use lapin::{BasicProperties, Channel, Confirmation, Connection, ConnectionProperties};
use tokio::sync::mpsc;
use tokio::time::timeout;

const QUEUE: usize = 1024;
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_LAST: Duration = Duration::from_secs(60);
/// The longest routing key of the protocol.
const KEY_MAX: usize = 255;

/// Where and how to publish.
#[derive(Debug, Clone)]
pub struct Options {
    /// Server name or address.
    pub host: String,
    /// Server port.
    pub port: u16,
    /// Virtual host.
    pub vhost: String,
    /// An existing exchange; empty is the default exchange.
    pub exchange: String,
    /// User name. With `password`; without both the broker's `guest` is used.
    pub username: Option<String>,
    /// Its password.
    pub password: Option<Password>,
    /// `Some`: TLS. Its CA certificates are trusted in addition to the system's. A client
    /// certificate cannot be used.
    pub tls: Option<TlsSettings>,
    /// Most messages that wait for their confirmation together.
    pub batch_max: usize,
    /// Time for the connection and for one batch.
    pub timeout: Duration,
}

/// Why the options cannot be used. Never holds a secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SettingsError(String);

struct Target {
    uri: AMQPUri,
    ca: Option<String>,
    exchange: String,
    timeout: Duration,
}

fn target(o: Options) -> Result<Target, SettingsError> {
    let bad = |why: &str| SettingsError(why.to_owned());
    if o.exchange.len() > KEY_MAX {
        return Err(bad("the exchange name is too long"));
    }
    let mut ca = None;
    if let Some(tls) = &o.tls {
        if tls.identity.is_some() {
            return Err(bad("a client certificate is not supported for AMQP"));
        }
        // Reads the certificates now, so that a bad file is found before the start.
        heptgon_sink_http::client_config(tls).map_err(|e| SettingsError(e.to_string()))?;
        ca = match &tls.ca_pem {
            None => None,
            Some(pem) => Some(
                String::from_utf8(pem.clone())
                    .map_err(|_| bad("ca_file is not a PEM certificate file"))?,
            ),
        };
    }
    let userinfo = match (o.username, o.password) {
        (Some(username), Some(password)) => AMQPUserInfo {
            username,
            password: password.expose().to_owned(),
        },
        _ => AMQPUserInfo::default(),
    };
    Ok(Target {
        uri: AMQPUri {
            scheme: if o.tls.is_some() {
                AMQPScheme::AMQPS
            } else {
                AMQPScheme::AMQP
            },
            authority: AMQPAuthority {
                userinfo,
                host: o.host,
                port: o.port,
            },
            vhost: o.vhost,
            query: Default::default(),
        },
        ca,
        exchange: o.exchange,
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

/// The routing key of a topic; `None` if it is too long for the protocol.
fn routing_key(topic: &str) -> Option<String> {
    let key = topic.replace('/', ".");
    (key.len() <= KEY_MAX).then_some(key)
}

/// The broker's text can quote names, so only its number is passed on.
fn reason(what: &str, e: &lapin::Error) -> String {
    match e.kind() {
        lapin::ErrorKind::ProtocolError(broker) => {
            format!("{what}: AMQP error {}", broker.get_id())
        }
        _ => format!("{what}: the broker cannot be reached or refused the connection"),
    }
}

async fn open(target: &Target) -> Result<(Connection, Channel), lapin::Error> {
    let tls = OwnedTLSConfig {
        identity: None,
        cert_chain: target.ca.clone(),
    };
    let properties = ConnectionProperties::default().with_connection_name("heptgon".into());
    let connection = Connection::connect_uri_with_config(
        target.uri.clone(),
        properties,
        tls,
        lapin::runtime::default_runtime()?,
    )
    .await?;
    let channel = connection.create_channel().await?;
    channel
        .confirm_select(ConfirmSelectOptions::default())
        .await?;
    Ok((connection, channel))
}

enum Item {
    /// Routing key, payload and token.
    Message(Option<String>, Vec<u8>, Option<u64>),
    Stop,
}

/// Puts messages into the next batch.
#[derive(Clone)]
pub struct AmqpPublisher {
    tx: mpsc::Sender<Item>,
}

impl AmqpPublisher {
    async fn put(&self, item: Item) -> Result<(), LinkError> {
        self.tx.send(item).await.map_err(|_| LinkError::Closed)
    }

    async fn message(&self, m: &Message, token: Option<u64>) -> Result<(), LinkError> {
        self.put(Item::Message(
            routing_key(&m.topic),
            m.payload.clone(),
            token,
        ))
        .await
    }
}

impl Publisher for AmqpPublisher {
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

/// Publishes. Nothing goes out unless [`Events::next`] is being polled.
pub struct AmqpEvents {
    rx: mpsc::Receiver<Item>,
    target: Target,
    batch_max: usize,
    link: Option<(Connection, Channel)>,
    ready: VecDeque<LinkEvent>,
    wait: Duration,
    stopped: bool,
}

/// A transport and its event stream.
///
/// # Errors
/// The options cannot be used.
pub fn connect(options: Options) -> Result<(AmqpPublisher, AmqpEvents), SettingsError> {
    let batch_max = options.batch_max.max(1);
    let (tx, rx) = mpsc::channel(QUEUE);
    let events = AmqpEvents {
        rx,
        target: target(options)?,
        batch_max,
        link: None,
        ready: VecDeque::new(),
        wait: Duration::ZERO,
        stopped: false,
    };
    Ok((AmqpPublisher { tx }, events))
}

/// Publishes a batch and waits for the confirmations. `Ok` holds the events of those that are
/// settled.
async fn publish(
    channel: &Channel,
    exchange: &str,
    batch: Vec<(Option<String>, Vec<u8>, Option<u64>)>,
) -> Result<Vec<LinkEvent>, String> {
    let failed = |e: lapin::Error| reason("publish", &e);
    let mut events = Vec::new();
    let mut waiting = Vec::new();
    for (key, payload, token) in batch {
        let Some(key) = key else {
            events.extend(token.map(|token| LinkEvent::Rejected { token }));
            continue;
        };
        let properties = BasicProperties::default()
            .with_content_type("application/json".into())
            .with_delivery_mode(2);
        let confirm = channel
            .basic_publish(
                exchange.into(),
                key.into(),
                BasicPublishOptions::default(),
                &payload,
                properties,
            )
            .await
            .map_err(failed)?;
        waiting.push((confirm, token));
    }
    for (confirm, token) in waiting {
        match confirm.await.map_err(failed)? {
            Confirmation::Ack(_) => {
                events.extend(token.map(|token| LinkEvent::Delivered { token }))
            }
            // The broker could not take it now, for example a full queue: sent again later.
            _ => return Err("publish: the broker did not confirm".into()),
        }
    }
    Ok(events)
}

impl AmqpEvents {
    fn lost(&mut self, reason: String) {
        self.link = None;
        self.wait = (self.wait * 2).clamp(RETRY_FIRST, RETRY_LAST);
        self.ready.push_back(LinkEvent::Disconnected { reason });
    }

    /// Takes what is waiting and publishes it.
    async fn send(&mut self, first: Item) {
        let mut batch = Vec::new();
        let mut next = Some(first);
        while let Some(item) = next.take() {
            match item {
                Item::Message(key, payload, token) => batch.push((key, payload, token)),
                Item::Stop => {
                    self.stopped = true;
                    break;
                }
            }
            if batch.len() < self.batch_max {
                next = self.rx.try_recv().ok();
            }
        }
        let Some((_, channel)) = &self.link else {
            return;
        };
        let sent = publish(channel, &self.target.exchange, batch);
        match timeout(self.target.timeout, sent).await {
            Ok(Ok(events)) => {
                self.wait = Duration::ZERO;
                self.ready.extend(events);
            }
            Ok(Err(why)) => self.lost(why),
            Err(_) => self.lost("publish: no confirmation in time".into()),
        }
    }
}

impl Events for AmqpEvents {
    async fn next(&mut self) -> LinkEvent {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return event;
            }
            if self.stopped {
                self.stopped = false;
                self.rx.close();
                return LinkEvent::Disconnected {
                    reason: "stopped".into(),
                };
            }
            if self.rx.is_closed() && self.rx.is_empty() {
                std::future::pending::<()>().await;
            }
            if self.link.is_some() {
                match self.rx.recv().await {
                    Some(item) => self.send(item).await,
                    None => self.stopped = true,
                }
                continue;
            }
            tokio::time::sleep(self.wait).await;
            match timeout(self.target.timeout, open(&self.target)).await {
                Ok(Ok(link)) => {
                    // What was queued for the lost link is sent again by the sink.
                    while let Ok(item) = self.rx.try_recv() {
                        self.stopped |= matches!(item, Item::Stop);
                    }
                    self.link = Some(link);
                    return LinkEvent::Connected {
                        session_present: false,
                    };
                }
                Ok(Err(e)) => {
                    let why = reason("connect", &e);
                    self.lost(why);
                }
                Err(_) => self.lost("connect: no answer in time".into()),
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use heptgon_mqtt::client::ClientIdentity;

    fn options(tls: Option<TlsSettings>) -> Options {
        Options {
            host: "broker".into(),
            port: 5671,
            vhost: "/".into(),
            exchange: "amq.topic".into(),
            username: Some("u".into()),
            password: Some(Password::new("p".into())),
            tls,
            batch_max: 10,
            timeout: Duration::from_secs(1),
        }
    }

    #[test]
    fn a_topic_becomes_a_routing_key_unless_it_is_too_long() {
        assert_eq!(routing_key("e/s/a/data/t").unwrap(), "e.s.a.data.t");
        assert_eq!(routing_key(&"x/".repeat(200)), None);
    }

    #[test]
    fn a_client_certificate_and_a_bad_ca_are_refused_before_the_start() {
        check(options(Some(TlsSettings::default()))).unwrap();
        for tls in [
            TlsSettings {
                ca_pem: Some(b"not a certificate".to_vec()),
                identity: None,
            },
            TlsSettings {
                ca_pem: None,
                identity: Some(ClientIdentity {
                    cert_pem: vec![],
                    key_pem: vec![],
                }),
            },
        ] {
            assert!(check(options(Some(tls))).is_err());
        }
    }
}
