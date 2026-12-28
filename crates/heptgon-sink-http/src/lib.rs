//! HTTPS push: the messages of the JSON sink, POSTed as a JSON array of `{"topic", "payload"}`,
//! or as InfluxDB line protocol.
//!
//! It is a transport for `heptgon_sink_json::sink::run`, so the durable queue, replay and
//! acknowledgement work as they do over MQTT. A 2xx answer acknowledges the batch. 400, 413 and
//! 422 split it, so that one bad message is the only one lost. Everything else counts as a lost
//! link: the sink keeps the records and sends them again, marked as replayed.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use heptgon_mqtt::client::{Events, LinkError, LinkEvent, Password, Publisher, TlsSettings};
use heptgon_mqtt::message::Message;
use heptgon_sink_json::row::{RowValue, row};
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::{self, HeaderValue};
use hyper_util::rt::TokioIo;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

/// A batch ends when it holds this many bytes, however many messages that is.
const BATCH_BYTES: usize = 512 * 1024;
/// Messages waiting for the next request.
const QUEUE: usize = 1024;
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_LAST: Duration = Duration::from_secs(60);

/// What the body of a request is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Format {
    /// A JSON array of `{"topic", "payload"}`.
    #[default]
    Messages,
    /// InfluxDB line protocol, data messages only.
    InfluxLines,
}

/// Where and how to POST.
#[derive(Debug, Clone)]
pub struct Options {
    /// Server name or address.
    pub host: String,
    /// Server port.
    pub port: u16,
    /// Path and query, starting with `/`.
    pub path: String,
    /// `Some` for `https`.
    pub tls: Option<TlsSettings>,
    /// With `password` it is Basic authentication; without it the password is a bearer token.
    pub username: Option<String>,
    /// Password or token. Needs `tls`.
    pub password: Option<Password>,
    /// Most messages in one request.
    pub batch_max: usize,
    /// Time for one request.
    pub timeout: Duration,
    /// What is sent.
    pub format: Format,
}

/// Why the options cannot be used. Never holds a secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SettingsError(String);

fn bad(why: &str) -> SettingsError {
    SettingsError(why.to_owned())
}

struct Target {
    format: Format,
    host: String,
    port: u16,
    authority: String,
    path: String,
    tls: Option<(TlsConnector, ServerName<'static>)>,
    authorization: Option<HeaderValue>,
    timeout: Duration,
}

/// The TLS client settings of an output, from its CA file and client certificate.
///
/// # Errors
/// A certificate or key cannot be used.
pub fn client_config(tls: &TlsSettings) -> Result<rustls::ClientConfig, SettingsError> {
    let mut roots = rustls::RootCertStore::empty();
    match &tls.ca_pem {
        Some(pem) => {
            for cert in CertificateDer::pem_slice_iter(pem) {
                roots
                    .add(cert.map_err(|_| bad("ca_file is not a PEM certificate file"))?)
                    .map_err(|_| bad("ca_file holds a certificate that cannot be used"))?;
            }
        }
        None => {
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        }
    }
    if roots.is_empty() {
        return Err(bad("no CA certificate to check the server with"));
    }
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| bad("TLS is not available"))?
        .with_root_certificates(roots);
    let config = match &tls.identity {
        None => builder.with_no_client_auth(),
        Some(id) => {
            let chain = CertificateDer::pem_slice_iter(&id.cert_pem)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| bad("client_cert_file is not a PEM certificate file"))?;
            let key = PrivateKeyDer::from_pem_slice(&id.key_pem)
                .map_err(|_| bad("client_key_file is not a PEM private key"))?;
            builder
                .with_client_auth_cert(chain, key)
                .map_err(|_| bad("the client certificate and key cannot be used"))?
        }
    };
    Ok(config)
}

fn connector(tls: &TlsSettings) -> Result<TlsConnector, SettingsError> {
    Ok(TlsConnector::from(Arc::new(client_config(tls)?)))
}

fn target(o: Options) -> Result<Target, SettingsError> {
    let tls = match &o.tls {
        None => None,
        Some(t) => {
            let name = ServerName::try_from(o.host.clone())
                .map_err(|_| bad("the host name cannot be checked by TLS"))?;
            Some((connector(t)?, name))
        }
    };
    let authorization = match &o.password {
        None => None,
        Some(_) if tls.is_none() => return Err(bad("credentials are only sent over https")),
        Some(password) => {
            let text = match &o.username {
                None if o.format == Format::InfluxLines => format!("Token {}", password.expose()),
                Some(user) => format!(
                    "Basic {}",
                    base64::engine::general_purpose::STANDARD
                        .encode(format!("{user}:{}", password.expose()))
                ),
                None => format!("Bearer {}", password.expose()),
            };
            let mut value = HeaderValue::from_str(&text)
                .map_err(|_| bad("the credentials have characters that HTTP cannot carry"))?;
            value.set_sensitive(true);
            Some(value)
        }
    };
    let authority = if o.host.contains(':') {
        format!("[{}]:{}", o.host, o.port)
    } else {
        format!("{}:{}", o.host, o.port)
    };
    Ok(Target {
        format: o.format,
        host: o.host,
        port: o.port,
        authority,
        path: o.path,
        tls,
        authorization,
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

async fn exchange<S>(stream: S, t: &Target, body: Bytes) -> Result<u16, String>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| "HTTP handshake failed".to_owned())?;
    let mut request = hyper::Request::post(t.path.as_str())
        .header(header::HOST, t.authority.as_str())
        .header(
            header::CONTENT_TYPE,
            match t.format {
                Format::Messages => "application/json",
                Format::InfluxLines => "text/plain; charset=utf-8",
            },
        )
        .header(header::CONNECTION, "close");
    if let Some(value) = &t.authorization {
        request = request.header(header::AUTHORIZATION, value.clone());
    }
    let request = request
        .body(Full::new(body))
        .map_err(|_| "cannot build the request".to_owned())?;
    let answer = async {
        sender
            .send_request(request)
            .await
            .map(|response| response.status().as_u16())
            .map_err(|_| "no HTTP response".to_owned())
    };
    tokio::pin!(answer);
    tokio::select! {
        status = &mut answer => status,
        _ = connection => answer.await,
    }
}

/// The status code of the answer, or why there is none.
async fn post(t: &Target, body: Bytes) -> Result<u16, String> {
    let request = async {
        let stream = TcpStream::connect((t.host.as_str(), t.port))
            .await
            .map_err(|e| format!("cannot connect: {}", e.kind()))?;
        match &t.tls {
            Some((connector, name)) => {
                let stream = connector
                    .connect(name.clone(), stream)
                    .await
                    .map_err(|_| "TLS handshake failed".to_owned())?;
                exchange(stream, t, body).await
            }
            None => exchange(stream, t, body).await,
        }
    };
    timeout(t.timeout, request)
        .await
        .map_err(|_| "no answer in time".to_owned())?
}

enum Item {
    /// The JSON of one element of the array, and the token to report.
    Message(Vec<u8>, Option<u64>),
    Stop,
}

/// Puts messages into the next request.
#[derive(Clone)]
pub struct HttpPublisher {
    tx: mpsc::Sender<Item>,
    format: Format,
}

/// Commas, spaces and equals signs separate the parts of a line.
fn tag(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace(',', "\\,")
        .replace('=', "\\=")
        .replace(' ', "\\ ")
}

fn quoted(text: &str) -> String {
    let text = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{}\"", text.replace(['\r', '\n'], " "))
}

/// One line of InfluxDB line protocol, empty for a message that is no sample. The field differs
/// by type, because a field of a measurement keeps the type it was first written with.
fn line(message: &Message) -> Vec<u8> {
    let Some(row) = row(&message.topic, &message.payload) else {
        return Vec::new();
    };
    let value = match &row.value {
        RowValue::Number(n) => format!("value={n},"),
        RowValue::Bool(b) => format!("value_bool={b},"),
        RowValue::Text(s) => format!("value_text={},", quoted(s)),
        RowValue::Null => String::new(),
    };
    format!(
        "heptgon,asset={},point={} {value}quality={},seq={}i,ep={} {}",
        tag(&row.asset),
        tag(&row.point),
        quoted(&row.quality),
        row.seq,
        quoted(&row.epoch),
        row.ts_ms,
    )
    .into_bytes()
}

fn element(message: &Message) -> Result<Vec<u8>, LinkError> {
    let topic =
        serde_json::to_string(&message.topic).map_err(|e| LinkError::Settings(e.to_string()))?;
    let mut out = format!("{{\"topic\":{topic},\"payload\":").into_bytes();
    // The payloads of the JSON sink are JSON already. An empty one removes a retained message.
    if message.payload.is_empty() {
        out.extend_from_slice(b"null");
    } else {
        out.extend_from_slice(&message.payload);
    }
    out.push(b'}');
    Ok(out)
}

impl HttpPublisher {
    fn encode(&self, message: &Message) -> Result<Vec<u8>, LinkError> {
        match self.format {
            Format::Messages => element(message),
            Format::InfluxLines => Ok(line(message)),
        }
    }

    async fn put(&self, item: Item) -> Result<(), LinkError> {
        self.tx.send(item).await.map_err(|_| LinkError::Closed)
    }
}

impl Publisher for HttpPublisher {
    async fn publish(&self, message: &Message) -> Result<(), LinkError> {
        self.put(Item::Message(self.encode(message)?, None)).await
    }

    async fn publish_tracked(&self, message: &Message, token: u64) -> Result<(), LinkError> {
        self.put(Item::Message(self.encode(message)?, Some(token)))
            .await
    }

    async fn disconnect(&self) -> Result<(), LinkError> {
        self.put(Item::Stop).await
    }
}

type Batch = Vec<(Vec<u8>, Option<u64>)>;

/// Sends the requests. Nothing goes out unless [`Events::next`] is being polled.
pub struct HttpEvents {
    rx: mpsc::Receiver<Item>,
    target: Target,
    batch_max: usize,
    /// Events not yet reported.
    ready: VecDeque<LinkEvent>,
    /// Batches to POST, the oldest first.
    work: VecDeque<Batch>,
    connected: bool,
    wait: Duration,
    stopped: bool,
}

/// A transport and its event stream.
///
/// # Errors
/// The options cannot be used.
pub fn connect(options: Options) -> Result<(HttpPublisher, HttpEvents), SettingsError> {
    let batch_max = options.batch_max.max(1);
    let format = options.format;
    let (tx, rx) = mpsc::channel(QUEUE);
    let events = HttpEvents {
        rx,
        target: target(options)?,
        batch_max,
        ready: VecDeque::new(),
        work: VecDeque::new(),
        connected: false,
        wait: Duration::ZERO,
        stopped: false,
    };
    Ok((HttpPublisher { tx, format }, events))
}

impl HttpEvents {
    fn stop(&mut self) {
        self.stopped = true;
    }

    /// Waits for messages and makes a batch of what is there.
    async fn gather(&mut self) {
        let Some(first) = self.rx.recv().await else {
            self.stop();
            return;
        };
        let mut batch = Batch::new();
        let mut bytes = 0;
        let mut next = Some(first);
        while let Some(item) = next.take() {
            match item {
                Item::Message(data, token) => {
                    bytes += data.len();
                    batch.push((data, token));
                }
                Item::Stop => {
                    self.stop();
                    break;
                }
            }
            if batch.len() < self.batch_max && bytes < BATCH_BYTES {
                next = self.rx.try_recv().ok();
            }
        }
        if !batch.is_empty() {
            self.work.push_back(batch);
        }
    }

    async fn send(&mut self, mut batch: Batch) {
        let array = self.target.format == Format::Messages;
        let mut body = Vec::new();
        // A message with nothing to send is acknowledged with the rest.
        for (data, _) in batch.iter().filter(|(data, _)| !data.is_empty()) {
            if !body.is_empty() {
                body.push(if array { b',' } else { b'\n' });
            } else if array {
                body.push(b'[');
            }
            body.extend_from_slice(data);
        }
        let outcome = if body.is_empty() {
            Ok(204)
        } else {
            if array {
                body.push(b']');
            }
            post(&self.target, Bytes::from(body)).await
        };
        let tokens = |batch: &Batch| batch.iter().filter_map(|(_, t)| *t).collect::<Vec<_>>();
        match outcome {
            Ok(200..=299) => {
                self.wait = Duration::ZERO;
                self.ready.extend(
                    tokens(&batch)
                        .into_iter()
                        .map(|token| LinkEvent::Delivered { token }),
                );
            }
            // The server does not take what is in the request: find which message it is.
            Ok(400 | 413 | 422) if batch.len() > 1 => {
                let rest = batch.split_off(batch.len() / 2);
                self.work.push_front(rest);
                self.work.push_front(batch);
            }
            Ok(400 | 413 | 422) => {
                self.ready.extend(
                    tokens(&batch)
                        .into_iter()
                        .map(|token| LinkEvent::Rejected { token }),
                );
            }
            other => {
                let reason = match other {
                    Ok(status) => format!("HTTP status {status}"),
                    Err(why) => why,
                };
                self.work.clear();
                self.connected = false;
                self.wait = (self.wait * 2).clamp(RETRY_FIRST, RETRY_LAST);
                self.ready.push_back(LinkEvent::Disconnected { reason });
            }
        }
    }
}

impl Events for HttpEvents {
    /// There is no connection to hold open: `Connected` says that requests are tried again.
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
                self.ready.push_back(LinkEvent::Disconnected {
                    reason: "stopped".into(),
                });
                self.stopped = false;
                self.rx.close();
                continue;
            }
            if self.rx.is_closed() && self.rx.is_empty() {
                std::future::pending::<()>().await;
            }
            if self.connected {
                self.gather().await;
                continue;
            }
            tokio::time::sleep(self.wait).await;
            // What was queued for the lost link is sent again by the sink.
            while let Ok(item) = self.rx.try_recv() {
                if matches!(item, Item::Stop) {
                    self.stop();
                }
            }
            self.connected = true;
            return LinkEvent::Connected {
                session_present: false,
            };
        }
    }
}
