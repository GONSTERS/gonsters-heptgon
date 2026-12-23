//! The web server: sign-in, sessions and browser protection (ADR-0032).

use std::io;
use std::net::SocketAddr;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRequest, FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get, post};
use axum::{Extension, Json, Router};
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, timeout};
use tokio_rustls::TlsAcceptor;

use crate::limiter::Limiter;
use crate::sessions::Sessions;
use crate::settings::Settings;
use crate::users::{Role, UserStore};

const MAX_BODY: usize = 16 * 1024;
const MAX_HEAD: usize = 32 * 1024;
const MAX_CONNECTIONS: usize = 256;
const HANDSHAKE_LIMIT: Duration = Duration::from_secs(10);
/// For the headers of a request, and again for its body.
const READ_LIMIT: Duration = Duration::from_secs(30);
const FINISH_LIMIT: Duration = Duration::from_secs(5);
/// Each password check takes about 19 MiB and a CPU for a moment.
const MAX_PASSWORD_CHECKS: usize = 2;
const PASSWORD_QUEUE_LIMIT: Duration = Duration::from_secs(5);

const HEALTH_PATH: &str = "/healthz";
/// Sent by the page only when a person used it in the last minute, not when it polls by itself.
const ACTIVE_HEADER: &str = "x-heptgon-active";

/// On every answer. No `Strict-Transport-Security`: it would make the browser's warning about a
/// self-signed certificate impossible to pass.
const SECURITY_HEADERS: [(HeaderName, HeaderValue); 3] = [
    (
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; \
             object-src 'none'",
        ),
    ),
    (
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    ),
    (
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    ),
];

/// A route under `/api`.
pub struct Route {
    /// HTTP method.
    pub method: &'static str,
    /// Path.
    pub path: &'static str,
    /// The router refuses requests without a session.
    pub session: bool,
    handler: fn() -> MethodRouter<AppState>,
}

/// Every route under `/api`. The router is built from this list, so a route is protected unless
/// it says otherwise here.
pub const ROUTES: &[Route] = &[
    Route {
        method: "POST",
        path: "/api/login",
        session: false,
        handler: || post(login),
    },
    Route {
        method: "POST",
        path: "/api/logout",
        session: true,
        handler: || post(logout),
    },
    Route {
        method: "GET",
        path: "/api/session",
        session: true,
        handler: || get(session),
    },
];

/// What the handlers share.
#[derive(Clone)]
pub struct AppState(Arc<Shared>);

struct Shared {
    hosts: Vec<String>,
    tls: bool,
    users: UserStore,
    sessions: Mutex<Sessions>,
    limiter: Mutex<Limiter>,
    password_checks: Arc<Semaphore>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An error answer: `{"code": "..."}`.
#[derive(Debug, Clone, Copy)]
enum Failure {
    SignedOut,
    BadCredentials,
    TooManyAttempts(Duration),
    BadOrigin,
    UnknownHost,
    Busy,
    NotFound,
    Internal,
    BadRequest(StatusCode),
    TooLarge,
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let (status, code) = match self {
            Self::SignedOut => (StatusCode::UNAUTHORIZED, "signed_out"),
            Self::BadCredentials => (StatusCode::UNAUTHORIZED, "bad_credentials"),
            Self::TooManyAttempts(_) => (StatusCode::TOO_MANY_REQUESTS, "too_many_attempts"),
            Self::BadOrigin => (StatusCode::FORBIDDEN, "bad_origin"),
            Self::UnknownHost => (StatusCode::MISDIRECTED_REQUEST, "unknown_host"),
            Self::Busy => (StatusCode::SERVICE_UNAVAILABLE, "busy"),
            Self::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            Self::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
            Self::BadRequest(status) => (status, "bad_request"),
            Self::TooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "too_large"),
        };
        let mut response = (status, Json(serde_json::json!({ "code": code }))).into_response();
        if let Self::TooManyAttempts(wait) = self {
            let seconds = wait.as_millis().div_ceil(1000) as u64;
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, seconds.into());
        }
        response
    }
}

/// Logs the cause, which the answer does not tell.
fn internal(cause: impl std::fmt::Display) -> Failure {
    tracing::error!("request failed: {cause}");
    Failure::Internal
}

/// Records one event for the audit trail, in the form of the daemon's.
fn audit(actor: &str, action: &str, result: &str, peer: SocketAddr) {
    tracing::info!(
        target: "audit",
        actor = %actor,
        action = %action,
        result = %result,
        address = %peer.ip().to_canonical(),
        "audit"
    );
}

/// The value of a header that is there exactly once.
fn single(headers: &HeaderMap, name: HeaderName) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

/// The host of `host[:port]`, an IPv6 address with its brackets.
fn host_name(authority: &str) -> Option<&str> {
    let end = if authority.starts_with('[') {
        authority.find(']')? + 1
    } else {
        authority.find(':').unwrap_or(authority.len())
    };
    let (name, port) = authority.split_at(end);
    let valid = match port.strip_prefix(':') {
        Some(digits) => digits.bytes().all(|b| b.is_ascii_digit()),
        None => port.is_empty(),
    };
    valid.then_some(name)
}

impl AppState {
    /// The state of a server that nobody has signed in to yet.
    #[must_use]
    pub fn new(settings: &Settings, users: UserStore) -> Self {
        Self(Arc::new(Shared {
            hosts: settings.hosts.clone(),
            tls: settings.tls.is_some(),
            users,
            sessions: Mutex::default(),
            limiter: Mutex::default(),
            password_checks: Arc::new(Semaphore::new(MAX_PASSWORD_CHECKS)),
        }))
    }

    /// Against DNS rebinding and requests from other sites.
    fn check_sender(&self, request: &Request) -> Result<(), Failure> {
        let host = single(request.headers(), header::HOST);
        let known = host
            .and_then(host_name)
            .is_some_and(|name| self.0.hosts.iter().any(|h| h.eq_ignore_ascii_case(name)));
        // A health check may use any address.
        if !known && request.uri().path() != HEALTH_PATH {
            return Err(Failure::UnknownHost);
        }
        if matches!(*request.method(), Method::GET | Method::HEAD) {
            return Ok(());
        }
        let origin = single(request.headers(), header::ORIGIN).and_then(|o| o.split_once("://"));
        match origin {
            Some(("https", authority)) if Some(authority) == host => Ok(()),
            Some(("http", authority)) if !self.0.tls && Some(authority) == host => Ok(()),
            _ => Err(Failure::BadOrigin),
        }
    }

    fn cookie_name(&self) -> &'static str {
        // Browsers accept the prefix only from this host itself, over TLS and with `Path=/`.
        if self.0.tls {
            "__Host-heptgon_session"
        } else {
            "heptgon_session"
        }
    }

    fn set_cookie(&self, id: &str, more: &str) -> [(HeaderName, String); 1] {
        let name = self.cookie_name();
        let secure = if self.0.tls { "; Secure" } else { "" };
        [(
            header::SET_COOKIE,
            format!("{name}={id}; HttpOnly; SameSite=Strict; Path=/{secure}{more}"),
        )]
    }

    /// The session id that was sent. Several different ones count as none.
    fn session_id<'a>(&self, headers: &'a HeaderMap) -> Option<&'a [u8]> {
        // As bytes: another service on this host may set cookies that are not ASCII.
        let mut ids = headers
            .get_all(header::COOKIE)
            .iter()
            .flat_map(|value| value.as_bytes().split(|b| *b == b';'))
            .filter_map(|pair| {
                let (name, id) = pair.split_at(pair.iter().position(|b| *b == b'=')?);
                (name.trim_ascii() == self.cookie_name().as_bytes()).then(|| id[1..].trim_ascii())
            });
        let id = ids.next()?;
        ids.all(|other| other == id).then_some(id)
    }

    fn signed_in(&self, headers: &HeaderMap) -> Result<SignedIn, Failure> {
        let id = self.session_id(headers).ok_or(Failure::SignedOut)?;
        let now = Instant::now();
        let session = lock(&self.0.sessions).find(id, now);
        let session = session.ok_or(Failure::SignedOut)?;
        // While the file cannot be read, nobody is let in, and the session waits.
        let user = self.0.users.get(&session.user).map_err(internal)?;
        let Some(user) = user.filter(|user| user.hash == session.hash) else {
            lock(&self.0.sessions).end(id);
            return Err(Failure::SignedOut);
        };
        if single(headers, HeaderName::from_static(ACTIVE_HEADER)) == Some("1") {
            lock(&self.0.sessions).touch(id, now);
        }
        Ok(SignedIn {
            user: session.user,
            role: user.role,
        })
    }
}

/// Who sent the request. Only for routes with [`Route::session`].
#[derive(Debug, Clone, Serialize)]
pub struct SignedIn {
    /// User name.
    pub user: String,
    /// The role at the time of the request.
    pub role: Role,
}

impl FromRequestParts<AppState> for SignedIn {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _: &AppState) -> Result<Self, Response> {
        // Put there by `require_session`.
        let found = parts.extensions.get().cloned();
        found.ok_or_else(|| internal("the route does not ask for a session").into_response())
    }
}

async fn require_session(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    match state.signed_in(request.headers()) {
        Ok(signed_in) => {
            request.extensions_mut().insert(signed_in);
            next.run(request).await
        }
        Err(failure) => failure.into_response(),
    }
}

/// The outermost layer: refuses foreign requests, and adds the headers to every answer.
async fn protect(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let api = request.uri().path().starts_with("/api");
    let mut response = match state.check_sender(&request) {
        Ok(()) => next.run(request).await,
        Err(failure) => failure.into_response(),
    };
    let headers = response.headers_mut();
    headers.extend(SECURITY_HEADERS);
    if api {
        let value = HeaderValue::from_static("no-store");
        headers.insert(header::CACHE_CONTROL, value);
    }
    response
}

/// A JSON body, with this server's limits and error answers.
struct Body<T>(T);

impl<T: serde::de::DeserializeOwned> FromRequest<AppState> for Body<T> {
    type Rejection = Failure;

    async fn from_request(request: Request, state: &AppState) -> Result<Self, Failure> {
        let read = timeout(READ_LIMIT, Json::from_request(request, state));
        match read.await {
            Ok(Ok(Json(body))) => Ok(Self(body)),
            Ok(Err(e)) => Err(match JsonRejection::status(&e) {
                StatusCode::PAYLOAD_TOO_LARGE => Failure::TooLarge,
                StatusCode::UNSUPPORTED_MEDIA_TYPE => {
                    Failure::BadRequest(StatusCode::UNSUPPORTED_MEDIA_TYPE)
                }
                _ => Failure::BadRequest(StatusCode::BAD_REQUEST),
            }),
            Err(_) => Err(Failure::BadRequest(StatusCode::BAD_REQUEST)),
        }
    }
}

#[derive(Deserialize)]
struct Login {
    user: String,
    password: String,
}

async fn login(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Body(Login { user, password }): Body<Login>,
) -> Result<Response, Failure> {
    let shared = &state.0;
    let attempt = lock(&shared.limiter)
        .begin(&user, peer.ip(), Instant::now())
        .map_err(Failure::TooManyAttempts)?;
    let not_checked = |failure| {
        lock(&shared.limiter).take_back(&attempt);
        failure
    };
    let turn = Arc::clone(&shared.password_checks).acquire_owned();
    let Ok(Ok(turn)) = timeout(PASSWORD_QUEUE_LIMIT, turn).await else {
        return Err(not_checked(Failure::Busy));
    };
    let (users, name) = (shared.users.clone(), user.clone());
    let verified = tokio::task::spawn_blocking(move || {
        // Held here, because the check goes on when the client is gone.
        let _turn = turn;
        users.verify(&name, &password)
    });
    let verified = verified.await.map_err(internal)?;
    let Some(verified) = verified.map_err(|e| not_checked(internal(e)))? else {
        // People type passwords into the name field, so only a real name is logged.
        let known = matches!(shared.users.get(&user), Ok(Some(_)));
        audit(
            if known { &user } else { "unknown" },
            "login",
            "denied",
            peer,
        );
        return Err(Failure::BadCredentials);
    };
    lock(&shared.limiter).succeeded(&attempt);
    let id = {
        let mut sessions = lock(&shared.sessions);
        if let Some(old) = state.session_id(&headers) {
            sessions.end(old);
        }
        let id = sessions.start(&user, &verified.hash, Instant::now());
        id.map_err(internal)?
    };
    audit(&user, "login", "ok", peer);
    Ok((StatusCode::NO_CONTENT, state.set_cookie(&id, "")).into_response())
}

async fn logout(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    signed_in: SignedIn,
    headers: HeaderMap,
) -> Response {
    if let Some(id) = state.session_id(&headers) {
        lock(&state.0.sessions).end(id);
    }
    audit(&signed_in.user, "logout", "ok", peer);
    let cookie = state.set_cookie("", "; Max-Age=0");
    (StatusCode::NO_CONTENT, cookie).into_response()
}

async fn session(signed_in: SignedIn) -> Json<SignedIn> {
    Json(signed_in)
}

async fn not_found() -> Failure {
    Failure::NotFound
}

/// All routes. Requests need the client's address as [`ConnectInfo`], which [`serve`] adds.
pub fn app(state: AppState) -> Router {
    let mut router = Router::new().route(HEALTH_PATH, get(async || "ok"));
    for route in ROUTES {
        let mut handler = (route.handler)();
        if route.session {
            let check = middleware::from_fn_with_state(state.clone(), require_session);
            handler = handler.route_layer(check);
        }
        router = router.route(route.path, handler);
    }
    router
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(middleware::from_fn_with_state(state.clone(), protect))
        .with_state(state)
}

/// Serves `app` until `stop` completes; then open requests get 5 seconds to finish.
///
/// Not `axum::serve`: it neither closes a client that never finishes its headers nor limits the
/// number of connections.
pub async fn serve(
    listener: TcpListener,
    tls: Option<TlsAcceptor>,
    app: Router,
    stop: impl Future<Output = ()>,
) {
    let (stopping, stopped) = watch::channel(false);
    let mut connections = JoinSet::new();
    let mut stop = pin!(stop);
    loop {
        tokio::select! {
            () = &mut stop => break,
            Some(_) = connections.join_next() => {}
            accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => match accepted {
                Ok((stream, peer)) => {
                    connections.spawn(connection(
                        stream,
                        peer,
                        tls.clone(),
                        app.clone(),
                        stopped.clone(),
                    ));
                }
                Err(e) if matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionRefused
                ) => {}
                Err(e) => {
                    // Such as too many open files, which does not get better at once.
                    tracing::error!(error = %e, "cannot accept a connection");
                    sleep(Duration::from_secs(1)).await;
                }
            }
        }
    }
    drop(listener);
    let _ = stopping.send(true);
    let finish = async { while connections.join_next().await.is_some() {} };
    // What is still open after that is closed when `connections` is dropped.
    let _ = timeout(FINISH_LIMIT, finish).await;
}

async fn connection(
    stream: TcpStream,
    peer: SocketAddr,
    tls: Option<TlsAcceptor>,
    app: Router,
    stopped: watch::Receiver<bool>,
) {
    let Some(tls) = tls else {
        return http(stream, peer, app, stopped).await;
    };
    match timeout(HANDSHAKE_LIMIT, tls.accept(stream)).await {
        Ok(Ok(stream)) => http(stream, peer, app, stopped).await,
        Ok(Err(e)) => tracing::debug!(%peer, error = %e, "TLS handshake failed"),
        Err(_) => tracing::debug!(%peer, "TLS handshake took too long"),
    }
}

async fn http(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    peer: SocketAddr,
    app: Router,
    mut stopped: watch::Receiver<bool>,
) {
    let app = app.layer(Extension(ConnectInfo(peer)));
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(READ_LIMIT)
        .max_buf_size(MAX_HEAD)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(app));
    let mut connection = pin!(connection);
    let stopping = async {
        let _ = stopped.wait_for(|stopped| *stopped).await;
    };
    let result = tokio::select! {
        result = connection.as_mut() => result,
        () = stopping => {
            connection.as_mut().graceful_shutdown();
            connection.await
        }
    };
    if let Err(e) = result {
        tracing::debug!(%peer, error = %e, "connection ended");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_password_check_waits_5_seconds_for_its_turn_and_then_does_not_count() {
        let dir = tempfile::tempdir().unwrap();
        let users = UserStore::open(dir.path()).unwrap();
        users
            .add("ana", Role::Viewer, "correct horse battery")
            .unwrap();
        let state = AppState(Arc::new(Shared {
            hosts: Vec::new(),
            tls: true,
            users,
            sessions: Mutex::default(),
            limiter: Mutex::default(),
            password_checks: Arc::new(Semaphore::new(MAX_PASSWORD_CHECKS)),
        }));
        let sign_in = || {
            login(
                State(state.clone()),
                ConnectInfo(([10, 0, 0, 7], 5000).into()),
                HeaderMap::new(),
                Body(Login {
                    user: "ana".into(),
                    password: "correct horse battery".into(),
                }),
            )
        };
        let mut turns = state.0.password_checks.acquire_many(2).await.unwrap();
        // More often than the limit for failures.
        for _ in 0..7 {
            let start = Instant::now();
            assert!(matches!(sign_in().await, Err(Failure::Busy)));
            assert_eq!(start.elapsed().as_secs(), 5);
        }
        drop(turns.split(1));
        assert!(sign_in().await.is_ok());
    }
}
