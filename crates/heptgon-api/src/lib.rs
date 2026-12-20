//! Minimal localhost management API (FR-M04, FR-M05 subset, Q-P1-2).
//!
//! Two endpoints: `GET /healthz` (liveness, no token) and `GET /v1/status` (bearer token).
//! The token is random, written to a `0600` file at start-up, compared in constant time and
//! never logged. TLS and the remaining endpoints are Phase 2. The caller binds the listener,
//! and `heptgon-config` only allows loopback addresses.

use std::future::Future;
use std::io;
use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;

/// One connection, as shown by `heptgonctl status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionReport {
    /// Connection id.
    pub id: String,
    /// `disconnected`, `connecting`, `online`, `degraded`, `retrying` or `stopped`.
    pub state: String,
    /// When the state was entered (RFC 3339).
    pub since: String,
    /// A stable error code, if the state came from an error.
    pub error_code: Option<String>,
    /// Number of configured points.
    pub points: usize,
}

/// One sink, as shown by `heptgonctl status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SinkReport {
    /// Sink id.
    pub id: String,
    /// Connected to the broker.
    pub connected: bool,
    /// How often the broker connection was (re)established.
    pub connects: u64,
    /// Messages handed to the MQTT client.
    pub published: u64,
    /// The last connection problem. Never contains credentials.
    pub last_error: Option<String>,
}

/// The answer of `GET /v1/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// `ok` if every sink is connected and every connection is online, else `degraded`.
    pub status: String,
    /// Node id.
    pub node: String,
    /// Daemon version.
    pub version: String,
    /// Daemon epoch (ADR-0007).
    pub epoch: String,
    /// When the daemon started (RFC 3339).
    pub started: String,
    /// The connections.
    pub connections: Vec<ConnectionReport>,
    /// The sinks.
    pub sinks: Vec<SinkReport>,
}

impl Report {
    /// The overall verdict for the given parts.
    #[must_use]
    pub fn verdict(connections: &[ConnectionReport], sinks: &[SinkReport]) -> String {
        let healthy =
            connections.iter().all(|c| c.state == "online") && sinks.iter().all(|s| s.connected);
        if healthy { "ok" } else { "degraded" }.to_owned()
    }
}

/// Where the API gets its data.
pub trait StatusSource: Send + Sync + 'static {
    /// The current status.
    fn report(&self) -> Report;
    /// The Prometheus text page for `GET /metrics`.
    fn metrics(&self) -> String;
}

struct App<S> {
    token: String,
    source: Arc<S>,
}

/// A fresh random token: 32 bytes as 64 hex digits.
///
/// # Errors
/// Returns an error if the operating system has no random source.
pub fn generate_token() -> io::Result<String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Writes `token` to `path` with mode `0600` (replacing an older file).
///
/// # Errors
/// Returns an error if the file cannot be written.
pub fn write_token_file(path: &Path, token: &str) -> io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    // Remove first, so an old file with looser permissions is never reused.
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(token.as_bytes())?;
    file.write_all(b"\n")
}

fn authorized(headers: &HeaderMap, token: &str) -> bool {
    let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let Some(given) = value.strip_prefix("Bearer ") else {
        return false;
    };
    given.as_bytes().ct_eq(token.as_bytes()).into()
}

async fn healthz() -> impl IntoResponse {
    axum::Json(serde_json::json!({ "status": "ok" }))
}

async fn status<S: StatusSource>(State(app): State<Arc<App<S>>>, headers: HeaderMap) -> Response {
    if !authorized(&headers, &app.token) {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            axum::Json(serde_json::json!({ "error": "missing or invalid token" })),
        )
            .into_response();
    }
    axum::Json(app.source.report()).into_response()
}

async fn metrics<S: StatusSource>(State(app): State<Arc<App<S>>>, headers: HeaderMap) -> Response {
    if !authorized(&headers, &app.token) {
        return unauthorized();
    }
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        app.source.metrics(),
    )
        .into_response()
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
        axum::Json(serde_json::json!({ "error": "missing or invalid token" })),
    )
        .into_response()
}

/// The router, for tests and for [`serve`].
pub fn router<S: StatusSource>(token: String, source: Arc<S>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/v1/status", get(status::<S>))
        .route("/metrics", get(metrics::<S>))
        .with_state(Arc::new(App { token, source }))
}

/// Serves the API on `listener` until `shutdown` completes.
///
/// # Errors
/// Returns an error if the server fails.
pub async fn serve<S: StatusSource>(
    listener: TcpListener,
    token: String,
    source: Arc<S>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    axum::serve(listener, router(token, source))
        .with_graceful_shutdown(shutdown)
        .await
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    struct Fixed;

    impl StatusSource for Fixed {
        fn metrics(&self) -> String {
            "# TYPE x gauge\nx 1\n".into()
        }
        fn report(&self) -> Report {
            Report {
                status: "ok".into(),
                node: "edge-01".into(),
                version: "0.1.0".into(),
                epoch: "9f3c2a1b4d5e6f70".into(),
                started: "2026-12-19T00:00:00.000Z".into(),
                connections: vec![],
                sinks: vec![],
            }
        }
    }

    async fn get_raw(
        addr: std::net::SocketAddr,
        path: &str,
        auth: Option<&str>,
    ) -> (u16, String, String) {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let auth = auth
            .map(|t| format!("Authorization: {t}\r\n"))
            .unwrap_or_default();
        s.write_all(
            format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{auth}\r\n").as_bytes(),
        )
        .await
        .unwrap();
        let mut buf = String::new();
        s.read_to_string(&mut buf).await.unwrap();
        let (head, body) = buf.split_once("\r\n\r\n").unwrap();
        let code = head.split(' ').nth(1).unwrap().parse().unwrap();
        (code, head.to_lowercase(), body.to_owned())
    }

    async fn start(token: &str) -> (std::net::SocketAddr, tokio::sync::oneshot::Sender<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(serve(
            listener,
            token.to_owned(),
            Arc::new(Fixed),
            async move {
                let _ = rx.await;
            },
        ));
        (addr, tx)
    }

    #[tokio::test]
    async fn healthz_needs_no_token() {
        let (addr, _stop) = start("secret").await;
        let (code, _, body) = get_raw(addr, "/healthz", None).await;
        assert_eq!((code, body.as_str()), (200, r#"{"status":"ok"}"#));
    }

    #[tokio::test]
    async fn status_requires_the_exact_bearer_token() {
        let (addr, _stop) = start("secret").await;
        for auth in [
            None,
            Some("Bearer wrong"),
            Some("Bearer secre"),
            Some("Bearer secret2"),
            Some("secret"),
            Some("Basic secret"),
        ] {
            let (code, head, body) = get_raw(addr, "/v1/status", auth).await;
            assert_eq!(code, 401, "{auth:?}");
            assert!(head.contains("www-authenticate: bearer"));
            assert!(!body.contains("secret"));
        }
        let (code, _, body) = get_raw(addr, "/v1/status", Some("Bearer secret")).await;
        assert_eq!(code, 200);
        let report: Report = serde_json::from_str(&body).unwrap();
        assert_eq!(
            (report.node.as_str(), report.status.as_str()),
            ("edge-01", "ok")
        );
    }

    #[tokio::test]
    async fn metrics_need_the_token_and_use_the_text_format() {
        let (addr, _stop) = start("secret").await;
        let (code, _, _) = get_raw(addr, "/metrics", None).await;
        assert_eq!(code, 401);
        let (code, head, body) = get_raw(addr, "/metrics", Some("Bearer secret")).await;
        assert_eq!(code, 200);
        assert!(
            head.contains("content-type: text/plain; version=0.0.4"),
            "{head}"
        );
        assert_eq!(body, "# TYPE x gauge\nx 1\n");
    }

    #[tokio::test]
    async fn unknown_paths_and_methods_are_rejected() {
        let (addr, _stop) = start("t").await;
        assert_eq!(get_raw(addr, "/v1/config", Some("Bearer t")).await.0, 404);
        assert_eq!(get_raw(addr, "/", None).await.0, 404);
    }

    #[test]
    fn tokens_are_random_hex_and_the_file_is_private() {
        let a = generate_token().unwrap();
        let b = generate_token().unwrap();
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);

        let dir = std::env::temp_dir().join(format!("heptgon-api-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("token");
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_token_file(&path, &a).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), a);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn verdict_is_degraded_unless_everything_is_up() {
        let online = ConnectionReport {
            id: "c".into(),
            state: "online".into(),
            since: String::new(),
            error_code: None,
            points: 1,
        };
        let retry = ConnectionReport {
            state: "retrying".into(),
            ..online.clone()
        };
        let up = SinkReport {
            id: "s".into(),
            connected: true,
            connects: 1,
            published: 0,
            last_error: None,
        };
        let down = SinkReport {
            connected: false,
            ..up.clone()
        };
        assert_eq!(
            Report::verdict(std::slice::from_ref(&online), std::slice::from_ref(&up)),
            "ok"
        );
        assert_eq!(Report::verdict(&[retry], &[up]), "degraded");
        assert_eq!(Report::verdict(&[online], &[down]), "degraded");
    }
}
