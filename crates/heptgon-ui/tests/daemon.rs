//! Reading from the daemon through the web server (FR-U01, FR-U03).

#![allow(clippy::unwrap_used, clippy::panic)]

use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request};
use heptgon_config::api_proof;
use heptgon_ui::daemon::{Answer, DaemonClient, DaemonError};
use heptgon_ui::server::{AppState, app};
use heptgon_ui::settings::Settings;
use heptgon_ui::users::{Role, UserStore};
use hyper::service::Service as _;
use hyper_util::service::TowerToHyperService;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tokio::time::{Instant, advance, pause, resume, sleep};

const PASSWORD: &str = "correct horse battery";
const TOKEN: &str = "0123token4567";
const MIB: usize = 1 << 20;

/// What the fake daemon sends for one request.
enum Reply {
    /// These bytes, then the end of the connection.
    Bytes(Vec<u8>),
    /// These bytes, then nothing more.
    Stall(Vec<u8>),
}

/// An HTTP answer with a length and some headers that are nobody else's business.
fn http(status: u16, body: &str) -> Reply {
    let length = body.len();
    Reply::Bytes(
        format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {length}\r\nSet-Cookie: a=b\r\nX-Daemon: 1\r\n\
             WWW-Authenticate: Bearer\r\nContent-Type: text/html\r\n\r\n{body}"
        )
        .into_bytes(),
    )
}

/// The head of the next request, or `None` at the end of the connection.
async fn head_of(stream: &mut tokio::net::TcpStream) -> Option<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.ok()?);
    }
    String::from_utf8(head).ok()
}

/// A daemon on a free port, and the file that holds its token.
struct Fake {
    dir: TempDir,
    address: SocketAddr,
    /// The head of every request.
    seen: Arc<Mutex<Vec<String>>>,
    /// Most requests that were open at the same time.
    most: Arc<AtomicUsize>,
    /// The token that it proves to hold. `None`: the one in the file.
    holds: Arc<Mutex<Option<Arc<Mutex<&'static str>>>>>,
}

impl Fake {
    /// `answer` gets the head of the request.
    async fn start(answer: impl Fn(&str) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fake = Self {
            dir: tempfile::tempdir().unwrap(),
            address: listener.local_addr().unwrap(),
            seen: Arc::default(),
            most: Arc::default(),
            holds: Arc::default(),
        };
        fake.write_token(TOKEN);
        let (seen, most) = (Arc::clone(&fake.seen), Arc::clone(&fake.most));
        let answer = Arc::new(answer);
        let token_file = fake.token_file();
        let holds = Arc::clone(&fake.holds);
        let open = Arc::new(AtomicUsize::new(0));
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let (seen, answer) = (Arc::clone(&seen), Arc::clone(&answer));
                let (most, open) = (Arc::clone(&most), Arc::clone(&open));
                let token_file = token_file.clone();
                let holds = Arc::clone(&holds);
                tokio::spawn(async move {
                    most.fetch_max(open.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    let Some(mut head) = head_of(&mut stream).await else {
                        return;
                    };
                    // As the daemon: it shows that it holds the token, on the same connection.
                    if let Some(rest) = head.strip_prefix("GET /v1/proof?nonce=") {
                        let held = holds.lock().unwrap().clone();
                        let token = held.map_or_else(
                            || std::fs::read_to_string(&token_file).unwrap_or_default(),
                            |held| (*held.lock().unwrap()).to_owned(),
                        );
                        let proof = api_proof::proof(token.trim(), &rest[..32]).unwrap();
                        let Reply::Bytes(bytes) = http(200, &format!("{{\"proof\":\"{proof}\"}}"))
                        else {
                            return;
                        };
                        let _ = stream.write_all(&bytes).await;
                        let Some(next) = head_of(&mut stream).await else {
                            return;
                        };
                        head = next;
                    }
                    let reply = answer(&head);
                    seen.lock().unwrap().push(head);
                    // Long enough for parallel requests to overlap.
                    sleep(Duration::from_millis(30)).await;
                    match reply {
                        Reply::Bytes(bytes) => {
                            open.fetch_sub(1, Ordering::SeqCst);
                            let _ = stream.write_all(&bytes).await;
                        }
                        Reply::Stall(bytes) => {
                            let _ = stream.write_all(&bytes).await;
                            let _ = stream.read_u8().await;
                            open.fetch_sub(1, Ordering::SeqCst);
                        }
                    }
                });
            }
        });
        fake
    }

    fn token_file(&self) -> PathBuf {
        self.dir.path().join("token")
    }

    fn write_token(&self, token: &str) {
        std::fs::write(self.token_file(), format!("{token}\n")).unwrap();
    }

    fn client(&self) -> DaemonClient {
        DaemonClient::new(self.address, self.token_file())
    }

    fn requests(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    /// The first lines of all requests, without the version.
    fn lines(&self) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        let line = |head: &String| head.lines().next().unwrap().replace(" HTTP/1.1", "");
        seen.iter().map(line).collect()
    }
}

/// The web server in front of a daemon, with a cookie for each role.
struct Ui {
    _dir: TempDir,
    app: Router,
    viewer: String,
    engineer: String,
}

struct Page {
    status: u16,
    headers: HeaderMap,
    text: String,
}

impl Page {
    #[track_caller]
    fn is(&self, status: u16, code: &str) {
        let body = json!({ "code": code }).to_string();
        assert_eq!((self.status, &self.text), (status, &body));
    }
}

impl Ui {
    async fn new(api: SocketAddr, token_file: PathBuf) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let users = UserStore::open(dir.path()).unwrap();
        users.add("vic", Role::Viewer, PASSWORD).unwrap();
        users.add("eng", Role::Engineer, PASSWORD).unwrap();
        let settings = Settings {
            listen: "127.0.0.1:0".parse().unwrap(),
            hosts: vec!["gw".into()],
            tls: None,
            api,
            token_file,
            state_dir: dir.path().to_owned(),
            state_dir_from_env: false,
            config_file: "/etc/heptgon/heptgon.yaml".into(),
            mcp_enabled: false,
            update_url: None,
            fleet: None,
            ldap: None,
            oidc: None,
        };
        let mut ui = Self {
            app: app(AppState::new(&settings, users).unwrap()),
            _dir: dir,
            viewer: String::new(),
            engineer: String::new(),
        };
        ui.viewer = ui.sign_in("vic").await;
        ui.engineer = ui.sign_in("eng").await;
        ui
    }

    async fn before(fake: &Fake) -> Self {
        Self::new(fake.address, fake.token_file()).await
    }

    async fn sign_in(&self, user: &str) -> String {
        let body = json!({"user": user, "password": PASSWORD}).to_string();
        let page = self.send(Method::POST, "/api/login", "", body).await;
        let cookie = page.headers["set-cookie"].to_str().unwrap();
        cookie.split(';').next().unwrap().to_owned()
    }

    async fn send(&self, method: Method, path: &str, cookie: &str, body: String) -> Page {
        let peer: SocketAddr = "10.0.0.7:5000".parse().unwrap();
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "gw")
            .header("origin", "http://gw")
            .header("content-type", "application/json")
            .header("cookie", cookie)
            .extension(ConnectInfo(peer))
            .body(Body::from(body))
            .unwrap();
        let app = TowerToHyperService::new(self.app.clone());
        let (parts, body) = app.call(request).await.unwrap().into_parts();
        let bytes = axum::body::to_bytes(body, 32 * MIB).await.unwrap();
        Page {
            status: parts.status.as_u16(),
            headers: parts.headers,
            text: String::from_utf8(bytes.to_vec()).unwrap(),
        }
    }

    async fn get(&self, path: &str) -> Page {
        let cookie = self.viewer.clone();
        self.send(Method::GET, path, &cookie, String::new()).await
    }
}

/// Lets time pass without waiting for it.
async fn later(time: Duration) {
    pause();
    advance(time).await;
    resume();
    // For the tasks that wait for that moment.
    sleep(Duration::from_millis(10)).await;
}

fn status(result: Result<Answer, DaemonError>) -> Result<u16, DaemonError> {
    result.map(|answer| answer.status.as_u16())
}

#[tokio::test]
async fn after_a_401_the_token_is_read_again_once() {
    let accepted = Arc::new(Mutex::new("one"));
    let expected = Arc::clone(&accepted);
    let fake = Fake::start(move |head| {
        let line = format!("authorization: Bearer {}\r\n", expected.lock().unwrap());
        http(if head.contains(&line) { 200 } else { 401 }, "{}")
    })
    .await;
    *fake.holds.lock().unwrap() = Some(Arc::clone(&accepted));
    fake.write_token("one");
    let client = fake.client();
    assert_eq!(status(client.get("/v1/a").await), Ok(200));
    // The file is read only when it has to be.
    fake.write_token("two");
    assert_eq!(status(client.get("/v1/b").await), Ok(200));
    assert_eq!(fake.requests(), 2);

    // The daemon has another token now: it cannot prove the old one, which is not sent to it.
    *accepted.lock().unwrap() = "two";
    assert_eq!(status(client.get("/v1/c").await), Ok(200));
    assert_eq!(fake.requests(), 3);
    assert_eq!(status(client.get("/v1/d").await), Ok(200));
    assert_eq!(fake.requests(), 4);

    // A file that is still old, or wrong, is tried once more and not again.
    *accepted.lock().unwrap() = "three";
    let result = client.get("/v1/e").await;
    assert_eq!(status(result), Err(DaemonError::Refused));
    assert_eq!(fake.requests(), 4);
    fake.write_token("three");
    assert_eq!(status(client.get("/v1/e").await), Ok(200));
}

#[tokio::test]
async fn a_restart_of_the_daemon_that_was_noticed_costs_no_refused_request() {
    let running = Arc::new(Mutex::new(Some("one")));
    let now = Arc::clone(&running);
    let fake = Fake::start(move |head| match *now.lock().unwrap() {
        Some(token) if head.contains(&format!("Bearer {token}\r\n")) => http(200, "{}"),
        Some(_) => http(401, "{}"),
        None => Reply::Bytes(Vec::new()),
    })
    .await;
    fake.write_token("one");
    let client = fake.client();
    assert_eq!(status(client.get("/v1/a").await), Ok(200));
    *running.lock().unwrap() = None;
    let stopped = client.get("/v1/b").await;
    assert_eq!(status(stopped), Err(DaemonError::Unreachable));
    fake.write_token("two");
    *running.lock().unwrap() = Some("two");
    assert_eq!(status(client.get("/v1/c").await), Ok(200));
    // The daemon writes an audit line for each request with a wrong token.
    assert_eq!(fake.requests(), 3);
}

/// Whatever took the port while the daemon was down gets neither the token nor a password.
#[tokio::test]
async fn a_port_holder_that_cannot_prove_the_token_is_sent_nothing() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(String::new()));
    let taken = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            while let Some(head) = head_of(&mut stream).await {
                taken.lock().unwrap().push_str(&head);
                let body = format!("{{\"proof\":\"{}\"}}", "0".repeat(64));
                let Reply::Bytes(bytes) = http(200, &body) else {
                    return;
                };
                let _ = stream.write_all(&bytes).await;
            }
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let token_file = dir.path().join("token");
    std::fs::write(&token_file, TOKEN).unwrap();
    let client = DaemonClient::new(address, token_file);
    assert_eq!(
        client.get("/v1/status").await.unwrap_err(),
        DaemonError::Refused
    );
    let seen = seen.lock().unwrap().to_ascii_lowercase();
    assert!(seen.starts_with("get /v1/proof?nonce="), "{seen}");
    assert!(
        !seen.contains("authorization") && !seen.contains(TOKEN),
        "{seen}"
    );
}

#[tokio::test]
async fn a_missing_or_empty_token_file_is_tried_again_at_the_next_request() {
    let fake = Fake::start(|_| http(200, "{}")).await;
    let client = fake.client();
    std::fs::remove_file(fake.token_file()).unwrap();
    let missing = client.get("/v1/a").await;
    assert_eq!(status(missing), Err(DaemonError::Unreachable));
    for empty in ["", " \n"] {
        std::fs::write(fake.token_file(), empty).unwrap();
        let result = client.get("/v1/a").await;
        assert_eq!(status(result), Err(DaemonError::Unreachable));
    }
    assert_eq!(fake.requests(), 0);
    fake.write_token(TOKEN);
    assert_eq!(status(client.get("/v1/a").await), Ok(200));
}

#[tokio::test]
async fn an_unusable_token_file_is_refused() {
    let fake = Fake::start(|_| http(200, "{}")).await;
    let client = fake.client();
    for bad in ["one\ntwo", "one\0", &"x".repeat(4096)] {
        fake.write_token(bad);
        let result = client.get("/v1/a").await;
        assert_eq!(status(result), Err(DaemonError::Refused));
    }
    fake.write_token(&"x".repeat(4095));
    assert_eq!(status(client.get("/v1/a").await), Ok(200));
    // Reading a pipe would wait for somebody who writes.
    let pipe = fake.dir.path().join("pipe");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    for other in [fake.dir.path().to_owned(), pipe] {
        let client = DaemonClient::new(fake.address, other);
        let result = client.get("/v1/a").await;
        assert_eq!(status(result), Err(DaemonError::Refused));
    }
    assert_eq!(fake.requests(), 1);
}

#[tokio::test]
async fn equal_requests_within_one_second_reach_the_daemon_once() {
    let fail = Arc::new(Mutex::new(false));
    let failing = Arc::clone(&fail);
    let fake = Fake::start(move |_| {
        if *failing.lock().unwrap() {
            http(500, "{}")
        } else {
            http(200, r#"{"n":1}"#)
        }
    })
    .await;
    let client = Arc::new(fake.client());
    let parallel = async |path: &'static str| {
        let mut clients = JoinSet::new();
        for _ in 0..20 {
            let client = Arc::clone(&client);
            clients.spawn(async move { client.get(path).await.map(|a| a.body) });
        }
        clients.join_all().await
    };
    for body in parallel("/v1/status").await {
        assert_eq!(body.unwrap(), r#"{"n":1}"#);
    }
    client.get("/v1/status").await.unwrap();
    assert_eq!(fake.requests(), 1);
    client.get("/v1/events?after=1").await.unwrap();
    client.get("/v1/events?after=2").await.unwrap();
    assert_eq!(fake.requests(), 3);
    later(Duration::from_secs(1)).await;
    client.get("/v1/status").await.unwrap();
    assert_eq!(fake.requests(), 4);

    // An error is only for those who were waiting for it.
    *fail.lock().unwrap() = true;
    for result in parallel("/v1/config").await {
        assert_eq!(result, Err(DaemonError::Refused));
    }
    assert_eq!(fake.requests(), 5);
    *fail.lock().unwrap() = false;
    assert_eq!(status(client.get("/v1/config").await), Ok(200));
    assert_eq!(fake.requests(), 6);
}

#[tokio::test]
async fn a_4xx_of_the_daemon_is_not_kept() {
    let fake = Fake::start(|_| http(404, r#"{"code":"not_found"}"#)).await;
    let client = fake.client();
    for requests in 1..3 {
        assert_eq!(status(client.get("/v1/a").await), Ok(404));
        assert_eq!(fake.requests(), requests);
    }
}

#[tokio::test]
async fn the_others_get_the_answer_when_the_first_one_leaves() {
    let fake = Fake::start(|_| http(200, "{}")).await;
    let client = Arc::new(fake.client());
    let mut first = Box::pin(client.get("/v1/status"));
    tokio::select! {
        biased;
        _ = &mut first => panic!("it has to wait"),
        () = std::future::ready(()) => {}
    }
    let other = Arc::clone(&client);
    let other = tokio::spawn(async move { other.get("/v1/status").await });
    tokio::task::yield_now().await;
    drop(first);
    assert_eq!(status(other.await.unwrap()), Ok(200));
    assert_eq!(fake.requests(), 1);
}

#[tokio::test]
async fn at_most_8_requests_are_open_at_a_time() {
    let fake = Fake::start(|_| http(200, "{}")).await;
    let client = Arc::new(fake.client());
    let mut all = JoinSet::new();
    // More than are shared, too.
    for n in 0..100 {
        let client = Arc::clone(&client);
        all.spawn(async move { status(client.get(&format!("/v1/{n}")).await) });
    }
    assert_eq!(all.join_all().await, [Ok(200); 100]);
    assert_eq!(fake.requests(), 100);
    assert_eq!(fake.most.load(Ordering::SeqCst), 8);
}

#[tokio::test]
async fn a_daemon_that_accepts_and_never_answers_gives_502_within_5_seconds() {
    let head = b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{";
    let again = AtomicUsize::new(0);
    let fake = Fake::start(move |request| {
        if request.contains("/v1/status") {
            return Reply::Stall(Vec::new());
        }
        if request.contains("/v1/config") {
            return Reply::Stall(head.to_vec());
        }
        match again.fetch_add(1, Ordering::SeqCst) {
            0 => http(401, "{}"),
            _ => Reply::Stall(Vec::new()),
        }
    })
    .await;
    let ui = Ui::before(&fake).await;
    let start = Instant::now();
    let answers = tokio::join!(
        ui.get("/api/status"),
        ui.get("/api/config"),
        ui.get("/api/events")
    );
    let after = start.elapsed();
    for page in [answers.0, answers.1, answers.2] {
        page.is(502, "daemon_unreachable");
    }
    assert!((4900..5500).contains(&after.as_millis()), "{after:?}");

    // The time spent waiting for a turn counts.
    let client = Arc::new(fake.client());
    let start = Instant::now();
    let mut all = JoinSet::new();
    for n in 0..70 {
        let client = Arc::clone(&client);
        all.spawn(async move { status(client.get(&format!("/v1/status?{n}")).await) });
    }
    let results = all.join_all().await;
    assert_eq!(results, [Err(DaemonError::Unreachable); 70]);
    let after = start.elapsed();
    assert!((4900..5500).contains(&after.as_millis()), "{after:?}");
}

#[tokio::test]
async fn an_invalid_answer_is_told_apart() {
    let replies: Vec<(Reply, Result<u16, DaemonError>)> = vec![
        (http(200, "{}"), Ok(200)),
        (http(200, ""), Err(DaemonError::Invalid)),
        (http(200, "<html>"), Err(DaemonError::Invalid)),
        (http(200, "{} {}"), Err(DaemonError::Invalid)),
        (http(404, "<html>"), Err(DaemonError::Invalid)),
        (http(204, ""), Err(DaemonError::Invalid)),
        (http(302, "{}"), Err(DaemonError::Invalid)),
        // Whatever it says.
        (http(503, "<html>"), Err(DaemonError::Refused)),
        (http(403, "{}"), Err(DaemonError::Refused)),
        (
            Reply::Bytes(b"SSH-2.0-x\r\n\r\n".to_vec()),
            Err(DaemonError::Invalid),
        ),
        (
            Reply::Bytes(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{}".to_vec()),
            Err(DaemonError::Invalid),
        ),
        (
            Reply::Bytes(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n\"\xff\"".to_vec()),
            Err(DaemonError::Invalid),
        ),
        // As when it is stopped.
        (Reply::Bytes(Vec::new()), Err(DaemonError::Unreachable)),
    ];
    for (n, (reply, expected)) in replies.into_iter().enumerate() {
        let reply = Mutex::new(Some(reply));
        let fake = Fake::start(move |_| reply.lock().unwrap().take().unwrap()).await;
        assert_eq!(status(fake.client().get("/v1/a").await), expected, "{n}");
    }
    // The fake first, so that it cannot get the port that is freed.
    let fake = Fake::start(|_| http(200, "{}")).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed = listener.local_addr().unwrap();
    drop(listener);
    let client = DaemonClient::new(closed, fake.token_file());
    let result = client.get("/v1/a").await;
    assert_eq!(status(result), Err(DaemonError::Unreachable));
}

#[tokio::test]
async fn an_answer_above_16_mib_is_refused() {
    let fake = Fake::start(|head| {
        let size = 16 * MIB + usize::from(head.contains("/v1/config"));
        let text = format!("\"{}\"", "x".repeat(size - 2));
        if head.contains("/v1/events") {
            // Without a length, and endless.
            let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
            return Reply::Stall(format!("{head}1000001\r\n{text}x\r\n").into_bytes());
        }
        http(200, &text)
    })
    .await;
    let ui = Ui::before(&fake).await;
    let largest = ui.get("/api/status").await;
    assert_eq!((largest.status, largest.text.len()), (200, 16 * MIB));
    ui.get("/api/config").await.is(502, "daemon_invalid");
    ui.get("/api/events").await.is(502, "daemon_invalid");
}

#[tokio::test]
async fn only_the_four_paths_are_forwarded() {
    let fake = Fake::start(|_| http(200, "{}")).await;
    let ui = Ui::before(&fake).await;
    let long = "a".repeat(65);
    for id in [
        "",
        "a/b",
        "..",
        ".",
        "%2e%2e",
        "a%2fb",
        "a%2Fb",
        "..%2f..%2freload%3f",
        "a%0a",
        "a%0d%0aHost:x",
        "a%00",
        "a%20b",
        "a%3fb",
        "a%23b",
        "a%25",
        "%ff",
        "%c3%a9",
        "a%",
        "-a",
        &long,
    ] {
        let page = ui.get(&format!("/api/connections/{id}/values")).await;
        page.is(404, "not_found");
    }
    for path in [
        "/api/v1/status",
        "/api/connections",
        "/api/connections/a",
        "/api/connections/a/browse",
        "/api/connections/a/values/",
        "/api/status/",
        "/api//status",
        "/api/metrics",
        "/api/reload",
        "/v1/status",
    ] {
        ui.get(path).await.is(404, "not_found");
    }
    for method in [Method::POST, Method::PUT, Method::DELETE, Method::OPTIONS] {
        let page = ui.send(method, "/api/status", &ui.viewer, String::new());
        page.await.is(404, "not_found");
    }
    let long = format!("/api/connections/a/values?q={}", "x".repeat(1025));
    for path in [
        "/api/events?after=x",
        "/api/events?after=-1",
        "/api/events?after=1&after=2",
        "/api/connections/a/values?limit=",
        "/api/connections/a/values?offset=1.5",
        &long,
    ] {
        ui.get(path).await.is(400, "bad_request");
    }
    // Without a session nothing at all.
    let page = ui.send(Method::GET, "/api/status", "", String::new());
    page.await.is(401, "signed_out");
    assert_eq!(fake.lines(), [""; 0]);

    for (asked, sent) in [
        ("/api/status?x=1", "/v1/status"),
        ("/api/config?reveal=1", "/v1/config"),
        ("/api/events", "/v1/events?after=0"),
        ("/api/events?after=7&x=%0a", "/v1/events?after=7"),
        (
            "/api/connections/sim-0.1_A/values",
            "/v1/connections/sim-0.1_A/values?offset=0&limit=200&q=",
        ),
        // `%61` is an encoded `a`.
        (
            "/api/connections/%61/values?x=1&q=%26x%0a+%C3%A9%23&limit=5&offset=10",
            "/v1/connections/a/values?offset=10&limit=5&q=%26%78%0A%20%C3%A9%23",
        ),
    ] {
        let page = ui.get(asked).await;
        assert_eq!((page.status, page.text.as_str()), (200, "{}"), "{asked}");
        assert_eq!(fake.lines().pop().unwrap(), format!("GET {sent}"));
    }
}

#[tokio::test]
async fn a_status_of_the_daemon_reaches_the_browser_only_if_it_is_about_the_request() {
    let code = Arc::new(Mutex::new(200));
    let next = Arc::clone(&code);
    let fake =
        Fake::start(move |_| http(*next.lock().unwrap(), r#"{"error":"e","code":"c"}"#)).await;
    let ui = Ui::before(&fake).await;
    for (status, shown) in [
        (400, None),
        (404, None),
        (422, None),
        (401, Some("daemon_refused")),
        (403, Some("daemon_refused")),
        (500, Some("daemon_refused")),
        (503, Some("daemon_refused")),
        (200, None),
    ] {
        *code.lock().unwrap() = status;
        let page = ui.get("/api/status").await;
        match shown {
            Some(code) => page.is(502, code),
            None => assert_eq!(
                (page.status, page.text.as_str()),
                (status, r#"{"error":"e","code":"c"}"#)
            ),
        }
        let mut names: Vec<_> = page.headers.keys().map(|n| n.as_str()).collect();
        names.sort_unstable();
        let expected = [
            "cache-control",
            "content-length",
            "content-security-policy",
            "content-type",
            "referrer-policy",
            "x-content-type-options",
        ];
        assert_eq!(names, expected);
        assert_eq!(page.headers["content-type"], "application/json");
    }
}

/// What was logged.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    /// The lines since the last call.
    fn lines(&self) -> Vec<String> {
        let bytes = std::mem::take(&mut *self.0.lock().unwrap());
        let text = String::from_utf8(bytes).unwrap();
        text.lines().map(str::to_owned).collect()
    }
}

#[tokio::test]
async fn trouble_is_logged_once_and_the_token_never() {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    // With only one dispatcher registered, tracing caches a callsite's
    // interest from whichever thread reaches it first; a parallel test
    // without a subscriber would switch these lines off. A second one
    // makes tracing ask every registered dispatcher instead.
    let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let code = Arc::new(Mutex::new(200));
    let next = Arc::clone(&code);
    let fake = Fake::start(move |head| {
        let status = if head.contains("/v1/config") {
            500
        } else {
            *next.lock().unwrap()
        };
        // The worst daemon repeats what it was sent.
        http(status, &json!(status).to_string())
    })
    .await;
    let ui = Ui::before(&fake).await;
    log.lines();
    let mut pages = vec![ui.get("/api/status").await];
    assert_eq!(log.lines(), [""; 0]);

    later(Duration::from_secs(1)).await;
    std::fs::remove_file(fake.token_file()).unwrap();
    *code.lock().unwrap() = 401;
    for _ in 0..3 {
        pages.push(ui.get("/api/status").await);
        pages.push(ui.get("/api/events").await);
    }
    // First 401, then no file to read again.
    let lines = log.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let path = fake.token_file().display().to_string();
    assert!(lines[0].contains("WARN") && lines[0].contains(&path));

    // Another reason is news.
    fake.write_token(TOKEN);
    for _ in 0..3 {
        pages.push(ui.get("/api/status").await);
    }
    let lines = log.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("WARN") && lines[0].contains(&path));

    *code.lock().unwrap() = 200;
    later(Duration::from_secs(10)).await;
    for _ in 0..3 {
        pages.push(ui.get("/api/status").await);
    }
    let lines = log.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("INFO"), "{lines:?}");

    // Which request it was, without the search text.
    *code.lock().unwrap() = 503;
    pages.push(ui.get("/api/connections/c1/values?q=secret").await);
    let lines = log.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("/v1/connections/c1/values"), "{lines:?}");
    assert!(!lines[0].contains("secret"), "{lines:?}");
    *code.lock().unwrap() = 200;
    later(Duration::from_secs(10)).await;
    pages.push(ui.get("/api/status").await);
    assert_eq!(log.lines().len(), 1);

    // One route that always fails between others that work.
    for _ in 0..5 {
        pages.push(ui.get("/api/config").await);
        later(Duration::from_secs(2)).await;
        pages.push(ui.get("/api/status").await);
    }
    let lines = log.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("500"), "{lines:?}");

    // It does not hide an outage, nor the end of one.
    later(Duration::from_secs(1)).await;
    let token = std::fs::read(fake.token_file()).unwrap();
    std::fs::remove_file(fake.token_file()).unwrap();
    *code.lock().unwrap() = 401;
    pages.push(ui.get("/api/status").await);
    assert_eq!(log.lines().len(), 1);
    std::fs::write(fake.token_file(), token).unwrap();
    *code.lock().unwrap() = 200;
    for _ in 0..6 {
        later(Duration::from_secs(2)).await;
        pages.push(ui.get("/api/config").await);
        pages.push(ui.get("/api/status").await);
    }
    let lines = log.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("INFO"), "{lines:?}");

    for page in pages {
        assert!(!page.text.contains(TOKEN));
        assert!(!format!("{:?}", page.headers).contains(TOKEN));
    }
}

#[tokio::test]
async fn the_audit_trail_is_for_engineers() {
    let fake = Fake::start(|_| http(200, "{}")).await;
    let ui = Ui::before(&fake).await;
    ui.get("/api/audit").await.is(403, "forbidden");
    ui.get("/api/audit?after=x").await.is(403, "forbidden");
    let audit = async |query: &str| {
        let path = format!("/api/audit{query}");
        let page = ui.send(Method::GET, &path, &ui.engineer, String::new());
        let page = page.await;
        assert_eq!(page.status, 200, "{}", page.text);
        serde_json::from_str::<Value>(&page.text).unwrap()
    };
    let page = audit("").await;
    assert_eq!(page["oldest"], 1);
    let events = page["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["target"], "vic");
    assert!(events[1]["ts"].as_str().unwrap() <= page["now"].as_str().unwrap());
    let mut second = events[1].clone();
    second.as_object_mut().unwrap().remove("ts");
    let expected = json!({
        "id": 2, "kind": "login", "target": "eng", "state": "ok", "code": "10.0.0.7"
    });
    assert_eq!(second, expected);
    assert_eq!(audit("?after=1").await["events"], json!([events[1]]));
    assert_eq!(audit("?after=2&x=1").await["events"], json!([]));
    let bad = ui.send(
        Method::GET,
        "/api/audit?after=x",
        &ui.engineer,
        String::new(),
    );
    bad.await.is(400, "bad_request");

    // Another start, another epoch.
    let again = Ui::before(&fake).await;
    let other = again.send(Method::GET, "/api/audit", &again.engineer, String::new());
    let other: Value = serde_json::from_str(&other.await.text).unwrap();
    assert_ne!(other["epoch"], page["epoch"]);
    assert_eq!(fake.requests(), 0);
}
