//! The web server: sign-in, sessions and browser protection (ADR-0032).

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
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
use axum::serve::Listener;
use axum::{Extension, Json, Router};
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, watch};
use tokio::task::{self, JoinSet};
use tokio::time::{Instant, timeout};
use tokio_rustls::TlsAcceptor;

use crate::limiter::{self, Attempt, Limiter};
use crate::sessions::Sessions;
use crate::settings::Settings;
use crate::stream::WriteLimit;
use crate::users::{Role, User, UserStore};

const MAX_BODY: usize = 16 * 1024;
const MAX_HEAD: usize = 32 * 1024;
const MAX_CONNECTIONS: usize = 256;
const MAX_CONNECTIONS_PER_CLIENT: usize = 64;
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

/// Whether [`ROUTES`] has this route. Another one would have no session check, so it stays shut.
fn listed(method: &Method, path: &str) -> bool {
    let method = if method == Method::HEAD {
        "GET"
    } else {
        method.as_str()
    };
    ROUTES
        .iter()
        .any(|route| route.method == method && matches_path(route.path, path))
}

/// Whether `path` fits a route path, in which `{name}` stands for one segment.
fn matches_path(route: &str, path: &str) -> bool {
    let mut segments = path.split('/');
    route.split('/').all(|expected| {
        segments
            .next()
            .is_some_and(|s| s == expected || (expected.starts_with('{') && !s.is_empty()))
    }) && segments.next().is_none()
}

/// The outermost layer: refuses foreign requests, and adds the headers to every answer.
async fn protect(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let api = path == "/api" || path.starts_with("/api/");
    let listed = !api || listed(request.method(), path);
    let mut response = match state.check_sender(&request) {
        Ok(()) if listed => next.run(request).await,
        Ok(()) => Failure::NotFound.into_response(),
        Err(failure) => failure.into_response(),
    };
    // Except the empty 400 or 431 that hyper itself sends for a request it cannot parse.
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

/// A counted login attempt. Dropped before the password was checked, it is taken back.
struct PendingLogin {
    state: AppState,
    attempt: Option<Attempt>,
}

impl PendingLogin {
    /// Checks the password, and counts and logs the result.
    fn check(mut self, user: &str, password: &str, peer: SocketAddr) -> Result<User, Failure> {
        let users = &self.state.0.users;
        let verified = users.verify(user, password).map_err(internal)?;
        let Some(verified) = verified else {
            // People type passwords into the name field, so only a real name is logged.
            let known = matches!(users.get(user), Ok(Some(_)));
            // It stays counted.
            self.attempt = None;
            audit(
                if known { user } else { "unknown" },
                "login",
                "denied",
                peer,
            );
            return Err(Failure::BadCredentials);
        };
        if let Some(attempt) = self.attempt.take() {
            lock(&self.state.0.limiter).succeeded(&attempt);
        }
        audit(user, "login", "ok", peer);
        Ok(verified)
    }
}

impl Drop for PendingLogin {
    fn drop(&mut self) {
        if let Some(attempt) = self.attempt.take() {
            lock(&self.state.0.limiter).take_back(&attempt);
        }
    }
}

/// This future is dropped when the client leaves.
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
    let pending = PendingLogin {
        state: state.clone(),
        attempt: Some(attempt),
    };
    let turn = Arc::clone(&shared.password_checks).acquire_owned();
    let Ok(Ok(turn)) = timeout(PASSWORD_QUEUE_LIMIT, turn).await else {
        return Err(Failure::Busy);
    };
    let name = user.clone();
    // Goes on when the client is gone, so the turn and the counting belong in here.
    let checked = task::spawn_blocking(move || {
        let _turn = turn;
        pending.check(&name, &password, peer)
    });
    let verified = checked.await.map_err(internal)??;
    // Only out here, so that a client that is gone leaves no session.
    let id = {
        let mut sessions = lock(&shared.sessions);
        if let Some(old) = state.session_id(&headers) {
            sessions.end(old);
        }
        let id = sessions.start(&user, &verified.hash, Instant::now());
        id.map_err(internal)?
    };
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
    protected(router, state)
}

/// Adds what every request passes before it reaches a route.
fn protected(router: Router<AppState>, state: AppState) -> Router {
    router
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(middleware::from_fn_with_state(state.clone(), protect))
        .with_state(state)
}

/// Serves `app` until `stop` completes; then open requests get 5 seconds to finish.
///
/// Not `axum::serve`: it neither closes a client that never finishes its headers or never reads,
/// nor limits the number of connections.
pub async fn serve(
    mut listener: impl Listener<Io = TcpStream, Addr = SocketAddr>,
    tls: Option<TlsAcceptor>,
    app: Router,
    stop: impl Future<Output = ()>,
) {
    let (stopping, stopped) = watch::channel(false);
    let mut connections = JoinSet::new();
    let mut clients: HashMap<task::Id, IpAddr> = HashMap::new();
    let mut stop = pin!(stop);
    loop {
        tokio::select! {
            // In this order, so that a connection that has ended does not count for a new one.
            biased;
            () = &mut stop => break,
            Some(ended) = connections.join_next_with_id() => {
                clients.remove(&ended.map_or_else(|e| e.id(), |(id, ())| id));
            }
            (stream, peer) = listener.accept(), if connections.len() < MAX_CONNECTIONS => {
                let client = limiter::client(peer.ip());
                // A reverse proxy on this machine sends everybody's requests.
                let limited = !peer.ip().to_canonical().is_loopback();
                let open = clients.values().filter(|c| **c == client).count();
                if limited && open >= MAX_CONNECTIONS_PER_CLIENT {
                    tracing::debug!(%peer, "too many connections");
                    continue;
                }
                let task = connections.spawn(connection(
                    WriteLimit::new(stream),
                    peer,
                    tls.clone(),
                    app.clone(),
                    stopped.clone(),
                ));
                clients.insert(task.id(), client);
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
    stream: WriteLimit<TcpStream>,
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
    use hyper::service::Service as _;

    use super::*;

    const PASSWORD: &str = "correct horse battery";

    fn state() -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let users = UserStore::open(dir.path()).unwrap();
        users.add("ana", Role::Viewer, PASSWORD).unwrap();
        let state = AppState(Arc::new(Shared {
            hosts: vec!["gw".into()],
            tls: true,
            users,
            sessions: Mutex::default(),
            limiter: Mutex::default(),
            password_checks: Arc::new(Semaphore::new(MAX_PASSWORD_CHECKS)),
        }));
        (dir, state)
    }

    async fn sign_in(state: &AppState, password: &str) -> Result<Response, Failure> {
        login(
            State(state.clone()),
            ConnectInfo(([10, 0, 0, 7], 5000).into()),
            HeaderMap::new(),
            Body(Login {
                user: "ana".into(),
                password: password.into(),
            }),
        )
        .await
    }

    /// What the server does when the client leaves: polled until it waits, then dropped.
    async fn leave(request: impl Future<Output = Result<Response, Failure>>) {
        tokio::select! {
            biased;
            _ = request => unreachable!("it has to wait"),
            () = std::future::ready(()) => {}
        }
    }

    /// Waits until no password check runs any more.
    async fn settled(state: &AppState) {
        drop(state.0.password_checks.acquire_many(2).await.unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn a_password_check_waits_5_seconds_for_its_turn_and_then_does_not_count() {
        let (_dir, state) = state();
        let turns = state.0.password_checks.acquire_many(2).await.unwrap();
        // More often than the limit for failures.
        for _ in 0..7 {
            let start = Instant::now();
            let answer = sign_in(&state, PASSWORD).await;
            assert!(matches!(answer, Err(Failure::Busy)));
            assert_eq!(start.elapsed().as_secs(), 5);
        }
        drop(turns);
        assert!(sign_in(&state, PASSWORD).await.is_ok());
    }

    #[tokio::test]
    async fn an_attempt_is_taken_back_when_the_client_leaves_before_its_turn() {
        let (_dir, state) = state();
        let turns = state.0.password_checks.acquire_many(2).await.unwrap();
        for _ in 0..7 {
            leave(sign_in(&state, "wrong horse battery")).await;
        }
        drop(turns);
        assert!(sign_in(&state, PASSWORD).await.is_ok());
    }

    #[tokio::test]
    async fn a_check_is_settled_when_the_client_leaves_meanwhile() {
        let (_dir, state) = state();
        for _ in 0..7 {
            leave(sign_in(&state, PASSWORD)).await;
            settled(&state).await;
        }
        // Nobody knows the id of such a session, so there is none.
        assert_eq!(lock(&state.0.sessions).len(), 0);
        assert!(sign_in(&state, PASSWORD).await.is_ok());
        assert_eq!(lock(&state.0.sessions).len(), 1);

        // A failure stays one.
        for _ in 0..5 {
            leave(sign_in(&state, "wrong horse battery")).await;
            settled(&state).await;
        }
        let answer = sign_in(&state, PASSWORD).await;
        assert!(matches!(answer, Err(Failure::TooManyAttempts(_))));
    }

    #[tokio::test]
    async fn an_api_route_that_is_not_listed_does_not_exist() {
        let (_dir, state) = state();
        let router = Router::new()
            .route("/api/extra", get(async || "extra"))
            // The path is listed, the method is not.
            .route("/api/login", get(async || "extra"))
            .route("/apiary", get(async || "extra"));
        let app = TowerToHyperService::new(protected(router, state));
        for (path, status) in [("/api/extra", 404), ("/api/login", 404), ("/apiary", 200)] {
            let request = Request::get(path).header("host", "gw");
            let request = request.body(axum::body::Body::empty()).unwrap();
            assert_eq!(app.call(request).await.unwrap().status(), status, "{path}");
        }
    }

    #[test]
    fn listed_paths_match_by_segment() {
        assert!(matches_path("/api/x/{id}/values", "/api/x/a/values"));
        for path in [
            "/api/x/a",
            "/api/x/a/values/",
            "/api/x/a/b/values",
            "/api/x//values",
        ] {
            assert!(!matches_path("/api/x/{id}/values", path), "{path}");
        }
    }
}
