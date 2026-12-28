//! Agent tokens: one per agent, shown once, revocable and expiring (FR-A04).

#![allow(clippy::unwrap_used, clippy::panic)]

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request};
use heptgon_ui::agents::{AgentError, AgentStore, Scope};
use heptgon_ui::server::{AppState, app};
use heptgon_ui::settings::{Settings, TlsFiles};
use heptgon_ui::users::{Role, UserStore};
use hyper::service::Service as _;
use hyper_util::service::TowerToHyperService;
use serde_json::{Value, json};
use tempfile::TempDir;

const PASSWORD: &str = "correct horse battery";

/// Changes a field of one stored agent, as time passing would.
fn set_expiry(dir: &Path, name: &str, unix_seconds: i64) {
    let path = dir.join("agents.json");
    let mut file: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    file["agents"][name]["expires"] = json!(unix_seconds);
    std::fs::write(path, file.to_string()).unwrap();
}

#[test]
fn a_token_finds_its_agent_and_is_stored_only_as_a_hash() {
    let dir = tempfile::tempdir().unwrap();
    let store = AgentStore::new(dir.path());
    assert!(store.list().unwrap().is_empty());
    assert!(store.find(&"0".repeat(64)).is_none());
    let (agent, token) = store
        .create("line-1_bot", Scope::Propose, 90, "eng", "i")
        .unwrap();
    let (other, second) = store.create("reader", Scope::Read, 1, "eng", "i").unwrap();
    assert_eq!((token.len(), second.len()), (64, 64));
    assert_ne!(token, second);
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(
        (agent.name.as_str(), agent.scope),
        ("line-1_bot", Scope::Propose)
    );
    assert!(!agent.expired);
    assert!(agent.created < agent.expires);

    assert_eq!(store.find(&token).unwrap(), agent);
    assert_eq!(store.find(&second).unwrap(), other);
    for wrong in ["", "0", &"0".repeat(64), &token[1..], &format!("{token}0")] {
        assert!(store.find(wrong).is_none(), "{wrong}");
    }
    assert_eq!(store.list().unwrap(), [agent, other]);

    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let path = entry.unwrap().path();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{}", path.display());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&token) && !text.contains(&second));
    }
}

#[test]
fn a_revoked_or_expired_token_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    // Another store, as the service holds one and every call reads the file again.
    let (service, admin) = (AgentStore::new(dir.path()), AgentStore::new(dir.path()));
    let (_, token) = admin.create("a", Scope::Read, 365, "eng", "i").unwrap();
    assert!(service.find(&token).is_some());
    admin.revoke("a").unwrap();
    assert!(service.find(&token).is_none());
    assert!(matches!(admin.revoke("a"), Err(AgentError::Unknown)));

    let (_, token) = admin.create("a", Scope::Read, 1, "eng", "i").unwrap();
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    set_expiry(dir.path(), "a", now + 60);
    assert!(service.find(&token).is_some());
    set_expiry(dir.path(), "a", now);
    assert!(service.find(&token).is_none());
    assert!(service.list().unwrap()[0].expired);
}

#[test]
fn names_lifetimes_and_their_number_are_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let store = AgentStore::new(dir.path());
    let long = "a".repeat(65);
    for name in ["", "A", "a b", "a.b", "a/b", "é", long.as_str()] {
        let refused = store.create(name, Scope::Read, 90, "eng", "i");
        assert!(matches!(refused, Err(AgentError::Name)), "{name}");
    }
    for days in [0, 366, u32::MAX] {
        let refused = store.create("a", Scope::Read, days, "eng", "i");
        assert!(matches!(refused, Err(AgentError::Days)), "{days}");
    }
    store
        .create(&"a".repeat(64), Scope::Read, 90, "eng", "i")
        .unwrap();
    store.create("a", Scope::Read, 90, "eng", "i").unwrap();
    let twice = store.create("a", Scope::Propose, 90, "eng", "i");
    assert!(matches!(twice, Err(AgentError::Exists)));
    for n in 2..50 {
        store
            .create(&format!("n{n}"), Scope::Read, 90, "eng", "i")
            .unwrap();
    }
    let full = store.create("one-more", Scope::Read, 90, "eng", "i");
    assert!(matches!(full, Err(AgentError::Full)));
    assert_eq!(store.list().unwrap().len(), 50);
    store.revoke("a").unwrap();
    store
        .create("one-more", Scope::Read, 90, "eng", "i")
        .unwrap();
}

#[test]
fn a_damaged_file_lets_nobody_in_and_is_left_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let store = AgentStore::new(dir.path());
    let (_, token) = store.create("a", Scope::Read, 90, "eng", "i").unwrap();
    let path = dir.path().join("agents.json");
    let good = std::fs::read_to_string(&path).unwrap();
    for damaged in [
        "{".to_owned(),
        good.replace("\"read\"", "\"write\""),
        good.replace("\"a\"", "\"Not A Name\""),
    ] {
        std::fs::write(&path, &damaged).unwrap();
        assert!(store.find(&token).is_none());
        assert!(matches!(store.list(), Err(AgentError::Damaged { .. })));
        assert!(store.create("b", Scope::Read, 90, "eng", "i").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), damaged);
    }
}

/// The log of the whole test binary.
static LOG: Mutex<Vec<u8>> = Mutex::new(Vec::new());

struct Sink;

impl std::io::Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        LOG.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Ui {
    dir: TempDir,
    app: Router,
    viewer: String,
    engineer: String,
}

struct Page {
    status: u16,
    text: String,
}

impl Page {
    fn body(&self) -> Value {
        serde_json::from_str(&self.text).unwrap()
    }

    #[track_caller]
    fn is(&self, status: u16, code: &str) {
        assert_eq!(
            (self.status, &self.body()["code"]),
            (status, &json!(code)),
            "{}",
            self.text
        );
    }
}

fn request(
    method: Method,
    path: &str,
    cookie: &str,
    body: Option<&Value>,
    drop_headers: &[&str],
) -> Request<Body> {
    let mut request = Request::builder().method(method).uri(path);
    for (name, value) in [
        ("host", "gw"),
        ("origin", "https://gw"),
        ("content-type", "application/json"),
        ("x-heptgon-active", "1"),
        ("cookie", cookie),
    ] {
        if !drop_headers.contains(&name) && !value.is_empty() {
            request = request.header(name, value);
        }
    }
    // Without TLS the origin is `http`.
    if drop_headers.contains(&"https") {
        request.headers_mut().unwrap().remove("origin");
        request = request.header("origin", "http://gw");
    }
    let body = body.map(Value::to_string).unwrap_or_default();
    let mut request = request.body(Body::from(body)).unwrap();
    let peer: SocketAddr = "10.0.0.7:5000".parse().unwrap();
    request.extensions_mut().insert(ConnectInfo(peer));
    request
}

impl Ui {
    async fn new(tls: bool) -> Self {
        static ONCE: OnceLock<()> = OnceLock::new();
        ONCE.get_or_init(|| {
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_max_level(tracing::Level::TRACE)
                .with_writer(|| Sink)
                .init();
        });
        let dir = tempfile::tempdir().unwrap();
        let users = UserStore::open(dir.path()).unwrap();
        users.add("vic", Role::Viewer, PASSWORD).unwrap();
        users.add("eng", Role::Engineer, PASSWORD).unwrap();
        let settings = Settings {
            listen: "127.0.0.1:0".parse().unwrap(),
            hosts: vec!["gw".into()],
            tls: tls.then(|| TlsFiles {
                cert: "/nonexistent".into(),
                key: "/nonexistent".into(),
            }),
            api: "127.0.0.1:1".parse().unwrap(),
            token_file: "/nonexistent".into(),
            state_dir: dir.path().to_owned(),
            state_dir_from_env: false,
            config_file: "/nonexistent".into(),
            mcp_enabled: false,
            update_url: None,
            fleet: None,
            ldap: None,
            oidc: None,
        };
        let mut ui = Self {
            app: app(AppState::new(&settings, users).unwrap()),
            dir,
            viewer: String::new(),
            engineer: String::new(),
        };
        let without: &[&str] = if tls { &[] } else { &["https"] };
        for (user, cookie) in [("vic", &mut ui.viewer), ("eng", &mut ui.engineer)] {
            let body = json!({"user": user, "password": PASSWORD});
            let request = request(Method::POST, "/api/login", "", Some(&body), without);
            let app = TowerToHyperService::new(ui.app.clone());
            let response = app.call(request).await.unwrap();
            let set = response.headers()["set-cookie"].to_str().unwrap();
            *cookie = set.split(';').next().unwrap().to_owned();
        }
        ui
    }

    async fn send(&self, request: Request<Body>) -> Page {
        let app = TowerToHyperService::new(self.app.clone());
        let response = app.call(request).await.unwrap();
        let status = response.status().as_u16();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20);
        let text = String::from_utf8(body.await.unwrap().to_vec()).unwrap();
        Page { status, text }
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Page {
        let request = request(method, path, &self.engineer, body.as_ref(), &[]);
        self.send(request).await
    }

    async fn create(&self, body: Value) -> Page {
        self.call(Method::POST, "/api/agents", Some(body)).await
    }

    /// `(actor, action, result)` of what concerns agents.
    async fn audit(&self) -> Vec<(String, String, String)> {
        let page = self.call(Method::GET, "/api/audit", None).await;
        let text = |v: &Value| v.as_str().unwrap().to_owned();
        page.body()["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (text(&e["target"]), text(&e["kind"]), text(&e["state"])))
            .filter(|(_, action, _)| action.starts_with("agent-"))
            .collect()
    }
}

#[tokio::test]
async fn an_engineer_creates_lists_and_revokes_and_the_token_is_shown_once() {
    let ui = Ui::new(true).await;
    let made = ui
        .create(json!({"name": "bot", "scope": "propose", "days": 7}))
        .await;
    assert_eq!(made.status, 201, "{}", made.text);
    let token = made.body()["token"].as_str().unwrap().to_owned();
    let agent = made.body()["agent"].clone();
    assert_eq!(
        (&agent["name"], &agent["scope"], &agent["expired"]),
        (&json!("bot"), &json!("propose"), &json!(false))
    );
    // 90 days when not said.
    let made = ui.create(json!({"name": "b2", "scope": "read"})).await;
    let second = made.body()["agent"].clone();
    let at = |v: &Value| {
        let format = &time::format_description::well_known::Rfc3339;
        time::OffsetDateTime::parse(v.as_str().unwrap(), format).unwrap()
    };
    assert_eq!(
        (at(&second["expires"]) - at(&second["created"])).whole_days(),
        90
    );
    assert_eq!(
        (at(&agent["expires"]) - at(&agent["created"])).whole_days(),
        7
    );

    let list = ui.call(Method::GET, "/api/agents", None).await;
    assert_eq!(list.status, 200, "{}", list.text);
    assert_eq!(list.body(), json!({"agents": [second, agent]}));
    assert_eq!(agent["created_by"], "eng");
    assert!(!list.text.contains(&token) && !list.text.contains("hash"));
    let store = AgentStore::new(ui.dir.path());
    assert_eq!(store.find(&token).unwrap().name, "bot");

    ui.create(json!({"name": "bot", "scope": "read"}))
        .await
        .is(409, "agent_exists");
    for body in [
        json!({"name": "Bad Name", "scope": "read"}),
        json!({"name": "c", "scope": "write"}),
        json!({"name": "c", "scope": "read", "days": 366}),
        json!({"name": "c"}),
        json!({"name": "c", "scope": "read", "token": "x"}),
    ] {
        ui.create(body).await.is(400, "bad_request");
    }

    let revoked = ui.call(Method::DELETE, "/api/agents/bot", None).await;
    assert_eq!(revoked.status, 204, "{}", revoked.text);
    assert!(store.find(&token).is_none());
    let gone = ui.call(Method::DELETE, "/api/agents/bot", None).await;
    gone.is(404, "not_found");

    let audit = ui.audit().await;
    for (action, result) in [
        ("agent-create:bot", "ok"),
        ("agent-create:bot", "agent_exists"),
        ("agent-create", "bad_name"),
        ("agent-revoke:bot", "ok"),
        ("agent-revoke:bot", "not_found"),
        ("agent-list", "ok"),
    ] {
        let wanted = ("eng".to_owned(), action.to_owned(), result.to_owned());
        assert!(audit.contains(&wanted), "{wanted:?} not in {audit:?}");
    }
    assert!(!format!("{audit:?}").contains(&token));
    let log = String::from_utf8(LOG.lock().unwrap().clone()).unwrap();
    assert!(log.contains("agent-create:bot"));
    assert!(!log.contains(&token));
}

#[tokio::test]
async fn the_fifty_first_is_refused() {
    let ui = Ui::new(true).await;
    let store = AgentStore::new(ui.dir.path());
    for n in 0..50 {
        store
            .create(&format!("n{n}"), Scope::Read, 1, "eng", "i")
            .unwrap();
    }
    ui.create(json!({"name": "c", "scope": "read"}))
        .await
        .is(409, "too_many_agents");
}

#[tokio::test]
async fn a_viewer_no_tls_an_idle_page_and_a_foreign_origin_are_refused() {
    let new = json!({"name": "c", "scope": "read"});
    let routes = [
        (Method::GET, "/api/agents", None),
        (Method::POST, "/api/agents", Some(&new)),
        (Method::DELETE, "/api/agents/a", None),
    ];
    let secure = Ui::new(true).await;
    let plain = Ui::new(false).await;
    for ui in [&secure, &plain] {
        AgentStore::new(ui.dir.path())
            .create("a", Scope::Read, 90, "eng", "i")
            .unwrap();
    }
    for (method, path, body) in routes {
        let ask = |ui: &Ui, cookie: &str, drop: &[&str]| {
            let request = request(method.clone(), path, cookie, body, drop);
            let app = TowerToHyperService::new(ui.app.clone());
            async move {
                let response = app.call(request).await.unwrap();
                let status = response.status().as_u16();
                let body = axum::body::to_bytes(response.into_body(), 1 << 20);
                let text = String::from_utf8(body.await.unwrap().to_vec()).unwrap();
                Page { status, text }
            }
        };
        ask(&secure, &secure.viewer, &[]).await.is(403, "forbidden");
        ask(&secure, &secure.engineer, &["x-heptgon-active"])
            .await
            .is(403, "not_active");
        ask(&secure, "", &[]).await.is(401, "signed_out");
        ask(&plain, &plain.engineer, &["https"])
            .await
            .is(403, "tls_required");
        if method != Method::GET {
            ask(&secure, &secure.engineer, &["origin"])
                .await
                .is(403, "bad_origin");
        }
    }
    for ui in [&secure, &plain] {
        let agents = AgentStore::new(ui.dir.path()).list().unwrap();
        assert_eq!(agents.len(), 1);
    }
}
