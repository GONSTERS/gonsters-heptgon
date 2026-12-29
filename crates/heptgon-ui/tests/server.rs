//! Sign-in, sessions, TLS and browser protection of the web server (FR-U02, FR-U09).

#![allow(clippy::unwrap_used, clippy::panic)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::serve::Listener;
use heptgon_ui::server::{AppState, ROUTES, app, serve};
use heptgon_ui::settings::Settings;
use heptgon_ui::tls;
use heptgon_ui::users::{Role, UserStore};
use hyper::service::Service as _;
use hyper_util::service::TowerToHyperService;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::oneshot;
use tokio::time::{Instant, advance, timeout};
use tokio_rustls::rustls::pki_types::pem::PemObject as _;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::version::{TLS12, TLS13};
use tokio_rustls::rustls::{ClientConfig, RootCertStore, SupportedProtocolVersion};
use tokio_rustls::{TlsAcceptor, TlsConnector};

const PASSWORD: &str = "correct horse battery";
const PEER: &str = "10.0.0.7:5000";
const MINUTE: Duration = Duration::from_secs(60);
const CSP: &str = "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; \
                   form-action 'self'; object-src 'none'";

struct Ui {
    // Removed when dropped.
    _dir: TempDir,
    settings: Settings,
    users: UserStore,
    app: Router,
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
}

impl Answer {
    fn code(&self) -> String {
        let body: Value = serde_json::from_str(&self.text).unwrap();
        assert_eq!(body.as_object().unwrap().len(), 1, "{body}");
        body["code"].as_str().unwrap().to_owned()
    }

    #[track_caller]
    fn is(&self, status: u16, code: &str) {
        assert_eq!(self.status, status, "{}", self.text);
        assert_eq!(self.code(), code);
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(|v| v.to_str().unwrap())
    }

    /// `name=value` of the cookie that was set.
    fn cookie(&self) -> String {
        let set = self.header("set-cookie").unwrap();
        set.split(';').next().unwrap().to_owned()
    }
}

impl Ui {
    fn new(with_tls: bool) -> Self {
        Self::with(with_tls, |_| {})
    }

    fn with(with_tls: bool, change: impl FnOnce(&mut Settings)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Settings {
            listen: "127.0.0.1:0".parse().unwrap(),
            hosts: vec!["GW.example".into(), "127.0.0.1".into(), "[::1]".into()],
            tls: None,
            api: "127.0.0.1:8080".parse().unwrap(),
            token_file: PathBuf::from("/nonexistent"),
            state_dir: dir.path().to_owned(),
            state_dir_from_env: false,
            config_file: "/etc/heptgon/heptgon.yaml".into(),
            mcp_enabled: false,
            update_url: None,
            fleet: None,
            ldap: None,
            oidc: None,
        };
        change(&mut settings);
        if with_tls {
            let created = tls::create(&settings, &["gw.example".into()]).unwrap();
            settings.tls = Some(created.files);
        }
        let users = UserStore::open(dir.path()).unwrap();
        users.add("ana", Role::Viewer, PASSWORD).unwrap();
        Self {
            app: app(AppState::new(&settings, users.clone()).unwrap()),
            _dir: dir,
            settings,
            users,
        }
    }

    async fn send(&self, peer: &str, request: Request<Body>) -> Answer {
        send(self.app.clone(), peer, request).await
    }

    async fn login_from(&self, peer: &str, user: &str, password: &str) -> Answer {
        self.send(peer, login(user, password)).await
    }

    /// Signs `ana` in and returns the cookie.
    async fn sign_in(&self) -> String {
        let answer = self.login_from(PEER, "ana", PASSWORD).await;
        assert_eq!(answer.status, 204, "{}", answer.text);
        assert_eq!(answer.text, "");
        answer.cookie()
    }

    async fn session(&self, cookie: &str, active: bool) -> Answer {
        let mut request = get("/api/session").header("cookie", cookie);
        if active {
            request = request.header("x-heptgon-active", "1");
        }
        self.send(PEER, request.body(Body::empty()).unwrap()).await
    }
}

async fn send(app: Router, peer: &str, mut request: Request<Body>) -> Answer {
    let peer: SocketAddr = peer.parse().unwrap();
    request.extensions_mut().insert(ConnectInfo(peer));
    let response = TowerToHyperService::new(app).call(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
    Answer {
        status: parts.status,
        headers: parts.headers,
        text: String::from_utf8(bytes.to_vec()).unwrap(),
    }
}

fn get(path: &str) -> axum::http::request::Builder {
    Request::get(path).header("host", "gw.example:8443")
}

fn post(path: &str) -> axum::http::request::Builder {
    Request::post(path)
        .header("host", "gw.example:8443")
        .header("origin", "https://gw.example:8443")
        .header("content-type", "application/json")
}

fn login(user: &str, password: &str) -> Request<Body> {
    let body = json!({"user": user, "password": password}).to_string();
    post("/api/login").body(body.into()).unwrap()
}

/// Longer than any password, so it is refused without a slow hash.
fn wrong() -> String {
    "x".repeat(1025)
}

#[tokio::test]
async fn every_api_route_except_login_and_session_needs_a_session() {
    let ui = Ui::new(true);
    let open: Vec<_> = ROUTES.iter().filter(|r| !r.session).collect();
    let open: Vec<_> = open.iter().map(|r| (r.method, r.path)).collect();
    assert_eq!(
        open,
        [
            ("POST", "/api/login"),
            ("GET", "/api/oidc"),
            ("GET", "/api/oidc/start"),
            ("GET", "/api/oidc/callback"),
        ]
    );
    for route in ROUTES.iter().filter(|r| r.session) {
        for cookie in ["", "__Host-heptgon_session=0123"] {
            let method: Method = route.method.parse().unwrap();
            let request = post(route.path)
                .method(method)
                .header("cookie", cookie)
                .body(Body::empty())
                .unwrap();
            let answer = ui.send(PEER, request).await;
            answer.is(401, "signed_out");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_session_shows_who_is_signed_in() {
    let ui = Ui::new(true);
    let answer = ui.login_from(PEER, "ana", PASSWORD).await;
    let set = answer.header("set-cookie").unwrap();
    let (cookie, attributes) = set.split_once("; ").unwrap();
    assert_eq!(attributes, "HttpOnly; SameSite=Strict; Path=/; Secure");
    let id = cookie.strip_prefix("__Host-heptgon_session=").unwrap();
    assert_eq!(id.len(), 64);
    let answer = ui.session(cookie, false).await;
    assert_eq!(answer.status, 200);
    let body: Value = serde_json::from_str(&answer.text).unwrap();
    assert_eq!(body, json!({"user": "ana", "role": "viewer"}));
    // The name without the prefix, which another origin could have set, does not count.
    let plain = format!("heptgon_session={id}");
    ui.session(&plain, false).await.is(401, "signed_out");

    let ui = Ui::new(false);
    let answer = ui.login_from(PEER, "ana", PASSWORD).await;
    let set = answer.header("set-cookie").unwrap();
    assert!(set.starts_with("heptgon_session="), "{set}");
    assert!(set.ends_with("; HttpOnly; SameSite=Strict; Path=/"));
}

#[tokio::test(start_paused = true)]
async fn sessions_end_after_30_idle_minutes_even_while_polling() {
    let ui = Ui::new(true);
    let cookie = ui.sign_in().await;
    advance(20 * MINUTE).await;
    assert_eq!(ui.session(&cookie, true).await.status, 200);
    for _ in 0..5 {
        advance(5 * MINUTE).await;
        assert_eq!(ui.session(&cookie, false).await.status, 200);
    }
    advance(5 * MINUTE).await;
    ui.session(&cookie, false).await.is(401, "signed_out");
    ui.session(&cookie, true).await.is(401, "signed_out");
}

#[tokio::test(start_paused = true)]
async fn sessions_end_after_12_hours_even_when_active() {
    let ui = Ui::new(true);
    let cookie = ui.sign_in().await;
    for _ in 0..35 {
        advance(20 * MINUTE).await;
        assert_eq!(ui.session(&cookie, true).await.status, 200);
    }
    advance(20 * MINUTE).await;
    ui.session(&cookie, true).await.is(401, "signed_out");
}

#[tokio::test(start_paused = true)]
async fn removing_a_user_ends_the_session() {
    let ui = Ui::new(true);
    let cookie = ui.sign_in().await;
    ui.users.remove("ana").unwrap();
    ui.session(&cookie, true).await.is(401, "signed_out");

    // Also when the user was added again before the next request.
    ui.users.add("ana", Role::Viewer, PASSWORD).unwrap();
    ui.session(&cookie, true).await.is(401, "signed_out");
    let cookie = ui.sign_in().await;
    ui.users.remove("ana").unwrap();
    ui.users.add("ana", Role::Engineer, PASSWORD).unwrap();
    ui.session(&cookie, true).await.is(401, "signed_out");
}

#[tokio::test(start_paused = true)]
async fn a_changed_role_applies_at_once() {
    let ui = Ui::new(true);
    let cookie = ui.sign_in().await;
    let file = ui.settings.state_dir.join("users.json");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("viewer", "engineer")).unwrap();
    let answer = ui.session(&cookie, false).await;
    assert!(answer.text.contains("engineer"), "{}", answer.text);
}

#[tokio::test(start_paused = true)]
async fn a_damaged_users_file_signs_nobody_in_and_keeps_sessions() {
    let ui = Ui::new(true);
    let cookie = ui.sign_in().await;
    let file = ui.settings.state_dir.join("users.json");
    let text = std::fs::read(&file).unwrap();
    std::fs::write(&file, "{").unwrap();
    ui.session(&cookie, true).await.is(500, "internal");
    // More often than the limit: this is not a failed attempt.
    for _ in 0..7 {
        let answer = ui.login_from(PEER, "ana", PASSWORD).await;
        answer.is(500, "internal");
    }
    std::fs::write(&file, text).unwrap();
    assert_eq!(ui.session(&cookie, true).await.status, 200);
}

#[tokio::test(start_paused = true)]
async fn logout_invalidates_the_cookie_on_the_server() {
    let ui = Ui::new(true);
    let cookie = ui.sign_in().await;
    let request = post("/api/logout").header("cookie", &cookie);
    let answer = ui.send(PEER, request.body(Body::empty()).unwrap()).await;
    assert_eq!((answer.status.as_u16(), answer.text.as_str()), (204, ""));
    assert_eq!(answer.cookie(), "__Host-heptgon_session=");
    assert!(answer.header("set-cookie").unwrap().contains("; Max-Age=0"));
    ui.session(&cookie, false).await.is(401, "signed_out");
}

#[tokio::test(start_paused = true)]
async fn a_new_login_replaces_the_session_of_its_cookie() {
    let ui = Ui::new(true);
    let old = ui.sign_in().await;
    let mut request = login("ana", PASSWORD);
    let value = old.parse().unwrap();
    request.headers_mut().insert(header::COOKIE, value);
    let new = ui.send(PEER, request).await.cookie();
    assert_ne!(old, new);
    ui.session(&old, false).await.is(401, "signed_out");
    assert_eq!(ui.session(&new, false).await.status, 200);
}

#[tokio::test(start_paused = true)]
async fn several_or_odd_cookies_are_not_signed_in() {
    let ui = Ui::new(true);
    let cookie = ui.sign_in().await;
    // Cookies of another service on this host.
    let mut request = get("/api/session").body(Body::empty()).unwrap();
    let value = format!("theme=grün; {cookie}; x");
    let value = axum::http::HeaderValue::from_bytes(value.as_bytes()).unwrap();
    request.headers_mut().insert(header::COOKIE, value);
    assert_eq!(ui.send(PEER, request).await.status, 200);
    for bad in [
        format!("{cookie}; __Host-heptgon_session=0"),
        format!("__Host-heptgon_session=; {cookie}"),
        format!("{cookie}0"),
        "__Host-heptgon_session".into(),
        "=;;=".into(),
    ] {
        ui.session(&bad, false).await.is(401, "signed_out");
    }
    let mut request = get("/api/session").body(Body::empty()).unwrap();
    for value in [cookie.as_bytes(), b"__Host-heptgon_session=\xff"] {
        let value = axum::http::HeaderValue::from_bytes(value).unwrap();
        request.headers_mut().append(header::COOKIE, value);
    }
    ui.send(PEER, request).await.is(401, "signed_out");
}

#[tokio::test]
async fn a_post_with_a_foreign_or_missing_origin_is_refused() {
    async fn status(ui: &Ui, method: &str, path: &str, host: &str, origins: &[&str]) -> Answer {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", host);
        for origin in origins {
            request = request.header("origin", *origin);
        }
        ui.send(PEER, request.body(Body::empty()).unwrap()).await
    }
    let ui = Ui::new(true);
    let host = "gw.example:8443";
    for origins in [
        &[][..],
        &["null"],
        &["https://evil.example"],
        &["https://gw.example"],
        &["https://gw.example:8443.evil.example"],
        &["https://gw.example:8443/"],
        &["http://gw.example:8443"],
        &["gw.example:8443"],
        &["https://gw.example:8443", "https://gw.example:8443"],
    ] {
        for (method, path) in [
            ("POST", "/api/login"),
            ("POST", "/api/logout"),
            ("DELETE", "/api/session"),
            ("OPTIONS", "/nothing"),
        ] {
            let answer = status(&ui, method, path, host, origins).await;
            answer.is(403, "bad_origin");
        }
        assert_eq!(status(&ui, "GET", "/x", host, origins).await.status, 404);
    }
    let same = status(
        &ui,
        "POST",
        "/api/logout",
        host,
        &["https://gw.example:8443"],
    )
    .await;
    same.is(401, "signed_out");
    // Another accepted host is still another origin.
    let other = status(&ui, "POST", "/api/logout", "[::1]", &["https://127.0.0.1"]).await;
    other.is(403, "bad_origin");

    // Without TLS a local reverse proxy may add it.
    let ui = Ui::new(false);
    for origin in ["https://gw.example:8443", "http://gw.example:8443"] {
        let answer = status(&ui, "POST", "/api/logout", host, &[origin]).await;
        answer.is(401, "signed_out");
    }
    let foreign = status(&ui, "POST", "/api/logout", host, &["ftp://gw.example:8443"]).await;
    foreign.is(403, "bad_origin");
}

#[tokio::test]
async fn an_unknown_host_header_is_refused() {
    async fn ask(ui: &Ui, path: &str, hosts: &[&str]) -> Answer {
        let mut request = Request::get(path);
        for host in hosts {
            request = request.header("host", *host);
        }
        ui.send(PEER, request.body(Body::empty()).unwrap()).await
    }
    let ui = Ui::new(true);
    for hosts in [
        &[][..],
        &["evil.example"],
        &["evil.example:8443"],
        &["gw.example.evil.example"],
        &["gw.example", "gw.example"],
        &["gw.example:80:80"],
        &["gw.example:x"],
        &["user@gw.example"],
        &["::1"],
        &["[::1"],
        &["[::1]x"],
        &[""],
        &[":8443"],
    ] {
        for path in ["/api/session", "/"] {
            ask(&ui, path, hosts).await.is(421, "unknown_host");
        }
        let health = ask(&ui, "/healthz", hosts).await;
        assert_eq!((health.status.as_u16(), health.text.as_str()), (200, "ok"));
    }
    for host in ["gw.example", "Gw.Example:1", "[::1]:8443", "127.0.0.1"] {
        let answer = ask(&ui, "/api/session", &[host]).await;
        answer.is(401, "signed_out");
    }
}

#[tokio::test(start_paused = true)]
async fn wrong_user_and_wrong_password_answer_the_same() {
    let ui = Ui::new(true);
    let a = ui.login_from(PEER, "ana", "wrong horse battery").await;
    let b = ui.login_from(PEER, "nobody", "wrong horse battery").await;
    a.is(401, "bad_credentials");
    assert_eq!((a.status, a.headers, a.text), (b.status, b.headers, b.text));
}

#[tokio::test(start_paused = true)]
async fn the_sixth_failure_for_an_account_and_address_is_limited() {
    let ui = Ui::new(true);
    for _ in 0..5 {
        let answer = ui.login_from(PEER, "ana", &wrong()).await;
        answer.is(401, "bad_credentials");
    }
    // The right password does not help, nor does another port.
    let answer = ui.login_from("10.0.0.7:6000", "ana", PASSWORD).await;
    answer.is(429, "too_many_attempts");
    assert_eq!(answer.header("retry-after"), Some("60"));
    let other = ui.login_from("10.0.0.8:5000", "ana", PASSWORD).await;
    assert_eq!(other.status, 204);
    advance(MINUTE).await;
    assert_eq!(ui.login_from(PEER, "ana", PASSWORD).await.status, 204);
}

#[tokio::test(start_paused = true)]
async fn twenty_failures_from_an_address_limit_the_address() {
    let ui = Ui::new(true);
    for n in 0..20 {
        let answer = ui.login_from(PEER, &format!("user{n}"), &wrong()).await;
        answer.is(401, "bad_credentials");
    }
    let answer = ui.login_from(PEER, "ana", PASSWORD).await;
    answer.is(429, "too_many_attempts");
    assert_eq!(answer.header("retry-after"), Some("60"));
}

#[tokio::test(start_paused = true)]
async fn parallel_requests_do_not_pass_the_limit() {
    let ui = Ui::new(true);
    let tasks: Vec<_> = (0..12)
        .map(|_| {
            let app = ui.app.clone();
            tokio::spawn(async move { send(app, PEER, login("ana", &wrong())).await.status })
        })
        .collect();
    let mut answers = Vec::new();
    for task in tasks {
        answers.push(task.await.unwrap().as_u16());
    }
    answers.sort_unstable();
    assert_eq!(answers, [[401; 5].as_slice(), &[429; 7]].concat());
}

#[tokio::test]
async fn bad_bodies_are_refused() {
    let ui = Ui::new(true);
    for body in [
        "",
        "{",
        "[]",
        r#"{"user":"ana"}"#,
        r#"{"user":1,"password":""}"#,
    ] {
        let request = post("/api/login").body(body.into()).unwrap();
        ui.send(PEER, request).await.is(400, "bad_request");
    }
    let mut request = login("ana", PASSWORD);
    let value = "text/plain".parse().unwrap();
    request.headers_mut().insert(header::CONTENT_TYPE, value);
    ui.send(PEER, request).await.is(415, "bad_request");
    let large = login("ana", &"x".repeat(16 * 1024));
    ui.send(PEER, large).await.is(413, "too_large");
}

#[tokio::test]
async fn security_headers_are_on_every_answer() {
    let ui = Ui::new(true);
    let empty = Body::empty;
    let requests = [
        (200, get("/healthz").body(empty()).unwrap()),
        (401, get("/api/session").body(empty()).unwrap()),
        (404, get("/api/nothing").body(empty()).unwrap()),
        (404, get("/api/login").body(empty()).unwrap()),
        (200, get("/").body(empty()).unwrap()),
        (404, get("/overview").body(empty()).unwrap()),
        (404, post("/").body(empty()).unwrap()),
        (
            403,
            Request::post("/api/login")
                .header("host", "gw.example")
                .body(empty())
                .unwrap(),
        ),
        (421, Request::get("/api/session").body(empty()).unwrap()),
        (413, login("ana", &"x".repeat(16 * 1024))),
        (400, post("/api/login").body("{".into()).unwrap()),
        (204, login("ana", PASSWORD)),
    ];
    for (status, request) in requests {
        let path = request.uri().path().to_owned();
        let answer = ui.send(PEER, request).await;
        assert_eq!(answer.status, status, "{path}");
        assert_eq!(answer.header("content-security-policy"), Some(CSP));
        assert_eq!(answer.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(answer.header("referrer-policy"), Some("no-referrer"));
        let cache = match (path.as_str(), status) {
            ("/", 200) => Some("no-cache"),
            _ => path.starts_with("/api").then_some("no-store"),
        };
        assert_eq!(answer.header("cache-control"), cache, "{path}");
        assert_eq!(answer.header("strict-transport-security"), None);
        if status == 404 {
            answer.is(404, "not_found");
        }
    }
}

/// Shows clients from 127.0.0.2 and up as clients from the network. 127.0.0.1 stays itself.
struct Renamed(TcpListener);

impl Listener for Renamed {
    type Io = TcpStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (TcpStream, SocketAddr) {
        let (stream, mut peer) = Listener::accept(&mut self.0).await;
        let from = peer.ip().to_string();
        let shown = match from.as_str() {
            "127.0.0.2" => "10.0.0.2",
            "127.0.0.3" => "::ffff:10.0.0.2",
            "127.0.0.4" => "2001:db8:0:1::1",
            "127.0.0.5" => "2001:db8:0:1:9::2",
            same => same,
        };
        peer.set_ip(shown.parse().unwrap());
        (stream, peer)
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.0.local_addr()
    }
}

/// The real server on a free port.
struct Running {
    ui: Ui,
    address: SocketAddr,
    stop: oneshot::Sender<()>,
    server: tokio::task::JoinHandle<()>,
}

impl Running {
    async fn start(with_tls: bool) -> Self {
        let ui = Ui::new(with_tls);
        let files = ui.settings.tls.as_ref();
        let acceptor = files.map(|f| TlsAcceptor::from(tls::server_config(f).unwrap()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel();
        let server = tokio::spawn(serve(Renamed(listener), acceptor, ui.app.clone(), async {
            let _ = stopped.await;
        }));
        Self {
            ui,
            address,
            stop,
            server,
        }
    }

    async fn connect(&self) -> TcpStream {
        TcpStream::connect(self.address).await.unwrap()
    }

    /// Connects from 127.0.0.`n`, see [`Renamed`].
    async fn connect_from(&self, n: u8) -> TcpStream {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind(([127, 0, 0, n], 0).into()).unwrap();
        socket.connect(self.address).await.unwrap()
    }

    async fn connect_tls(
        &self,
        versions: &[&'static SupportedProtocolVersion],
    ) -> tokio_rustls::client::TlsStream<TcpStream> {
        let mut roots = RootCertStore::empty();
        let cert = &self.ui.settings.tls.as_ref().unwrap().cert;
        roots
            .add(CertificateDer::from_pem_file(cert).unwrap())
            .unwrap();
        #[allow(deprecated)]
        let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
        let mut config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(versions)
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        let name = ServerName::try_from("gw.example").unwrap();
        let connector = TlsConnector::from(Arc::new(config));
        connector.connect(name, self.connect().await).await.unwrap()
    }
}

/// Sends one request and reads until the server closes.
async fn ask(mut stream: impl AsyncRead + AsyncWrite + Unpin) -> String {
    let request = "GET /healthz HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n";
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    text
}

/// How long until the server closes, on a clock that jumps ahead while nothing happens.
async fn closed_after(mut stream: TcpStream) -> Duration {
    let start = Instant::now();
    tokio::time::pause();
    let mut rest = Vec::new();
    let _ = stream.read_to_end(&mut rest).await;
    start.elapsed()
}

#[tokio::test]
async fn a_client_that_never_finishes_the_handshake_does_not_block_others() {
    let running = Running::start(true).await;
    let stalled = running.connect().await;
    let start = Instant::now();
    for _ in 0..3 {
        let stream = running.connect_tls(&[&TLS13]).await;
        assert!(ask(stream).await.starts_with("HTTP/1.1 200"));
    }
    assert!(start.elapsed() < Duration::from_secs(5));
    let after = closed_after(stalled).await.as_secs();
    assert!((5..=11).contains(&after), "{after}");
}

#[tokio::test]
async fn tls_1_2_and_1_3_are_served_as_http_1_1() {
    let running = Running::start(true).await;
    for version in [&TLS12, &TLS13] {
        let stream = running.connect_tls(&[version]).await;
        assert_eq!(stream.get_ref().1.alpn_protocol(), Some(&b"http/1.1"[..]));
        assert!(ask(stream).await.ends_with("\r\n\r\nok"));
    }
}

#[tokio::test]
async fn tls_1_1_is_refused() {
    let running = Running::start(true).await;
    // A ClientHello of TLS 1.1 for ECDHE-ECDSA-AES128-SHA with curve P-256 and ECDSA-SHA256.
    let extensions = b"\0\x0a\0\x04\0\x02\0\x17\0\x0b\0\x02\x01\0\0\x0d\0\x04\0\x02\x04\x03";
    let mut hello = vec![3, 2];
    hello.extend([7; 32]);
    hello.extend(b"\0\0\x02\xc0\x09\x01\0");
    hello.extend([0, u8::try_from(extensions.len()).unwrap()]);
    hello.extend(extensions);
    let length = u8::try_from(hello.len()).unwrap();
    let mut record = vec![0x16, 3, 1, 0, length + 4, 1, 0, 0, length];
    record.extend(hello);
    let mut stream = running.connect().await;
    stream.write_all(&record).await.unwrap();
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer).await;
    // A fatal alert `protocol_version`, and nothing else.
    assert_eq!((answer[0], &answer[3..]), (0x15, &[0, 2, 2, 70][..]));
}

#[tokio::test]
async fn a_client_that_never_finishes_its_headers_is_closed() {
    let running = Running::start(false).await;
    let mut stream = running.connect().await;
    stream.write_all(b"GET / HTTP/1.1\r\nHost:").await.unwrap();
    let after = closed_after(stream).await.as_secs();
    assert!((29..=31).contains(&after), "{after}");
}

#[tokio::test]
async fn a_client_that_never_finishes_its_body_is_closed() {
    let running = Running::start(false).await;
    let mut stream = running.connect().await;
    let head = "POST /api/login HTTP/1.1\r\nHost: gw.example\r\nOrigin: http://gw.example\r\n\
                Content-Type: application/json\r\nContent-Length: 9\r\n\r\n{";
    stream.write_all(head.as_bytes()).await.unwrap();
    let after = closed_after(stream).await.as_secs();
    assert!((29..=31).contains(&after), "{after}");
}

#[tokio::test]
async fn at_most_1024_connections_are_open() {
    let running = Running::start(false).await;
    // All from one loopback address, which may be a reverse proxy.
    let mut open = Vec::new();
    for _ in 0..1024 {
        open.push(running.connect().await);
    }
    let mut waiting = tokio::spawn(ask(running.connect().await));
    assert!(
        timeout(Duration::from_millis(300), &mut waiting)
            .await
            .is_err()
    );
    open.pop();
    let answer = timeout(Duration::from_secs(5), waiting).await.unwrap();
    assert!(answer.unwrap().starts_with("HTTP/1.1 200"));
}

/// The server closes this connection without waiting for anything.
async fn refused(mut stream: TcpStream) -> bool {
    let read = timeout(Duration::from_secs(5), stream.read(&mut [0])).await;
    matches!(read, Ok(Ok(0) | Err(_)))
}

#[tokio::test]
async fn an_address_has_at_most_64_connections() {
    let running = Running::start(false).await;
    let mut open = Vec::new();
    // An IPv4 address in both forms, and two addresses of one IPv6 network.
    for (a, b) in [(2, 3), (4, 5)] {
        for _ in 0..32 {
            open.push(running.connect_from(a).await);
            open.push(running.connect_from(b).await);
        }
        // More than the total limit: refused ones do not use it up.
        for _ in 0..600 {
            assert!(refused(running.connect_from(a).await).await);
            assert!(refused(running.connect_from(b).await).await);
        }
    }
    assert!(
        ask(running.connect().await)
            .await
            .starts_with("HTTP/1.1 200")
    );
    open.pop();
    // The server has to notice that first.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let answer = ask(running.connect_from(4).await).await;
    assert!(answer.starts_with("HTTP/1.1 200"));
}

#[tokio::test]
async fn an_address_that_stalls_does_not_stop_another() {
    let running = Running::start(true).await;
    let mut stalled = Vec::new();
    for _ in 0..300 {
        stalled.push(running.connect_from(2).await);
    }
    // The last ones were refused before the handshake.
    assert!(refused(stalled.pop().unwrap()).await);
    let other = async { ask(running.connect_tls(&[&TLS13]).await).await };
    let answer = timeout(Duration::from_secs(5), other).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"));
}

/// Sends requests without reading, and tells how long after the last progress the server closes.
async fn closed_without_reading(mut stream: impl AsyncWrite + Unpin) -> Duration {
    let requests = "GET /healthz HTTP/1.1\r\nHost: x\r\n\r\n".repeat(100);
    let mut write = async || stream.write_all(requests.as_bytes()).await;
    while let Ok(written) = timeout(Duration::from_millis(500), write()).await {
        written.unwrap();
    }
    let start = Instant::now();
    tokio::time::pause();
    let _ = timeout(4 * MINUTE, async { while write().await.is_ok() {} }).await;
    start.elapsed()
}

#[tokio::test]
async fn a_client_that_never_reads_is_closed() {
    let running = Running::start(false).await;
    let after = closed_without_reading(running.connect().await).await;
    assert!((28..=31).contains(&after.as_secs()), "{after:?}");
}

#[tokio::test]
async fn a_client_that_never_reads_over_tls_is_closed() {
    let running = Running::start(true).await;
    let after = closed_without_reading(running.connect_tls(&[&TLS13]).await).await;
    assert!((28..=31).contains(&after.as_secs()), "{after:?}");
}

#[tokio::test]
async fn the_client_address_reaches_the_limiter() {
    let running = Running::start(false).await;
    let body = json!({"user": "ana", "password": wrong()}).to_string();
    let mut last = String::new();
    for _ in 0..6 {
        let mut stream = running.connect().await;
        let request = format!(
            "POST /api/login HTTP/1.1\r\nHost: gw.example\r\nOrigin: http://gw.example\r\n\
             Content-Type: application/json\r\nX-Forwarded-For: 10.9.9.9\r\n\
             Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        last.clear();
        stream.read_to_string(&mut last).await.unwrap();
    }
    assert!(last.starts_with("HTTP/1.1 429"), "{last}");
    let other = running.ui.login_from(PEER, "ana", &wrong()).await;
    other.is(401, "bad_credentials");
}

#[tokio::test]
async fn open_requests_get_five_seconds_to_finish_at_the_end() {
    let running = Running::start(false).await;
    let head = "POST /api/login HTTP/1.1\r\nHost: gw.example\r\nOrigin: http://gw.example\r\n\
                Content-Type: application/json\r\nContent-Length: 2\r\n\r\n{";
    let mut busy = running.connect().await;
    busy.write_all(head.as_bytes()).await.unwrap();
    let mut stuck = running.connect().await;
    stuck.write_all(head.as_bytes()).await.unwrap();
    let mut idle = running.connect().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    running.stop.send(()).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(TcpStream::connect(running.address).await.is_err());
    assert_eq!(idle.read(&mut [0]).await.unwrap(), 0);
    busy.write_all(b"}").await.unwrap();
    let mut answer = String::new();
    busy.read_to_string(&mut answer).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
    let after = closed_after(stuck).await.as_secs();
    assert!((4..=5).contains(&after), "{after}");
    running.server.await.unwrap();
}

#[tokio::test]
async fn accounts_are_managed_by_an_engineer_over_tls() {
    let ui = Ui::new(true);
    ui.users.add("eve", Role::Engineer, PASSWORD).unwrap();
    let cookie_of = async |user: &str| ui.login_from(PEER, user, PASSWORD).await.cookie();
    let ask = async |method: &str, path: &str, cookie: &str, body: Value| {
        let request = post(path)
            .method(method.parse::<Method>().unwrap())
            .header("cookie", cookie)
            .header("x-heptgon-active", "1")
            .body(Body::from(body.to_string()))
            .unwrap();
        ui.send(PEER, request).await
    };
    let (viewer, engineer) = (cookie_of("ana").await, cookie_of("eve").await);
    let bo = json!({"user": "bo", "role": "viewer", "password": PASSWORD});

    ask("POST", "/api/users", &viewer, bo.clone())
        .await
        .is(403, "forbidden");
    assert_eq!(
        ask("POST", "/api/users", &engineer, bo.clone())
            .await
            .status,
        201
    );
    ask("POST", "/api/users", &engineer, bo)
        .await
        .is(409, "user_exists");
    let short = json!({"user": "cy", "role": "viewer", "password": "short"});
    ask("POST", "/api/users", &engineer, short)
        .await
        .is(400, "password_length");
    let listed = ask("GET", "/api/users", &engineer, json!({})).await;
    assert!(!listed.text.contains("argon2"), "{}", listed.text);
    assert!(listed.text.contains("\"bo\""), "{}", listed.text);

    ask("DELETE", "/api/users/eve", &engineer, json!({}))
        .await
        .is(409, "own_account");
    let answer = ask(
        "PUT",
        "/api/users/bo",
        &engineer,
        json!({"role": "engineer"}),
    )
    .await;
    assert_eq!(answer.status, 204, "{}", answer.text);
    assert_eq!(
        ask("DELETE", "/api/users/bo", &engineer, json!({}))
            .await
            .status,
        204
    );

    // The own password needs the current one; this session goes on, another one ends.
    let other = cookie_of("ana").await;
    let new = "another long password";
    let wrong = json!({"current": "wrong horse battery", "new": new});
    ask("POST", "/api/password", &viewer, wrong)
        .await
        .is(401, "bad_credentials");
    // A wrong one is not written down as a change.
    let trail = ask("GET", "/api/audit", &engineer, json!({})).await.text;
    let trail: serde_json::Value = serde_json::from_str(&trail).unwrap();
    let entries = trail
        .as_array()
        .or_else(|| trail.as_object()?.values().find_map(|v| v.as_array()))
        .unwrap_or_else(|| panic!("{trail}"));
    let results: Vec<_> = entries
        .iter()
        .filter(|e| e["kind"] == "password-change")
        .map(|e| e["state"].as_str().unwrap())
        .collect();
    assert_eq!(results, ["failed"], "{trail}");
    let right = json!({"current": PASSWORD, "new": new});
    assert_eq!(
        ask("POST", "/api/password", &viewer, right).await.status,
        204
    );
    assert_eq!(ui.session(&viewer, false).await.status, 200);
    ui.session(&other, false).await.is(401, "signed_out");
    assert!(ui.users.verify("ana", new).unwrap().is_some());
}

#[tokio::test]
async fn a_directory_that_cannot_be_asked_leaves_local_accounts_working() {
    let ui = Ui::with(true, |settings| {
        settings.ldap = Some(heptgon_ui::sso::LdapSettings {
            url: "ldap://127.0.0.1:1".into(),
            starttls: false,
            ca_file: None,
            user_dn: "uid={user},dc=x".into(),
            search_base: "dc=x".into(),
            user_filter: "(uid={user})".into(),
            group_attribute: "memberOf".into(),
            engineers: vec!["cn=e,dc=x".into()],
            viewers: Vec::new(),
        });
    });
    ui.sign_in().await;
    // Not the password's fault, so never counted as a failed attempt.
    for _ in 0..20 {
        let answer = ui.login_from(PEER, "jane", PASSWORD).await;
        answer.is(503, "directory_unavailable");
    }
    // A local account is never asked of the directory.
    let answer = ui.login_from(PEER, "ana", &wrong()).await;
    answer.is(401, "bad_credentials");
    let answer = ui.login_from(PEER, "a*)(uid=*", PASSWORD).await;
    answer.is(401, "bad_credentials");
}
