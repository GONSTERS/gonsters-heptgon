//! The MQTT client behind one small trait pair (ADR-0004).
//!
//! [`Publisher`] sends messages and [`Events`] reports connection events and drives the
//! reconnect loop. Both MQTT 3.1.1 and MQTT 5 are supported, with the same behaviour, so the
//! sink lifecycles (JSON UNS and Sparkplug B) do not care which one is in use. The
//! rumqttc client sits only in this module and can be replaced without touching the rest.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rumqttc::{TlsConfiguration, Transport};
use thiserror::Error;
use tokio::time::Instant;

use crate::message::{CONTENT_TYPE, Message};

/// MQTT protocol version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    /// MQTT 3.1.1.
    V311,
    /// MQTT 5.
    V5,
}

/// TLS settings. `ca_pem` is a PEM bundle; `None` selects the system roots.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TlsSettings {
    /// PEM certificates that verify the broker.
    pub ca_pem: Option<Vec<u8>>,
    /// The certificate the client shows the broker (mutual TLS).
    pub identity: Option<ClientIdentity>,
}

/// A client certificate chain and its private key, both PEM. The key is never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct ClientIdentity {
    /// The certificate, then any intermediates.
    pub cert_pem: Vec<u8>,
    /// The private key of the first certificate, not encrypted.
    pub key_pem: Vec<u8>,
}

impl fmt::Debug for ClientIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClientIdentity(***)")
    }
}

/// A broker password. It prints as `***`.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(String);

impl Password {
    /// Wraps a resolved secret.
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// The secret text. Call only where it is passed to the system that needs it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(***)")
    }
}

/// What the payloads are, which decides the MQTT 5 properties set on publishes and on the will.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PayloadKind {
    /// UTF-8 JSON: payload format indicator 1 and content type `application/json` (ADR-0005).
    #[default]
    Json,
    /// Opaque bytes (Sparkplug B protobuf): no format indicator, no content type.
    Binary,
}

/// Everything needed to open a broker connection.
#[derive(Debug, Clone)]
pub struct LinkSettings {
    /// Broker host.
    pub host: String,
    /// Broker port.
    pub port: u16,
    /// MQTT client id.
    pub client_id: String,
    /// Protocol version.
    pub version: Version,
    /// User name.
    pub username: Option<String>,
    /// Password.
    pub password: Option<Password>,
    /// TLS, or `None` for plain TCP.
    pub tls: Option<TlsSettings>,
    /// Keep-alive interval.
    pub keep_alive: Duration,
    /// The Last Will, registered at connect. An empty topic means no will (a subscribe-only
    /// client has nothing to announce).
    pub will: Message,
    /// What the payloads are.
    pub payload_kind: PayloadKind,
    /// Capacity of the request queue between publisher and event loop.
    pub queue: usize,
}

/// Why the link could not be created or used.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LinkError {
    /// The settings are not usable (bad CA file, empty host).
    #[error("invalid broker settings: {0}")]
    Settings(String),
    /// The client has shut down.
    #[error("the MQTT client is closed")]
    Closed,
    /// The message is larger than the client or the broker takes. Retrying will not help, and
    /// the connection is not affected.
    #[error("the message is larger than the broker takes")]
    TooLarge,
    /// This client cannot do that (a test double without subscriptions).
    #[error("not supported by this client")]
    Unsupported,
}

/// What the event loop reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkEvent {
    /// The broker accepted the connection.
    Connected {
        /// `true` if the broker kept an earlier session.
        session_present: bool,
    },
    /// The connection is gone. The next call to [`Events::next`] reconnects.
    Disconnected {
        /// A short reason for the log. It never contains credentials.
        reason: String,
    },
    /// The broker acknowledged a message published with [`Publisher::publish_tracked`]
    /// (PUBACK for QoS 1, or the message was handed to the socket for QoS 0).
    Delivered {
        /// The token given at publish time.
        token: u64,
    },
    /// The broker refused a tracked message (MQTT 5 PUBACK with a failure reason code, for
    /// example "not authorized"). Retrying will not help.
    Rejected {
        /// The token given at publish time.
        token: u64,
    },
    /// A message arrived on a subscribed topic (see [`Publisher::subscribe`]).
    Message {
        /// The topic it arrived on.
        topic: String,
        /// The payload.
        payload: Vec<u8>,
    },
    /// Anything else (pings, other acknowledgements).
    Other,
}

/// Sends messages. Cheap to clone.
pub trait Publisher: Clone + Send + Sync + 'static {
    /// Queues a message. Waits when the queue is full, which is how the sink applies
    /// backpressure to the pipeline.
    ///
    /// # Errors
    /// Returns [`LinkError::Closed`] once the client has shut down.
    fn publish(&self, message: &Message) -> impl Future<Output = Result<(), LinkError>> + Send;

    /// Like [`publish`](Self::publish), and the event stream later reports
    /// [`LinkEvent::Delivered`] or [`LinkEvent::Rejected`] with `token`. Nothing is reported
    /// if the connection drops first: the caller must resend after the next
    /// [`LinkEvent::Connected`]. The default ignores the token (for test doubles).
    ///
    /// # Errors
    /// Returns [`LinkError::Closed`] once the client has shut down.
    fn publish_tracked(
        &self,
        message: &Message,
        token: u64,
    ) -> impl Future<Output = Result<(), LinkError>> + Send {
        let _ = token;
        self.publish(message)
    }

    /// Subscribes to `filter`. Subscriptions do not survive a reconnect (the session is
    /// clean), so call this after every [`LinkEvent::Connected`]. Incoming messages arrive as
    /// [`LinkEvent::Message`].
    ///
    /// # Errors
    /// Returns [`LinkError::Closed`] once the client has shut down, or
    /// [`LinkError::Unsupported`] for a client that cannot subscribe.
    fn subscribe(
        &self,
        filter: &str,
        qos: u8,
    ) -> impl Future<Output = Result<(), LinkError>> + Send {
        let _ = (filter, qos);
        async { Err(LinkError::Unsupported) }
    }

    /// The largest payload that can be sent on this connection. A larger one is refused with
    /// [`LinkError::TooLarge`].
    fn max_payload(&self) -> usize {
        usize::MAX
    }

    /// Sends a clean DISCONNECT, so the broker does not publish the will.
    ///
    /// # Errors
    /// Returns [`LinkError::Closed`] once the client has shut down.
    fn disconnect(&self) -> impl Future<Output = Result<(), LinkError>> + Send;
}

/// Drives the connection and reports what happens.
pub trait Events: Send + 'static {
    /// Waits for the next event. After a [`LinkEvent::Disconnected`] this waits for the
    /// reconnect delay, then connects again. Must be polled all the time, or nothing is sent.
    fn next(&mut self) -> impl Future<Output = LinkEvent> + Send;

    /// Replaces the Last Will used by the next connection attempt. Sparkplug B needs a new
    /// `bdSeq` in the will for every connection. The default ignores the call.
    fn set_will(&mut self, will: &Message) {
        let _ = will;
    }
}

/// Matches broker acknowledgements to the tokens given at publish time.
///
/// Requests reach the broker in the order they were handed to the client, and the client
/// reports each one when it sends it (`Outgoing::Publish`) and again when the broker
/// acknowledges it. So a queue of tokens in publish order is enough. This is only sound if
/// no request survives from before a (re)connect: `RumqttEvents` throws them away and calls
/// [`Tracker::reset`] when a new session starts.
#[derive(Debug, Default)]
pub(crate) struct Tracker {
    next_seq: u64,
    /// Publishes handed to the client and not yet sent: `(seq, token)`.
    queued: VecDeque<(u64, Option<u64>)>,
    /// QoS 1 publishes sent and not yet acknowledged, by packet id, with the time they were sent.
    inflight: HashMap<u16, (Option<u64>, Instant)>,
}

impl Tracker {
    /// Record a publish about to be handed to the client. Returns its sequence number.
    pub(crate) fn push(&mut self, token: Option<u64>) -> u64 {
        self.next_seq += 1;
        self.queued.push_back((self.next_seq, token));
        self.next_seq
    }

    /// The hand-over failed or was cancelled: nothing was queued in the client.
    pub(crate) fn cancel(&mut self, seq: u64) {
        self.queued.retain(|(s, _)| *s != seq);
    }

    /// The client sent the oldest queued publish. QoS 0 (`pkid == 0`) is done at once.
    pub(crate) fn sent(&mut self, pkid: u16) -> Option<LinkEvent> {
        let (_, token) = self.queued.pop_front()?;
        if pkid == 0 {
            return token.map(|token| LinkEvent::Delivered { token });
        }
        self.inflight.insert(pkid, (token, Instant::now()));
        None
    }

    /// The broker acknowledged packet `pkid`.
    pub(crate) fn acked(&mut self, pkid: u16, accepted: bool) -> Option<LinkEvent> {
        let token = self.inflight.remove(&pkid)?.0?;
        Some(if accepted {
            LinkEvent::Delivered { token }
        } else {
            LinkEvent::Rejected { token }
        })
    }

    /// When the publish that waits longest for its acknowledgement was sent.
    fn oldest_sent(&self) -> Option<Instant> {
        self.inflight.values().map(|(_, sent)| *sent).min()
    }

    /// A session ended or a new one started: nothing in flight can be acknowledged any more.
    pub(crate) fn reset(&mut self) {
        self.queued.clear();
        self.inflight.clear();
    }
}

fn lock(t: &Mutex<Tracker>) -> MutexGuard<'_, Tracker> {
    t.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Removes the tracker entry again if the hand-over did not complete.
struct Undo<'a> {
    tracker: &'a Mutex<Tracker>,
    seq: u64,
    armed: bool,
}

impl Drop for Undo<'_> {
    fn drop(&mut self) {
        if self.armed {
            lock(self.tracker).cancel(self.seq);
        }
    }
}

#[derive(Clone)]
enum ClientKind {
    V4(rumqttc::AsyncClient),
    V5(rumqttc::v5::AsyncClient),
}

/// The real client.
#[derive(Clone)]
pub struct RumqttPublisher {
    client: ClientKind,
    /// Largest packet that can be sent ([`RumqttEvents::max_packet`]).
    max_packet: Arc<AtomicUsize>,
    tracker: Arc<Mutex<Tracker>>,
    kind: PayloadKind,
}

enum LoopKind {
    V4(Box<rumqttc::EventLoop>),
    V5(Box<rumqttc::v5::EventLoop>),
}

/// The real event loop.
pub struct RumqttEvents {
    inner: LoopKind,
    retry: Retry,
    /// Reconnect delay still to wait before the next attempt. It is paid at the start of the
    /// next call, so a disconnect is reported at once.
    owed: Option<Duration>,
    tracker: Arc<Mutex<Tracker>>,
    kind: PayloadKind,
    ack_timeout: Duration,
    /// Largest packet that can be sent, shared with the publisher. An MQTT 5 broker says it when
    /// a session starts.
    max_packet: Arc<AtomicUsize>,
}

/// How long a publish may stay without its acknowledgement. A broker answers in milliseconds;
/// one that stays silent (AWS IoT Core does, for a retained message over its rate) would
/// otherwise stop the queue of an output for good, with the connection still up.
pub const ACK_TIMEOUT: Duration = Duration::from_secs(30);

/// Reconnect delay: 1 s, doubling to 30 s, reset on a successful connection.
#[derive(Debug, Default)]
pub struct Retry {
    failures: u32,
}

impl Retry {
    fn delay(&self) -> Duration {
        Duration::from_secs(1_u64 << self.failures.min(5)).min(Duration::from_secs(30))
    }
}

fn tls_config(tls: &TlsSettings) -> Result<Arc<rustls::ClientConfig>, LinkError> {
    use rustls::pki_types::pem::PemObject as _;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};

    let mut roots = rustls::RootCertStore::empty();
    match &tls.ca_pem {
        Some(pem) => {
            let certs = CertificateDer::pem_slice_iter(pem)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| LinkError::Settings(format!("CA file is not valid PEM: {e}")))?;
            let (added, _) = roots.add_parsable_certificates(certs);
            if added == 0 {
                return Err(LinkError::Settings(
                    "CA file contains no certificate".into(),
                ));
            }
        }
        None => {
            let found = rustls_native_certs::load_native_certs();
            let (added, _) = roots.add_parsable_certificates(found.certs);
            if added == 0 {
                return Err(LinkError::Settings(
                    "no system CA certificates found; set ca_file".into(),
                ));
            }
        }
    }
    // Deliberate: ring needs no C build (ADR-0004). rustls marks it deprecated only because
    // it lacks post-quantum key exchange, which brokers on a plant network rarely use.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| LinkError::Settings(format!("TLS versions: {e}")))?
        .with_root_certificates(roots);
    let Some(identity) = &tls.identity else {
        return Ok(Arc::new(config.with_no_client_auth()));
    };
    // The parser's and rustls's messages do not quote the key.
    let certs = CertificateDer::pem_slice_iter(&identity.cert_pem)
        .collect::<Result<Vec<_>, _>>()
        .ok()
        .filter(|certs| !certs.is_empty())
        .ok_or_else(|| LinkError::Settings("client certificate file is not valid PEM".into()))?;
    let key = PrivateKeyDer::from_pem_slice(&identity.key_pem).map_err(|_| {
        LinkError::Settings("client key file holds no private key in PEM, not encrypted".into())
    })?;
    let config = config
        .with_client_auth_cert(certs, key)
        .map_err(|e| LinkError::Settings(format!("client certificate and key: {e}")))?;
    Ok(Arc::new(config))
}

fn transport(settings: &LinkSettings) -> Result<Transport, LinkError> {
    match &settings.tls {
        None => Ok(Transport::tcp()),
        Some(tls) => Ok(Transport::Tls(TlsConfiguration::Rustls(tls_config(tls)?))),
    }
}

/// Builds what [`connect`] builds from the certificates of `settings`, without a client.
///
/// # Errors
/// A CA file that cannot be used, or no system certificates.
pub fn check_tls(settings: &LinkSettings) -> Result<(), LinkError> {
    transport(settings).map(drop)
}

const fn qos4(qos: u8) -> rumqttc::QoS {
    if qos == 0 {
        rumqttc::QoS::AtMostOnce
    } else {
        rumqttc::QoS::AtLeastOnce
    }
}

const fn qos5(qos: u8) -> rumqttc::v5::mqttbytes::QoS {
    if qos == 0 {
        rumqttc::v5::mqttbytes::QoS::AtMostOnce
    } else {
        rumqttc::v5::mqttbytes::QoS::AtLeastOnce
    }
}

fn publish_properties(kind: PayloadKind) -> rumqttc::v5::mqttbytes::v5::PublishProperties {
    match kind {
        PayloadKind::Json => rumqttc::v5::mqttbytes::v5::PublishProperties {
            // 1 = the payload is UTF-8 text (ADR-0005).
            payload_format_indicator: Some(1),
            content_type: Some(CONTENT_TYPE.to_owned()),
            ..Default::default()
        },
        PayloadKind::Binary => rumqttc::v5::mqttbytes::v5::PublishProperties::default(),
    }
}

fn will_properties(kind: PayloadKind) -> rumqttc::v5::mqttbytes::v5::LastWillProperties {
    let p = publish_properties(kind);
    rumqttc::v5::mqttbytes::v5::LastWillProperties {
        delay_interval: None,
        payload_format_indicator: p.payload_format_indicator,
        message_expiry_interval: None,
        content_type: p.content_type,
        response_topic: None,
        correlation_data: None,
        user_properties: Vec::new(),
    }
}

fn v4_will(will: &Message) -> rumqttc::LastWill {
    rumqttc::LastWill::new(
        &will.topic,
        will.payload.clone(),
        qos4(will.qos),
        will.retain,
    )
}

fn v5_will(will: &Message, kind: PayloadKind) -> rumqttc::v5::mqttbytes::v5::LastWill {
    rumqttc::v5::mqttbytes::v5::LastWill::new(
        &will.topic,
        will.payload.clone(),
        qos5(will.qos),
        will.retain,
        Some(will_properties(kind)),
    )
}

fn pair(client: ClientKind, inner: LoopKind, kind: PayloadKind) -> (RumqttPublisher, RumqttEvents) {
    let tracker = Arc::new(Mutex::new(Tracker::default()));
    let max_packet = Arc::new(AtomicUsize::new(match &client {
        ClientKind::V4(_) => MAX_PACKET,
        ClientKind::V5(_) => usize::MAX,
    }));
    (
        RumqttPublisher {
            client,
            tracker: Arc::clone(&tracker),
            kind,
            max_packet: Arc::clone(&max_packet),
        },
        RumqttEvents {
            inner,
            retry: Retry::default(),
            owed: None,
            tracker,
            kind,
            ack_timeout: ACK_TIMEOUT,
            max_packet,
        },
    )
}

/// Largest packet the client accepts, and sends with MQTT 3.1.1: 1 MiB. The vendored client
/// defaults to 10 KiB, which stops a Sparkplug birth of about 250 metrics. An MQTT 5 broker is told
/// the limit and does not send more; a larger message of a 3.1.1 broker arrives cut to a payload
/// of more than this. What may be sent with MQTT 5 is what the broker says.
const MAX_PACKET: usize = 1024 * 1024;

/// Room for all of a publish but its topic and payload: the header, the lengths, the packet id
/// and the properties of [`publish_properties`].
const PACKET_OVERHEAD: usize = 64;

/// Creates the client for `settings`. Nothing connects until [`Events::next`] is polled.
///
/// # Errors
/// Returns [`LinkError::Settings`] for an unusable host or CA bundle.
pub fn connect(settings: &LinkSettings) -> Result<(RumqttPublisher, RumqttEvents), LinkError> {
    if settings.host.is_empty() {
        return Err(LinkError::Settings("empty host".into()));
    }
    let transport = transport(settings)?;
    let queue = settings.queue.max(1);
    match settings.version {
        Version::V311 => {
            let mut o =
                rumqttc::MqttOptions::new(&settings.client_id, &settings.host, settings.port);
            o.set_keep_alive(settings.keep_alive);
            o.set_clean_session(true);
            o.set_max_packet_size(MAX_PACKET, MAX_PACKET);
            o.set_transport(transport);
            if let Some(user) = &settings.username {
                let pass = settings
                    .password
                    .as_ref()
                    .map(|p| p.0.clone())
                    .unwrap_or_default();
                o.set_credentials(user, pass);
            }
            if !settings.will.topic.is_empty() {
                o.set_last_will(v4_will(&settings.will));
            }
            let (client, event_loop) = rumqttc::AsyncClient::new(o, queue);
            Ok(pair(
                ClientKind::V4(client),
                LoopKind::V4(Box::new(event_loop)),
                settings.payload_kind,
            ))
        }
        Version::V5 => {
            let mut o =
                rumqttc::v5::MqttOptions::new(&settings.client_id, &settings.host, settings.port);
            o.set_keep_alive(settings.keep_alive);
            o.set_clean_start(true);
            o.set_max_packet_size(u32::try_from(MAX_PACKET).ok());
            o.set_transport(transport);
            if let Some(user) = &settings.username {
                let pass = settings
                    .password
                    .as_ref()
                    .map(|p| p.0.clone())
                    .unwrap_or_default();
                o.set_credentials(user, pass);
            }
            if !settings.will.topic.is_empty() {
                o.set_last_will(v5_will(&settings.will, settings.payload_kind));
            }
            let (client, event_loop) = rumqttc::v5::AsyncClient::new(o, queue);
            Ok(pair(
                ClientKind::V5(client),
                LoopKind::V5(Box::new(event_loop)),
                settings.payload_kind,
            ))
        }
    }
}

impl RumqttPublisher {
    async fn send(&self, m: &Message, token: Option<u64>) -> Result<(), LinkError> {
        // The client would end the connection, and the message would do that again after each
        // reconnect.
        let size = m.topic.len() + m.payload.len() + PACKET_OVERHEAD;
        if size > self.max_packet.load(Ordering::Relaxed) {
            return Err(LinkError::TooLarge);
        }
        // Record the publish before the client can possibly send it, and undo that if the
        // hand-over fails or this future is dropped half way.
        let seq = lock(&self.tracker).push(token);
        let mut undo = Undo {
            tracker: &self.tracker,
            seq,
            armed: true,
        };
        let result = match &self.client {
            ClientKind::V4(c) => c
                .publish(&m.topic, qos4(m.qos), m.retain, m.payload.clone())
                .await
                .map_err(|_| LinkError::Closed),
            ClientKind::V5(c) => c
                .publish_with_properties(
                    &m.topic,
                    qos5(m.qos),
                    m.retain,
                    m.payload.clone(),
                    publish_properties(self.kind),
                )
                .await
                .map_err(|_| LinkError::Closed),
        };
        undo.armed = result.is_err();
        result
    }
}

impl Publisher for RumqttPublisher {
    fn max_payload(&self) -> usize {
        // A topic is far shorter than this.
        self.max_packet
            .load(Ordering::Relaxed)
            .saturating_sub(PACKET_OVERHEAD + 1024)
    }

    async fn publish(&self, m: &Message) -> Result<(), LinkError> {
        self.send(m, None).await
    }

    async fn publish_tracked(&self, m: &Message, token: u64) -> Result<(), LinkError> {
        self.send(m, Some(token)).await
    }

    async fn subscribe(&self, filter: &str, qos: u8) -> Result<(), LinkError> {
        match &self.client {
            ClientKind::V4(c) => c
                .subscribe(filter, qos4(qos))
                .await
                .map_err(|_| LinkError::Closed),
            ClientKind::V5(c) => c
                .subscribe(filter, qos5(qos))
                .await
                .map_err(|_| LinkError::Closed),
        }
    }

    async fn disconnect(&self) -> Result<(), LinkError> {
        match &self.client {
            ClientKind::V4(c) => c.disconnect().await.map_err(|_| LinkError::Closed),
            ClientKind::V5(c) => c.disconnect().await.map_err(|_| LinkError::Closed),
        }
    }
}

impl RumqttEvents {
    /// How long a publish may stay without its acknowledgement ([`ACK_TIMEOUT`]).
    pub fn set_ack_timeout(&mut self, limit: Duration) {
        self.ack_timeout = limit;
    }

    /// Drops the connection without a DISCONNECT, so the broker publishes the will.
    fn give_up(&mut self) -> LinkEvent {
        match &mut self.inner {
            LoopKind::V4(el) => el.clean(),
            LoopKind::V5(el) => el.clean(),
        }
        lock(&self.tracker).reset();
        self.owed = Some(self.retry.delay());
        self.retry.failures = self.retry.failures.saturating_add(1);
        LinkEvent::Disconnected {
            reason: format!(
                "no acknowledgement from the broker within {} s",
                self.ack_timeout.as_secs()
            ),
        }
    }
}

impl Events for RumqttEvents {
    fn set_will(&mut self, will: &Message) {
        match &mut self.inner {
            LoopKind::V4(el) => {
                el.mqtt_options.set_last_will(v4_will(will));
            }
            LoopKind::V5(el) => {
                el.options.set_last_will(v5_will(will, self.kind));
            }
        }
    }

    async fn next(&mut self) -> LinkEvent {
        if let Some(delay) = self.owed.take() {
            tokio::time::sleep(delay).await;
        }
        let waiting = lock(&self.tracker).oldest_sent();
        let Some(deadline) = waiting.map(|sent| sent + self.ack_timeout) else {
            return self.poll().await;
        };
        // Looked at first: a busy connection always has an event ready.
        if Instant::now() >= deadline {
            return self.give_up();
        }
        // Cut off only when the connection is given up right after.
        match tokio::time::timeout_at(deadline, self.poll()).await {
            Ok(event) => event,
            Err(_) => self.give_up(),
        }
    }
}

impl RumqttEvents {
    /// The next event of the connection, without the limit on acknowledgements.
    async fn poll(&mut self) -> LinkEvent {
        let Self {
            inner,
            retry,
            owed,
            tracker,
            max_packet,
            ..
        } = self;
        match inner {
            LoopKind::V4(el) => {
                use rumqttc::{Event, Outgoing, Packet};
                match el.poll().await {
                    Ok(Event::Incoming(Packet::ConnAck(ack))) => {
                        retry.failures = 0;
                        // New session: whatever was queued before it is never sent.
                        el.discard_queued();
                        lock(tracker).reset();
                        LinkEvent::Connected {
                            session_present: ack.session_present,
                        }
                    }
                    Ok(Event::Outgoing(Outgoing::Publish(pkid))) => {
                        lock(tracker).sent(pkid).unwrap_or(LinkEvent::Other)
                    }
                    Ok(Event::Incoming(Packet::PubAck(ack))) => lock(tracker)
                        .acked(ack.pkid, true)
                        .unwrap_or(LinkEvent::Other),
                    Ok(Event::Incoming(Packet::Publish(p))) => LinkEvent::Message {
                        topic: p.topic,
                        payload: p.payload.to_vec(),
                    },
                    Ok(_) => LinkEvent::Other,
                    Err(e) => {
                        lock(tracker).reset();
                        *owed = Some(retry.delay());
                        retry.failures = retry.failures.saturating_add(1);
                        LinkEvent::Disconnected {
                            reason: e.to_string(),
                        }
                    }
                }
            }
            LoopKind::V5(el) => {
                use rumqttc::Outgoing;
                use rumqttc::v5::Event;
                use rumqttc::v5::mqttbytes::v5::{Packet, PubAckReason};
                match el.poll().await {
                    Ok(Event::Incoming(Packet::ConnAck(ack))) => {
                        retry.failures = 0;
                        el.discard_queued();
                        lock(tracker).reset();
                        let limit = ack.properties.and_then(|p| p.max_packet_size);
                        let limit = limit.and_then(|l| usize::try_from(l).ok());
                        max_packet.store(limit.unwrap_or(usize::MAX), Ordering::Relaxed);
                        LinkEvent::Connected {
                            session_present: ack.session_present,
                        }
                    }
                    Ok(Event::Outgoing(Outgoing::Publish(pkid))) => {
                        lock(tracker).sent(pkid).unwrap_or(LinkEvent::Other)
                    }
                    Ok(Event::Incoming(Packet::Publish(p))) => LinkEvent::Message {
                        topic: String::from_utf8_lossy(&p.topic).into_owned(),
                        payload: p.payload.to_vec(),
                    },
                    Ok(Event::Incoming(Packet::PubAck(ack))) => {
                        let ok = matches!(
                            ack.reason,
                            PubAckReason::Success | PubAckReason::NoMatchingSubscribers
                        );
                        lock(tracker)
                            .acked(ack.pkid, ok)
                            .unwrap_or(LinkEvent::Other)
                    }
                    Ok(_) => LinkEvent::Other,
                    Err(e) => {
                        lock(tracker).reset();
                        *owed = Some(retry.delay());
                        retry.failures = retry.failures.saturating_add(1);
                        LinkEvent::Disconnected {
                            reason: e.to_string(),
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_delay_doubles_and_caps() {
        let mut r = Retry::default();
        let mut seen = Vec::new();
        for _ in 0..8 {
            seen.push(r.delay().as_secs());
            r.failures += 1;
        }
        assert_eq!(seen, [1, 2, 4, 8, 16, 30, 30, 30]);
    }

    fn token(e: Option<LinkEvent>) -> Option<(bool, u64)> {
        match e? {
            LinkEvent::Delivered { token } => Some((true, token)),
            LinkEvent::Rejected { token } => Some((false, token)),
            _ => None,
        }
    }

    #[test]
    fn tracker_matches_acks_to_tokens_in_publish_order() {
        let mut t = Tracker::default();
        t.push(Some(10));
        t.push(None); // status message, not a queue record
        t.push(Some(11));
        assert!(t.sent(1).is_none());
        assert!(t.sent(2).is_none());
        assert!(t.sent(3).is_none());
        // The broker may acknowledge out of order.
        assert_eq!(token(t.acked(3, true)), Some((true, 11)));
        assert_eq!(token(t.acked(1, true)), Some((true, 10)));
        assert_eq!(t.acked(2, true), None, "untracked message reports nothing");
        assert_eq!(t.acked(9, true), None, "unknown packet id");
    }

    #[test]
    fn tracker_reports_qos0_when_sent_and_rejections_when_refused() {
        let mut t = Tracker::default();
        t.push(Some(1));
        assert_eq!(token(t.sent(0)), Some((true, 1)));
        t.push(Some(2));
        assert!(t.sent(7).is_none());
        assert_eq!(token(t.acked(7, false)), Some((false, 2)));
    }

    #[test]
    fn tracker_forgets_everything_on_reset_and_cancel_removes_one_entry() {
        let mut t = Tracker::default();
        let a = t.push(Some(1));
        t.push(Some(2));
        t.cancel(a);
        assert!(
            t.sent(0)
                .is_some_and(|e| e == LinkEvent::Delivered { token: 2 })
        );
        t.push(Some(3));
        t.sent(5);
        t.push(Some(4));
        t.reset();
        assert_eq!(t.acked(5, true), None);
        assert_eq!(t.sent(0), None, "nothing queued after a reset");
    }

    #[test]
    fn password_is_redacted() {
        let settings = format!("{:?}", Password::new("s3cr3t".into()));
        assert_eq!(settings, "Password(***)");
    }

    #[test]
    fn bad_ca_bundle_is_a_settings_error() {
        let bad = TlsSettings {
            ca_pem: Some(b"not a certificate".to_vec()),
            ..TlsSettings::default()
        };
        assert!(matches!(tls_config(&bad), Err(LinkError::Settings(_))));
        let empty = TlsSettings {
            ca_pem: Some(Vec::new()),
            ..TlsSettings::default()
        };
        assert!(matches!(tls_config(&empty), Err(LinkError::Settings(_))));
    }

    #[test]
    fn a_client_identity_that_cannot_be_used_is_a_settings_error() {
        let identity = ClientIdentity {
            cert_pem: b"not a certificate".to_vec(),
            key_pem: b"-----BEGIN PRIVATE KEY-----\nSECRETMARKER\n".to_vec(),
        };
        let printed = format!("{identity:?}");
        assert_eq!(printed, "ClientIdentity(***)");
        let tls = TlsSettings {
            ca_pem: None,
            identity: Some(identity),
        };
        let Err(LinkError::Settings(why)) = tls_config(&tls) else {
            unreachable!("accepted");
        };
        assert!(!why.contains("SECRETMARKER"), "{why}");
    }
}
