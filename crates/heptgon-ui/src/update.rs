//! Whether a newer release exists (FR-U11). It only asks and tells: nothing is downloaded or
//! installed, and it is off unless the settings file turns it on.

use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, Uri, header};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::time::{Instant, timeout};
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

/// The latest release of the project on GitHub.
pub(crate) const DEFAULT_URL: &str =
    "https://api.github.com/repos/GONSTERS/gonsters-heptgon/releases/latest";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const LIMIT: Duration = Duration::from_secs(10);
const MAX_ANSWER: usize = 1024 * 1024;
const KEEP: Duration = Duration::from_secs(6 * 3600);
const KEEP_FAILED: Duration = Duration::from_secs(300);

/// The answer of `GET /api/update`. No text of the other server is in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Update {
    enabled: bool,
    current: &'static str,
    latest: Option<String>,
    newer: bool,
    failed: bool,
}

pub(crate) struct Checker {
    url: Option<String>,
    /// Held while one request runs, so that many pages make one request.
    last: Mutex<Option<(Instant, Option<Version>)>>,
}

type Version = (u64, u64, u64);

fn version(text: &str) -> Option<Version> {
    let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
    let mut next = || parts.next()?.parse().ok();
    let found = (next()?, next()?, next()?);
    parts.next().is_none().then_some(found)
}

/// `https`, or plain `http` on this machine only.
pub(crate) fn usable(url: &str) -> bool {
    let Ok(url) = url.parse::<Uri>() else {
        return false;
    };
    match (url.scheme_str(), url.host()) {
        (Some("https"), Some(_)) => true,
        (Some("http"), Some(host)) => matches!(host, "127.0.0.1" | "[::1]" | "localhost"),
        _ => false,
    }
}

async fn ask<S>(stream: S, url: &Uri, host: &str) -> Option<Version>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .ok()?;
    let connection = tokio::spawn(connection);
    let request = Request::get(url.path_and_query()?.as_str())
        .header(header::HOST, host)
        // GitHub wants one. It says nothing about this gateway.
        .header(header::USER_AGENT, "heptgon-ui")
        .header(header::ACCEPT, "application/json")
        .body(Body::empty())
        .ok()?;
    let answer = sender.send_request(request).await.ok()?;
    let found = if answer.status() == StatusCode::OK {
        let body = to_bytes(Body::new(answer.into_body()), MAX_ANSWER)
            .await
            .ok()?;
        let body: serde_json::Value = serde_json::from_slice(&body).ok()?;
        version(body.get("tag_name")?.as_str()?)
    } else {
        None
    };
    connection.abort();
    found
}

async fn latest(url: &str) -> Option<Version> {
    let url: Uri = url.parse().ok()?;
    let tls = url.scheme_str() == Some("https");
    let host = url.host()?.to_owned();
    let name = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let port = url.port_u16().unwrap_or(if tls { 443 } else { 80 });
    let stream = TcpStream::connect((name.as_str(), port)).await.ok()?;
    let authority = url.authority()?.as_str().to_owned();
    if !tls {
        return ask(stream, &url, &authority).await;
    }
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    let config = ClientConfig::builder_with_provider(crate::tls::provider())
        .with_safe_default_protocol_versions()
        .ok()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = ServerName::try_from(name).ok()?;
    let stream = TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await
        .ok()?;
    ask(stream, &url, &authority).await
}

impl Checker {
    pub(crate) fn new(url: Option<String>) -> Self {
        Self {
            url,
            last: Mutex::new(None),
        }
    }

    pub(crate) async fn get(&self) -> Update {
        let mut update = Update {
            enabled: self.url.is_some(),
            current: CURRENT,
            latest: None,
            newer: false,
            failed: false,
        };
        let Some(url) = &self.url else {
            return update;
        };
        let mut last = self.last.lock().await;
        let fresh = last
            .filter(|(at, found)| at.elapsed() < if found.is_some() { KEEP } else { KEEP_FAILED });
        let found = if let Some((_, found)) = fresh {
            found
        } else {
            let found = timeout(LIMIT, latest(url)).await.ok().flatten();
            if found.is_none() {
                tracing::warn!("the update check did not work");
            }
            *last = Some((Instant::now(), found));
            found
        };
        match found {
            Some(found) => {
                update.newer = version(CURRENT).is_some_and(|current| found > current);
                update.latest = Some(format!("{}.{}.{}", found.0, found.1, found.2));
            }
            None => update.failed = true,
        }
        update
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    use super::*;

    /// Answers one request with `body`, and gives back what was asked.
    async fn server(body: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/latest", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut asked = [0; 2048];
            let n = stream.read(&mut asked).await.unwrap();
            let answer = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(answer.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&asked[..n]).into_owned()
        });
        (url, task)
    }

    #[tokio::test]
    async fn a_newer_release_is_told_and_asked_for_once() {
        let (url, asked) = server(r#"{"tag_name":"v999.0.1","body":"<script>"}"#).await;
        let checker = Checker::new(Some(url));
        let update = checker.get().await;
        assert_eq!(update.latest.as_deref(), Some("999.0.1"));
        assert!(update.newer && !update.failed);
        // The server is gone: the answer is the kept one.
        assert_eq!(checker.get().await, update);
        assert!(asked.await.unwrap().contains("user-agent: heptgon-ui"));
    }

    #[tokio::test]
    async fn off_asks_nothing_and_a_strange_answer_is_a_failure() {
        let off = Checker::new(None).get().await;
        assert!(!off.enabled && !off.failed && off.latest.is_none());
        let (url, _asked) = server(r#"{"tag_name":"nightly"}"#).await;
        let update = Checker::new(Some(url)).get().await;
        assert!(update.failed && !update.newer && update.latest.is_none());
    }

    #[test]
    fn versions_and_addresses() {
        assert_eq!(version("v1.2.0"), Some((1, 2, 0)));
        assert!(version("1.10.0") > version("1.9.9"));
        for bad in ["1.2", "1.2.3.4", "v1.2.0-rc1", ""] {
            assert_eq!(version(bad), None, "{bad}");
        }
        assert!(usable(DEFAULT_URL) && usable("http://127.0.0.1:1/x"));
        for bad in ["http://example.com/x", "ftp://x/y", "not a url"] {
            assert!(!usable(bad), "{bad}");
        }
    }
}
