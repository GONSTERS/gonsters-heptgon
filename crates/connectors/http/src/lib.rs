//! HTTP polling connector: reads a JSON document with `GET` and picks values out of it.
//!
//! Requirements: FR-C08 (HTTP polling), FR-C05 (bad quality, never a made-up value), FR-M07 (read
//! only). The only request it can make is `GET` of the configured URL (ADR-0038). Redirects are not
//! followed, the response is at most 1 MiB, and TLS certificates are always checked.
//!
//! A point address is a JSON Pointer (RFC 6901), such as `/line/temperature` or `/items/0/count`.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use heptgon_connector_sdk::limits::{MAX_JSON_VALUES, json_within};
use heptgon_connector_sdk::{Capabilities, Connector, ConnectorError, PointSpec, Reading};
use heptgon_core::quality::QualityReason;
use heptgon_core::value::{DataType, Value};
use http_body_util::{BodyExt as _, Empty, Limited};
use hyper::body::Bytes;
use hyper::header::{self, HeaderValue};
use hyper_util::rt::TokioIo;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Largest document accepted.
const MAX_BODY: usize = 1024 * 1024;

/// How the connector identifies itself. Only used with `https`.
#[derive(Clone, PartialEq, Eq)]
pub enum HttpAuth {
    /// `Authorization: Bearer <token>`.
    Bearer(String),
    /// `Authorization: Basic ...`.
    Basic {
        /// User name.
        username: String,
        /// Password.
        password: String,
    },
}

impl fmt::Debug for HttpAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Bearer(_) => "Bearer(..)",
            Self::Basic { .. } => "Basic(..)",
        })
    }
}

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpOptions {
    /// `http://` or `https://` URL of the document.
    pub url: String,
    /// PEM file of the CA that signed the server certificate; the system store without it.
    pub ca_file: Option<PathBuf>,
    /// Credentials.
    pub auth: Option<HttpAuth>,
    /// Longest wait for one request.
    pub timeout: Duration,
}

/// The parts of the request that do not change.
struct Target {
    host: String,
    port: u16,
    authority: String,
    path: String,
    tls: Option<(TlsConnector, ServerName<'static>)>,
    authorization: Option<HeaderValue>,
}

/// The HTTP polling connector.
pub struct HttpConnector {
    target: Target,
    timeout: Duration,
    connected: bool,
}

impl fmt::Debug for HttpConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpConnector")
            .field("authority", &self.target.authority)
            .finish_non_exhaustive()
    }
}

fn config(message: impl Into<String>) -> ConnectorError {
    ConnectorError::Config(message.into())
}

fn refused(message: impl Into<String>) -> ConnectorError {
    ConnectorError::Protocol(message.into())
}

/// The text of `ca_file`, if it is a regular file of at most 1 MiB: a config check reads it, so
/// a device or a pipe must not block or fill the process.
fn ca_text(path: &std::path::Path) -> Option<Vec<u8>> {
    use std::io::Read as _;
    const MOST: u64 = 1 << 20;
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut text = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(MOST + 1).read_to_end(&mut text).ok()?;
    (text.len() as u64 <= MOST).then_some(text)
}

fn tls(ca_file: Option<&PathBuf>) -> Result<TlsConnector, ConnectorError> {
    let mut roots = rustls::RootCertStore::empty();
    match ca_file {
        Some(path) => {
            let text = ca_text(path).ok_or_else(|| config("cannot read ca_file"))?;
            for cert in CertificateDer::pem_slice_iter(&text) {
                roots
                    .add(cert.map_err(|_| config("ca_file is not a PEM certificate file"))?)
                    .map_err(|_| config("ca_file holds a certificate that cannot be used"))?;
            }
        }
        None => {
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        }
    }
    if roots.is_empty() {
        return Err(config("no CA certificate to check the server with"));
    }
    // ring needs no C build (ADR-0004).
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let client = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| config("TLS is not available"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(client)))
}

fn target(o: &HttpOptions) -> Result<Target, ConnectorError> {
    let uri: hyper::Uri = o.url.parse().map_err(|_| config("the URL is not valid"))?;
    let secure = match uri.scheme_str() {
        Some("https") => true,
        Some("http") => false,
        _ => return Err(config("the URL must start with http:// or https://")),
    };
    let authority = uri
        .authority()
        .map(ToString::to_string)
        .filter(|a| !a.contains('@'))
        .ok_or_else(|| config("the URL needs a host and no user name"))?;
    let host = uri
        .host()
        .map(|h| h.trim_start_matches('[').trim_end_matches(']').to_owned())
        .filter(|h| !h.is_empty())
        .ok_or_else(|| config("the URL needs a host"))?;
    if o.auth.is_some() && !secure {
        return Err(config("credentials are only sent over https"));
    }
    let tls = if secure {
        let name = ServerName::try_from(host.clone())
            .map_err(|_| config("the host name cannot be checked by TLS"))?;
        Some((tls(o.ca_file.as_ref())?, name))
    } else {
        None
    };
    let authorization = o
        .auth
        .as_ref()
        .map(|a| {
            let text = match a {
                HttpAuth::Bearer(token) => format!("Bearer {token}"),
                HttpAuth::Basic { username, password } => format!(
                    "Basic {}",
                    base64::engine::general_purpose::STANDARD
                        .encode(format!("{username}:{password}"))
                ),
            };
            let mut value = HeaderValue::from_str(&text)
                .map_err(|_| config("the credentials have characters that HTTP cannot carry"))?;
            value.set_sensitive(true);
            Ok::<_, ConnectorError>(value)
        })
        .transpose()?;
    Ok(Target {
        port: uri.port_u16().unwrap_or(if secure { 443 } else { 80 }),
        path: uri
            .path_and_query()
            .map_or_else(|| "/".to_owned(), ToString::to_string),
        host,
        authority,
        tls,
        authorization,
    })
}

async fn get<S>(stream: S, t: &Target) -> Result<Bytes, ConnectorError>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| refused("HTTP handshake failed"))?;
    let mut request = hyper::Request::get(t.path.as_str())
        .header(header::HOST, t.authority.as_str())
        .header(header::ACCEPT, "application/json")
        .header(header::CONNECTION, "close");
    if let Some(value) = &t.authorization {
        request = request.header(header::AUTHORIZATION, value.clone());
    }
    let request = request
        .body(Empty::<Bytes>::new())
        .map_err(|_| refused("cannot build the request"))?;
    let exchange = async {
        let response = sender
            .send_request(request)
            .await
            .map_err(|_| refused("no HTTP response"))?;
        if response.status() != hyper::StatusCode::OK {
            return Err(refused(format!(
                "HTTP status {}",
                response.status().as_u16()
            )));
        }
        Limited::new(response.into_body(), MAX_BODY)
            .collect()
            .await
            .map(http_body_util::Collected::to_bytes)
            .map_err(|_| refused("response too large or cut off"))
    };
    // The connection drives the request; dropping it closes the socket.
    tokio::pin!(exchange);
    tokio::select! {
        body = &mut exchange => body,
        _ = connection => exchange.await,
    }
}

async fn document(t: &Target) -> Result<serde_json::Value, ConnectorError> {
    let stream = TcpStream::connect((t.host.as_str(), t.port))
        .await
        .map_err(|e| ConnectorError::Connect(e.kind().to_string()))?;
    let body = match &t.tls {
        Some((connector, name)) => {
            let stream = connector
                .connect(name.clone(), stream)
                .await
                .map_err(|_| ConnectorError::Connect("TLS handshake failed".into()))?;
            get(stream, t).await?
        }
        None => get(stream, t).await?,
    };
    if !json_within(&body, MAX_JSON_VALUES) {
        return Err(refused("the response holds too many values"));
    }
    serde_json::from_slice(&body).map_err(|_| refused("the response is not JSON"))
}

fn convert(found: &serde_json::Value, ty: &DataType) -> Result<Value, QualityReason> {
    use serde_json::Value as Json;
    let mismatch = QualityReason::TypeMismatch;
    let value = match (found, ty) {
        (Json::Null, _) => return Err(QualityReason::SourceReported),
        (Json::Bool(b), DataType::Bool) => Value::Bool(*b),
        (Json::String(s), DataType::String) => Value::String(s.clone()),
        // A JSON number has no width; rounding to float32 is what was asked for.
        (Json::Number(n), DataType::Float32) => {
            #[allow(clippy::cast_possible_truncation)]
            let v = n.as_f64().ok_or(mismatch)? as f32;
            if !v.is_finite() {
                return Err(mismatch);
            }
            Value::F32(v)
        }
        (Json::Number(n), _) => n
            .as_i64()
            .map(Value::I64)
            .or_else(|| n.as_u64().map(Value::U64))
            .or_else(|| n.as_f64().map(Value::F64))
            .ok_or(mismatch)?
            .coerce(ty)
            .map_err(|_| mismatch)?,
        _ => return Err(mismatch),
    };
    Ok(value)
}

fn pointer_ok(address: &str) -> bool {
    address.starts_with('/')
}

impl HttpConnector {
    /// Builds the connector: checks the URL, loads the certificates and checks every address.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the problem. The message never holds a credential.
    pub fn new(options: HttpOptions, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        if let Some(p) = points.iter().find(|p| !pointer_ok(&p.address)) {
            return Err(config(format!(
                "point '{}': the address is a JSON Pointer such as /line/temperature",
                p.id
            )));
        }
        Ok(Self {
            target: target(&options)?,
            timeout: options.timeout,
            connected: false,
        })
    }

    async fn fetch(&self) -> Result<serde_json::Value, ConnectorError> {
        timeout(self.timeout, document(&self.target))
            .await
            .map_err(|_| ConnectorError::Timeout("the server did not answer".into()))?
    }
}

impl Connector for HttpConnector {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            browse: false,
            read: true,
            subscribe: false,
            batch: true,
            data_types: vec![
                DataType::Bool,
                DataType::Int8,
                DataType::Int16,
                DataType::Int32,
                DataType::Int64,
                DataType::UInt8,
                DataType::UInt16,
                DataType::UInt32,
                DataType::UInt64,
                DataType::Float32,
                DataType::Float64,
                DataType::String,
            ],
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        self.disconnect().await;
        self.fetch().await?;
        self.connected = true;
        Ok(())
    }

    async fn disconnect(&mut self) {
        self.connected = false;
    }

    async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
        if !self.connected {
            return Err(ConnectorError::Connect("not connected".into()));
        }
        // shortcut: one TCP (and TLS) connection per scan; keep it open if short intervals need it.
        let document = self.fetch().await?;
        Ok(points
            .iter()
            .map(|p| match document.pointer(&p.address) {
                Some(found) => match convert(found, &p.data_type) {
                    Ok(value) => Reading::good(value, None),
                    Err(reason) => Reading::bad(reason),
                },
                None => Reading::bad(QualityReason::SourceReported),
            })
            .collect())
    }
}
