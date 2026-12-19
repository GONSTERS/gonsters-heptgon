//! The MQTT client behind one small trait pair (ADR-0004).
//!
//! [`Publisher`] sends messages and [`Events`] reports connection events and drives the
//! reconnect loop. Both MQTT 3.1.1 and MQTT 5 are supported, with the same behaviour, so the
//! sink lifecycle (and later the Sparkplug sink) does not care which one is in use. The
//! rumqttc client sits only in this module and can be replaced without touching the rest.

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use rumqttc::{TlsConfiguration, Transport};
use thiserror::Error;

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
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(***)")
    }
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
    /// The Last Will, registered at connect.
    pub will: Message,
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
    /// Anything else (acknowledgements, pings).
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
}

/// The real client.
#[derive(Clone)]
pub enum RumqttPublisher {
    /// MQTT 3.1.1.
    V4(rumqttc::AsyncClient),
    /// MQTT 5.
    V5(rumqttc::v5::AsyncClient),
}

/// The real event loop.
pub enum RumqttEvents {
    /// MQTT 3.1.1.
    V4(Box<rumqttc::EventLoop>, Retry),
    /// MQTT 5.
    V5(Box<rumqttc::v5::EventLoop>, Retry),
}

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
    use rustls::pki_types::CertificateDer;
    use rustls::pki_types::pem::PemObject as _;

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
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

fn transport(settings: &LinkSettings) -> Result<Transport, LinkError> {
    match &settings.tls {
        None => Ok(Transport::tcp()),
        Some(tls) => Ok(Transport::Tls(TlsConfiguration::Rustls(tls_config(tls)?))),
    }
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

fn json_publish_properties() -> rumqttc::v5::mqttbytes::v5::PublishProperties {
    rumqttc::v5::mqttbytes::v5::PublishProperties {
        // 1 = the payload is UTF-8 text (ADR-0005).
        payload_format_indicator: Some(1),
        content_type: Some(CONTENT_TYPE.to_owned()),
        ..Default::default()
    }
}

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
            o.set_transport(transport);
            if let Some(user) = &settings.username {
                let pass = settings
                    .password
                    .as_ref()
                    .map(|p| p.0.clone())
                    .unwrap_or_default();
                o.set_credentials(user, pass);
            }
            o.set_last_will(rumqttc::LastWill::new(
                &settings.will.topic,
                settings.will.payload.clone(),
                qos4(settings.will.qos),
                settings.will.retain,
            ));
            let (client, event_loop) = rumqttc::AsyncClient::new(o, queue);
            Ok((
                RumqttPublisher::V4(client),
                RumqttEvents::V4(Box::new(event_loop), Retry::default()),
            ))
        }
        Version::V5 => {
            let mut o =
                rumqttc::v5::MqttOptions::new(&settings.client_id, &settings.host, settings.port);
            o.set_keep_alive(settings.keep_alive);
            o.set_clean_start(true);
            o.set_transport(transport);
            if let Some(user) = &settings.username {
                let pass = settings
                    .password
                    .as_ref()
                    .map(|p| p.0.clone())
                    .unwrap_or_default();
                o.set_credentials(user, pass);
            }
            o.set_last_will(rumqttc::v5::mqttbytes::v5::LastWill::new(
                &settings.will.topic,
                settings.will.payload.clone(),
                qos5(settings.will.qos),
                settings.will.retain,
                Some(rumqttc::v5::mqttbytes::v5::LastWillProperties {
                    delay_interval: None,
                    payload_format_indicator: Some(1),
                    message_expiry_interval: None,
                    content_type: Some(CONTENT_TYPE.to_owned()),
                    response_topic: None,
                    correlation_data: None,
                    user_properties: Vec::new(),
                }),
            ));
            let (client, event_loop) = rumqttc::v5::AsyncClient::new(o, queue);
            Ok((
                RumqttPublisher::V5(client),
                RumqttEvents::V5(Box::new(event_loop), Retry::default()),
            ))
        }
    }
}

impl Publisher for RumqttPublisher {
    async fn publish(&self, m: &Message) -> Result<(), LinkError> {
        match self {
            Self::V4(c) => c
                .publish(&m.topic, qos4(m.qos), m.retain, m.payload.clone())
                .await
                .map_err(|_| LinkError::Closed),
            Self::V5(c) => c
                .publish_with_properties(
                    &m.topic,
                    qos5(m.qos),
                    m.retain,
                    m.payload.clone(),
                    json_publish_properties(),
                )
                .await
                .map_err(|_| LinkError::Closed),
        }
    }

    async fn disconnect(&self) -> Result<(), LinkError> {
        match self {
            Self::V4(c) => c.disconnect().await.map_err(|_| LinkError::Closed),
            Self::V5(c) => c.disconnect().await.map_err(|_| LinkError::Closed),
        }
    }
}

impl Events for RumqttEvents {
    async fn next(&mut self) -> LinkEvent {
        match self {
            Self::V4(el, retry) => {
                use rumqttc::{Event, Packet};
                match el.poll().await {
                    Ok(Event::Incoming(Packet::ConnAck(ack))) => {
                        retry.failures = 0;
                        LinkEvent::Connected {
                            session_present: ack.session_present,
                        }
                    }
                    Ok(_) => LinkEvent::Other,
                    Err(e) => {
                        let reason = e.to_string();
                        tokio::time::sleep(retry.delay()).await;
                        retry.failures = retry.failures.saturating_add(1);
                        LinkEvent::Disconnected { reason }
                    }
                }
            }
            Self::V5(el, retry) => {
                use rumqttc::v5::Event;
                use rumqttc::v5::mqttbytes::v5::Packet;
                match el.poll().await {
                    Ok(Event::Incoming(Packet::ConnAck(ack))) => {
                        retry.failures = 0;
                        LinkEvent::Connected {
                            session_present: ack.session_present,
                        }
                    }
                    Ok(_) => LinkEvent::Other,
                    Err(e) => {
                        let reason = e.to_string();
                        tokio::time::sleep(retry.delay()).await;
                        retry.failures = retry.failures.saturating_add(1);
                        LinkEvent::Disconnected { reason }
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

    #[test]
    fn password_is_redacted() {
        let settings = format!("{:?}", Password::new("s3cr3t".into()));
        assert_eq!(settings, "Password(***)");
    }

    #[test]
    fn bad_ca_bundle_is_a_settings_error() {
        let bad = TlsSettings {
            ca_pem: Some(b"not a certificate".to_vec()),
        };
        assert!(matches!(tls_config(&bad), Err(LinkError::Settings(_))));
        let empty = TlsSettings {
            ca_pem: Some(Vec::new()),
        };
        assert!(matches!(tls_config(&empty), Err(LinkError::Settings(_))));
    }
}
