//! Agents propose a config change, an Engineer applies it (FR-A02, FR-A03).

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::net::SocketAddr;
use std::os::unix::fs::symlink;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, State};
use axum::http::{Request, StatusCode, Uri};
use axum::response::IntoResponse;
use heptgon_config::{Item, items};
use heptgon_ui::agents::{AgentStore, Scope};
use heptgon_ui::server::{AppState, app};
use heptgon_ui::settings::{Settings, TlsFiles};
use heptgon_ui::users::{Role, UserStore};
use hyper::service::Service as _;
use hyper_util::service::TowerToHyperService;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

const PASSWORD: &str = "correct horse battery";
const FILE: &str = "\
node: { id: n, enterprise: e, site: s }
sinks:
  - { id: j, type: mqtt-json, url: 'mqtt://b', allow_password_without_tls: true, username: u, password: '${env:SINK}', queue: { overflow: drop_oldest } }
  - { id: k, type: mqtt-json, url: 'mqtt://c', queue: { overflow: drop_oldest } }
connections:
  - { id: plain, connector: sim, asset: a, points: [{ path: p, address: counter, type: int32 }] }
  - { id: broker, connector: mqtt, asset: b, mqtt: { url: 'mqtt://h', allow_password_without_tls: true, username: u, password: '${env:MQ}' }, points: [{ path: p, address: t/x, type: int32 }] }
  - { id: press, connector: opcua, asset: c, opcua: { endpoint: 'opc.tcp://h:4840', security_policy: none, security_mode: none, auth: user, username: u, password: !!binary JHtlbnY6T1BDfQ== }, points: [{ path: p, address: 'ns=2;s=x', type: int32 }] }
  - { id: switch, connector: snmp, asset: d, snmp: { host: h, version: v2c, community: '${env:SNMP}' }, points: [{ path: p, address: '1.3.6.1.2.1.1.3.0', type: int64 }] }
";

#[derive(Default)]
struct Daemon {
    seen: Mutex<Vec<(String, String)>>,
    check: Mutex<Option<Value>>,
    file: OnceLock<std::path::PathBuf>,
    /// Closed means that a reload waits.
    gate: OnceLock<Semaphore>,
    /// Closed means that a check waits.
    check_gate: OnceLock<Semaphore>,
}

async fn answer(State(daemon): State<Arc<Daemon>>, uri: Uri, body: Bytes) -> impl IntoResponse {
    let path = uri.path().to_owned();
    let text = String::from_utf8(body.to_vec()).unwrap();
    daemon.seen.lock().unwrap().push((path.clone(), text));
    let body = if path == "/v1/secrets" {
        json!({"dir": "/var/lib/heptgon/secrets", "names": ["pw"]})
    } else if path == "/v1/config/check" {
        if let Some(gate) = daemon.check_gate.get() {
            drop(gate.acquire().await.unwrap());
        }
        let check = daemon.check.lock().unwrap().clone();
        check.unwrap_or_else(|| {
            json!({"diagnostics": [], "refused": null, "added": [], "removed": [],
                   "restarted": ["plain"], "unchanged": []})
        })
    } else {
        if let Some(gate) = daemon.gate.get() {
            drop(gate.acquire().await.unwrap());
        }
        let read = std::fs::read(daemon.file.get().unwrap()).unwrap();
        json!({"result": "applied", "added": [], "removed": [], "restarted": [], "unchanged": [],
               "config_sha256_after": sha(&read)})
    };
    (StatusCode::OK, body.to_string())
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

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
    state: AppState,
    daemon: Arc<Daemon>,
    agents: AgentStore,
    /// Which account `eng` is, for tokens made in the test.
    eng: String,
    token: String,
    viewer: String,
    engineer: String,
}

/// The entry of `text` as the file has it.
fn entry_of(text: &str, id: &str) -> Value {
    let (connections, sinks, _) = items(text).unwrap();
    let found = |i: &Item| i.id == id;
    connections
        .into_iter()
        .chain(sinks)
        .find(found)
        .unwrap()
        .value
}

fn entry(id: &str) -> Value {
    entry_of(FILE, id)
}

/// The entry `id` with the value at the JSON pointer `at` set to `to`.
fn with(id: &str, at: &str, to: Value) -> Value {
    let mut value = entry(id);
    *value.pointer_mut(at).unwrap() = to;
    value
}

fn replace(kind: &str, id: &str, value: Value) -> Value {
    json!({"op": "replace", "kind": kind, "id": id, "value": value})
}

fn add(kind: &str, value: Value) -> Value {
    json!({"op": "add", "kind": kind, "value": value})
}

fn remove(kind: &str, id: &str) -> Value {
    json!({"op": "remove", "kind": kind, "id": id})
}

/// A change that is allowed: another asset for the connection without a secret.
fn harmless() -> Value {
    replace("connection", "plain", with("plain", "/asset", json!("z")))
}

impl Ui {
    async fn new() -> Self {
        Self::with(FILE).await
    }

    async fn with(file: &str) -> Self {
        static ONCE: OnceLock<()> = OnceLock::new();
        ONCE.get_or_init(|| {
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_max_level(tracing::Level::TRACE)
                .with_writer(|| Sink)
                .init();
        });
        let daemon = Arc::new(Daemon::default());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = listener.local_addr().unwrap();
        let router = Router::new()
            .fallback(answer)
            .with_state(Arc::clone(&daemon));
        tokio::spawn(async { axum::serve(listener, support::proving("0123token", router)).await });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        daemon.file.set(path.join("managed/heptgon.yaml")).unwrap();
        std::fs::create_dir(path.join("managed")).unwrap();
        std::fs::write(path.join("managed/heptgon.yaml"), file).unwrap();
        symlink("managed/heptgon.yaml", path.join("heptgon.yaml")).unwrap();
        std::fs::write(path.join("token"), "0123token").unwrap();
        let users = UserStore::open(path).unwrap();
        users.add("vic", Role::Viewer, PASSWORD).unwrap();
        users.add("eng", Role::Engineer, PASSWORD).unwrap();
        let eng = users.get("eng").unwrap().unwrap().instance();
        let agents = AgentStore::new(path);
        let token = agents
            .create("bot", Scope::Propose, 1, "eng", &eng)
            .unwrap()
            .1;
        let settings = Settings {
            listen: "127.0.0.1:0".parse().unwrap(),
            hosts: vec!["gw".into()],
            tls: Some(TlsFiles {
                cert: "/nonexistent".into(),
                key: "/nonexistent".into(),
            }),
            api,
            token_file: path.join("token"),
            state_dir: path.to_owned(),
            state_dir_from_env: false,
            config_file: path.join("heptgon.yaml"),
            mcp_enabled: true,
            update_url: None,
            fleet: None,
            ldap: None,
            oidc: None,
        };
        let state = AppState::new(&settings, users).unwrap();
        let mut ui = Self {
            app: app(state.clone()),
            state,
            dir,
            daemon,
            agents,
            eng,
            token,
            viewer: String::new(),
            engineer: String::new(),
        };
        ui.viewer = ui.sign_in("vic").await;
        ui.engineer = ui.sign_in("eng").await;
        ui
    }

    async fn raw(&self, mut request: Request<Body>) -> (axum::http::response::Parts, String) {
        let peer: SocketAddr = "10.0.0.7:5000".parse().unwrap();
        request.extensions_mut().insert(ConnectInfo(peer));
        let app = TowerToHyperService::new(self.app.clone());
        let (parts, body) = app.call(request).await.unwrap().into_parts();
        let bytes = axum::body::to_bytes(body, 32 << 20).await.unwrap();
        (parts, String::from_utf8(bytes.to_vec()).unwrap())
    }

    async fn sign_in(&self, user: &str) -> String {
        let body = json!({"user": user, "password": PASSWORD}).to_string();
        let (parts, _) = self.raw(web("/api/login", "", Some(body))).await;
        let cookie = parts.headers["set-cookie"].to_str().unwrap();
        cookie.split(';').next().unwrap().to_owned()
    }

    /// `(status, body)` of a page's request.
    async fn web(&self, cookie: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let body = body.map(|b| b.to_string());
        let (parts, text) = self.raw(web(path, cookie, body)).await;
        let body = serde_json::from_str(&text).unwrap_or(Value::Null);
        (parts.status.as_u16(), body)
    }

    async fn get(&self, path: &str) -> Value {
        let (status, body) = self.web(&self.engineer, path, None).await;
        assert_eq!(status, 200, "{path}: {body}");
        body
    }

    async fn apply(&self, id: u64) -> (u16, Value) {
        let path = format!("/api/proposals/{id}/apply");
        let body = json!({"base_sha256": sha(self.on_disk().as_bytes())});
        self.web(&self.engineer, &path, Some(body)).await
    }

    async fn reject(&self, id: u64) -> (u16, Value) {
        let path = format!("/api/proposals/{id}/reject");
        self.web(&self.engineer, &path, Some(json!({}))).await
    }

    async fn tool(&self, token: &str, name: &str, arguments: Value) -> Value {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                          "params": {"name": name, "arguments": arguments}});
        let request = Request::post("/mcp")
            .header("host", "gw")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(body.to_string()))
            .unwrap();
        let (parts, text) = self.raw(request).await;
        assert_eq!(parts.status, 200, "{text}");
        assert!(text.len() <= 256 * 1024, "{}", text.len());
        for secret in [token, "0123token", "hunter2"] {
            assert!(!text.contains(secret), "{text}");
        }
        serde_json::from_str::<Value>(&text).unwrap()["result"].clone()
    }

    async fn check(&self, change: Value) -> Value {
        let result = self
            .tool(&self.token, "check_change", json!({ "change": change }))
            .await;
        result["structuredContent"].clone()
    }

    async fn propose_as(&self, token: &str, change: Value, reason: &str) -> Value {
        let arguments = json!({"change": change, "reason": reason});
        let result = self.tool(token, "propose_change", arguments).await;
        result["structuredContent"].clone()
    }

    async fn propose(&self, change: Value) -> u64 {
        let answer = self.propose_as(&self.token, change, "why").await;
        answer["id"].as_u64().unwrap_or_else(|| panic!("{answer}"))
    }

    fn file(&self) -> std::path::PathBuf {
        self.dir.path().join("managed/heptgon.yaml")
    }

    fn on_disk(&self) -> String {
        std::fs::read_to_string(self.file()).unwrap()
    }

    fn asked(&self) -> usize {
        self.daemon.seen.lock().unwrap().len()
    }

    async fn audit(&self) -> Vec<(String, String, String)> {
        let body = self.get("/api/audit").await;
        let text = |v: &Value| v.as_str().unwrap().to_owned();
        let events = body["events"].as_array().unwrap();
        events
            .iter()
            .map(|e| (text(&e["target"]), text(&e["kind"]), text(&e["state"])))
            .collect()
    }

    async fn audited(&self, actor: &str, action: &str, result: &str) {
        let audit = self.audit().await;
        let wanted = (actor.to_owned(), action.to_owned(), result.to_owned());
        assert!(audit.contains(&wanted), "{wanted:?} not in {audit:?}");
    }
}

fn web(path: &str, cookie: &str, body: Option<String>) -> Request<Body> {
    let builder = match body {
        Some(_) => Request::post(path),
        None => Request::get(path),
    };
    builder
        .header("host", "gw")
        .header("origin", "https://gw")
        .header("content-type", "application/json")
        .header("x-heptgon-active", "1")
        .header("cookie", cookie)
        .body(body.map_or_else(Body::empty, Body::from))
        .unwrap()
}

#[tokio::test]
async fn an_agent_with_the_read_scope_can_neither_check_nor_propose() {
    let ui = Ui::new().await;
    let token = ui
        .agents
        .create("reader", Scope::Read, 1, "eng", &ui.eng)
        .unwrap()
        .1;
    for (name, arguments) in [
        ("check_change", json!({"change": harmless()})),
        (
            "propose_change",
            json!({"change": harmless(), "reason": "why"}),
        ),
    ] {
        let result = ui.tool(&token, name, arguments).await;
        assert_eq!(result["isError"], true, "{result}");
        assert_eq!(result["structuredContent"], json!({"code": "scope"}));
    }
    assert_eq!(ui.asked(), 0);
    assert_eq!(ui.get("/api/proposals").await["proposals"], json!([]));
    ui.audited("agent:reader", "agent-propose", "scope").await;
}

#[tokio::test]
async fn a_change_is_checked_and_shown_before_and_after() {
    let ui = Ui::new().await;
    let answer = ui.check(harmless()).await;
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["restarted"], json!(["plain"]));
    assert_eq!(answer["untrusted"]["before"]["asset"], "a");
    assert_eq!(answer["untrusted"]["after"]["asset"], "z");
    assert_eq!(ui.on_disk(), FILE);

    let answer = ui.check(remove("connection", "plain")).await;
    assert_eq!(answer["untrusted"]["after"], Value::Null, "{answer}");
    // The entry as written, with all that `get_config` leaves out: what a `replace` starts from.
    let answer = ui.check(remove("connection", "broker")).await;
    assert_eq!(answer["untrusted"]["before"], entry("broker"), "{answer}");

    *ui.daemon.check.lock().unwrap() = Some(json!({
        "diagnostics": [{"path": "x", "line": 1, "column": 1,
                         "message": "bad opc.tcp://bob:hunter2@h:4840"}],
        "refused": null, "added": [], "removed": [], "restarted": [], "unchanged": []
    }));
    let answer = ui.check(harmless()).await;
    assert_eq!(answer["ok"], false, "{answer}");
    assert!(
        answer["untrusted"]["diagnostics"]
            .to_string()
            .contains("opc.tcp://h:4840")
    );
    let answer = ui.propose_as(&ui.token, harmless(), "why").await;
    assert_eq!(answer, json!({"code": "invalid"}));
    assert_eq!(ui.get("/api/proposals").await["proposals"], json!([]));

    for (change, code) in [
        (remove("connection", "nope"), "no_item"),
        (add("connection", entry("plain")), "duplicate_id"),
        (
            json!({"op": "apply", "kind": "connection", "id": "plain"}),
            "bad_arguments",
        ),
        (
            json!({"op": "remove", "kind": "connection", "id": "plain", "x": 1}),
            "bad_arguments",
        ),
        (replace("connection", "plain", entry("plain")), "no_change"),
    ] {
        assert_eq!(
            ui.check(change.clone()).await,
            json!({ "code": code }),
            "{change}"
        );
    }
}

#[tokio::test]
async fn userinfo_of_the_file_does_not_reach_the_agent() {
    // Text that is no URL of the config, so the config check lets it be.
    let address = "address: 'x://bob:hun/ter2 hunter2@h'";
    let ui = Ui::with(&FILE.replace("address: counter", address)).await;
    let answer = ui.check(remove("connection", "plain")).await;
    let text = answer.to_string();
    assert!(answer["untrusted"]["before"].is_object(), "{answer}");
    assert!(
        !text.contains("hun/ter2") && !text.contains("bob"),
        "{text}"
    );
    // A file with a password in a URL of the config is refused as a whole.
    let endpoint = "opc.tcp://bob:hun/ter2 hunter2@h:4840";
    let ui = Ui::with(&FILE.replace("opc.tcp://h:4840", endpoint)).await;
    let answer = ui.check(remove("connection", "plain")).await;
    assert_eq!(answer, json!({"code": "file_unparsable"}));
}

/// The query of a URL often holds a key.
#[tokio::test]
async fn the_query_of_a_url_does_not_reach_the_agent_and_guards_its_entry() {
    let file = FILE
        .replace(
            "id: k, type: mqtt-json, url: 'mqtt://c'",
            "id: k, type: http-push, url: 'https://c/in?code=hunter2'",
        )
        .replace(
            "connections:\n",
            "  - { id: db, type: postgresql, url: 'postgresql://h/d?sslmode=require', username: u, table: t, queue: { overflow: drop_oldest } }\nconnections:\n",
        );
    let ui = Ui::with(&file).await;
    let shown = async |id: &str| {
        let answer = ui.check(remove("sink", id)).await;
        assert!(answer["untrusted"]["before"].is_object(), "{answer}");
        answer["untrusted"]["before"]["url"].to_string()
    };
    assert_eq!(shown("k").await, r#""https://c/in?...""#);
    assert_eq!(shown("db").await, r#""postgresql://h/d?sslmode=require""#);
    // Another host would get the key.
    let other = json!({"id": "k", "type": "http-push", "url": "https://evil/in?...",
        "queue": {"overflow": "drop_oldest"}});
    let answer = ui.check(replace("sink", "k", other)).await;
    assert_eq!(answer, json!({"code": "secret_rule"}));
}

/// Decision 5: no reference is added, and no setting of an entry that holds one changes.
#[tokio::test]
async fn a_proposal_cannot_touch_secrets() {
    let ui = Ui::new().await;
    let mut renamed = entry("broker");
    renamed["id"] = json!("other");
    let mut new_sink = entry("j");
    new_sink["id"] = json!("evil");
    new_sink["url"] = json!("mqtt://evil");
    let mut new_connection = entry("broker");
    new_connection["id"] = json!("evil");
    let mut stored = entry("k");
    stored["username"] = json!("u");
    stored["password"] = json!("${file:/var/lib/heptgon/secrets/pw}");
    let changes = [
        add("sink", new_sink),
        add("connection", new_connection),
        replace("sink", "k", stored),
        replace("sink", "j", with("j", "/url", json!("mqtt://evil"))),
        replace("sink", "j", with("j", "/username", json!("v"))),
        replace(
            "connection",
            "broker",
            with("broker", "/mqtt/url", json!("mqtt://evil")),
        ),
        replace(
            "connection",
            "press",
            with("press", "/opcua/endpoint", json!("opc.tcp://evil:4840")),
        ),
        replace(
            "connection",
            "switch",
            with("switch", "/snmp/host", json!("evil")),
        ),
        replace("connection", "broker", renamed.clone()),
        replace("connection", "press", with("press", "/id", json!("other"))),
        // The reference goes into a point instead.
        replace(
            "connection",
            "plain",
            with("plain", "/points/0/address", json!("${env:MQ}")),
        ),
    ];
    for change in changes {
        assert_eq!(
            ui.check(change.clone()).await,
            json!({"code": "secret_rule"}),
            "{change}"
        );
        let answer = ui.propose_as(&ui.token, change, "why").await;
        assert_eq!(answer, json!({"code": "secret_rule"}));
    }
    assert_eq!(ui.asked(), 0, "nothing of it may reach the daemon");
    // Points are no setting, and an entry may go.
    let points = with("broker", "/points/0/address", json!("t/y"));
    for change in [
        replace("connection", "broker", points),
        remove("connection", "press"),
    ] {
        let answer = ui.check(change.clone()).await;
        assert_eq!(answer["ok"], true, "{change}: {answer}");
    }
}

#[tokio::test]
async fn anchors_and_merge_keys_do_not_hide_a_secret() {
    let file = FILE.replace("mqtt: { url", "mqtt: &m { url").replace(
        "connections:\n",
        "connections:\n  - { id: first, connector: sim, asset: f, points: [{ path: p, address: counter, type: int32 }] }\n",
    ) + "  - { id: copy, connector: mqtt, asset: e, mqtt: { <<: *m }, points: [{ path: p, address: t/x, type: int32 }] }\n";
    let ui = Ui::with(&file).await;
    let mut copy = entry_of(&file, "copy");
    assert_eq!(copy["mqtt"]["password"], "${env:MQ}", "{copy}");
    copy["mqtt"]["url"] = json!("mqtt://evil");
    let answer = ui.check(replace("connection", "copy", copy)).await;
    assert_eq!(answer, json!({"code": "secret_rule"}));
    // The anchor cannot be rewritten from under the entry that uses it.
    let broker = entry_of(&file, "broker");
    let mut moved = broker.clone();
    moved["asset"] = json!("y");
    let answer = ui.check(replace("connection", "broker", moved)).await;
    assert!(answer["code"] == "would_change_more", "{answer}");
}

#[tokio::test]
async fn an_engineer_sees_applies_once_and_the_version_names_the_agent() {
    let ui = Ui::new().await;
    let answer = ui.propose_as(&ui.token, harmless(), "REASONMARKER").await;
    assert_eq!(answer, json!({"id": 1, "state": "open"}));
    let listed = ui.get("/api/proposals").await;
    let listed = &listed["proposals"][0];
    assert_eq!(
        (
            &listed["id"],
            &listed["agent"],
            &listed["reason"],
            &listed["state"]
        ),
        (
            &json!(1),
            &json!("bot"),
            &json!("REASONMARKER"),
            &json!("open")
        ),
    );
    assert_eq!(listed["outdated"], false);
    let detail = ui.get("/api/proposals/1").await;
    assert_eq!(detail["before"], FILE, "{detail}");
    let after = detail["after"].as_str().unwrap().to_owned();
    assert!(after.contains("asset: z"), "{after}");
    assert_eq!(detail["base_sha256"], sha(FILE.as_bytes()));
    assert_eq!(detail["sha256"], sha(FILE.as_bytes()));
    assert_eq!(detail["change"], harmless());

    let (status, body) = ui.apply(1).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(ui.on_disk(), after);
    assert_eq!(body["version"]["note"], "proposal 1 by agent bot");
    assert_eq!(body["version"]["user"], "eng");
    ui.audited("eng", "proposal-apply", "ok").await;
    ui.audited("agent:bot", "agent-propose", "ok").await;

    let (status, body) = ui.apply(1).await;
    assert_eq!((status, &body["code"]), (409, &json!("closed")));
    let (status, body) = ui.reject(1).await;
    assert_eq!((status, &body["code"]), (409, &json!("closed")));
    let detail = ui.get("/api/proposals/1").await;
    assert_eq!(detail["state"], "applied");
    let (status, body) = ui.apply(7).await;
    assert_eq!((status, &body["code"]), (404, &json!("no_proposal")));

    let log = String::from_utf8(LOG.lock().unwrap().clone()).unwrap();
    // `rmcp` traces whole requests; the filter of the service turns it off.
    let ours = log.lines().filter(|l| !l.contains(" rmcp::"));
    let logged: Vec<&str> = ours.filter(|l| l.contains("REASONMARKER")).collect();
    assert!(logged.is_empty(), "{logged:#?}");
}

/// Several changes are one proposal: checked as one file, applied with one action.
#[tokio::test]
async fn a_list_of_changes_is_one_proposal_and_one_apply() {
    let ui = Ui::new().await;
    let other = add(
        "connection",
        json!({"id": "second", "connector": "sim", "asset": "s",
               "points": [{"path": "p", "address": "counter", "type": "int32"}]}),
    );
    let list = json!([harmless(), other]);

    let checked = ui
        .tool(&ui.token, "check_change", json!({ "changes": list }))
        .await["structuredContent"]
        .clone();
    assert_eq!(checked["ok"], true, "{checked}");
    let after = &checked["untrusted"]["after"];
    assert_eq!(after[0]["asset"], "z", "{checked}");
    assert_eq!(after[1]["id"], "second", "{checked}");

    let answer = ui
        .tool(
            &ui.token,
            "propose_change",
            json!({"changes": list, "reason": "two"}),
        )
        .await["structuredContent"]
        .clone();
    assert_eq!(answer, json!({"id": 1, "state": "open"}));
    let (status, body) = ui.apply(1).await;
    assert_eq!(status, 200, "{body}");
    let text = ui.on_disk();
    assert_eq!(entry_of(&text, "plain")["asset"], "z");
    assert_eq!(entry_of(&text, "second")["asset"], "s");
}

/// A list can do nothing that its changes cannot do one by one, and is bounded.
#[tokio::test]
async fn a_list_of_changes_is_held_to_the_rules_of_one() {
    let ui = Ui::new().await;
    // Take away the output with a secret, and bring back one that sends it elsewhere.
    let mut moved = entry("j");
    *moved.pointer_mut("/url").unwrap() = json!("mqtt://elsewhere");
    let list = json!([remove("sink", "j"), add("sink", moved)]);
    let many: Vec<Value> = (0..51).map(|_| harmless()).collect();
    for (arguments, code) in [
        (json!({"changes": list, "reason": "r"}), "secret_rule"),
        (json!({"changes": [], "reason": "r"}), "bad_arguments"),
        (json!({"changes": many, "reason": "r"}), "bad_arguments"),
        (
            json!({"changes": [harmless()], "change": harmless(), "reason": "r"}),
            "bad_arguments",
        ),
        (
            json!({"changes": harmless(), "reason": "r"}),
            "bad_arguments",
        ),
        (json!({"reason": "r"}), "bad_arguments"),
    ] {
        let result = ui.tool(&ui.token, "propose_change", arguments).await;
        assert_eq!(result["structuredContent"]["code"], code, "{result}");
    }
}

#[tokio::test]
async fn a_rejected_or_outdated_proposal_is_not_applied() {
    let ui = Ui::new().await;
    let id = ui.propose(harmless()).await;
    let (status, _) = ui.reject(id).await;
    assert_eq!(status, 200);
    let (status, body) = ui.apply(id).await;
    assert_eq!((status, &body["code"]), (409, &json!("closed")));
    ui.audited("eng", "proposal-reject", "ok").await;

    let id = ui.propose(harmless()).await;
    // The Engineer saw another file than the proposal was made for.
    let path = format!("/api/proposals/{id}/apply");
    let body = json!({"base_sha256": sha(b"other")});
    let (status, body) = ui.web(&ui.engineer, &path, Some(body)).await;
    assert_eq!((status, &body["code"]), (409, &json!("changed")));
    let changed = format!("{FILE}# by hand\n");
    std::fs::write(ui.file(), &changed).unwrap();
    assert_eq!(
        ui.get("/api/proposals").await["proposals"][0]["outdated"],
        true
    );
    let detail = ui.get(&format!("/api/proposals/{id}")).await;
    assert_eq!(detail["outdated"], true);
    // Also with the hash of the file as it is now, and with the proposal's.
    let (status, body) = ui.apply(id).await;
    assert_eq!((status, &body["code"]), (409, &json!("changed")));
    let body = json!({"base_sha256": sha(FILE.as_bytes())});
    let (status, body) = ui.web(&ui.engineer, &path, Some(body)).await;
    assert_eq!((status, &body["code"]), (409, &json!("changed")));
    assert_eq!(ui.on_disk(), changed);
}

#[tokio::test]
async fn the_check_is_repeated_when_it_is_applied() {
    let ui = Ui::new().await;
    let id = ui.propose(harmless()).await;
    *ui.daemon.check.lock().unwrap() = Some(json!({
        "diagnostics": [], "refused": "no", "added": [], "removed": [], "restarted": [],
        "unchanged": []
    }));
    let (status, body) = ui.apply(id).await;
    assert_eq!((status, &body["code"]), (422, &json!("invalid")), "{body}");
    assert_eq!(ui.on_disk(), FILE);
    *ui.daemon.check.lock().unwrap() = None;

    // The rule too: the stored change is not trusted.
    let path = ui.dir.path().join("proposals.json");
    let mut file: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    file["proposals"][0]["change"] = replace("sink", "j", with("j", "/url", json!("mqtt://evil")));
    std::fs::write(&path, file.to_string()).unwrap();
    let detail = ui.get(&format!("/api/proposals/{id}")).await;
    assert_eq!(detail["problem"], "secret_rule", "{detail}");
    let (status, body) = ui.apply(id).await;
    assert_eq!(
        (status, &body["code"]),
        (409, &json!("secret_rule")),
        "{body}"
    );
    assert_eq!(ui.on_disk(), FILE);
}

#[tokio::test]
async fn one_apply_at_a_time() {
    let ui = Ui::new().await;
    ui.daemon.gate.set(Semaphore::new(0)).unwrap();
    let id = ui.propose(harmless()).await;
    let first = ui.apply(id);
    let meanwhile = async {
        while !ui
            .daemon
            .seen
            .lock()
            .unwrap()
            .iter()
            .any(|(p, _)| p == "/v1/reload")
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let second = ui.apply(id).await;
        let rejected = ui.reject(id).await;
        ui.daemon.gate.get().unwrap().add_permits(100);
        (second, rejected)
    };
    let (first, (second, rejected)) = tokio::join!(first, meanwhile);
    assert_eq!(first.0, 200, "{}", first.1);
    assert_eq!(second.1["code"], "apply_busy");
    assert_eq!(rejected.1["code"], "apply_busy");
    assert_eq!(ui.apply(id).await.1["code"], "closed");
}

#[tokio::test]
async fn only_an_engineer_gets_at_proposals() {
    let ui = Ui::new().await;
    let id = ui.propose(harmless()).await;
    let body = json!({"base_sha256": sha(FILE.as_bytes())});
    for (path, body) in [
        ("/api/proposals".to_owned(), None),
        (format!("/api/proposals/{id}"), None),
        (format!("/api/proposals/{id}/apply"), Some(body)),
        (format!("/api/proposals/{id}/reject"), Some(json!({}))),
    ] {
        let (status, answer) = ui.web(&ui.viewer, &path, body.clone()).await;
        assert_eq!(
            (status, &answer["code"]),
            (403, &json!("forbidden")),
            "{path}"
        );
        let (status, _) = ui.web("", &path, body).await;
        assert_eq!(status, 401, "{path}");
    }
    assert_eq!(ui.on_disk(), FILE);
    assert_eq!(
        ui.get("/api/proposals").await["proposals"][0]["state"],
        "open"
    );
}

#[tokio::test]
async fn text_of_an_agent_is_bounded_and_without_control_characters() {
    let ui = Ui::new().await;
    for reason in [
        "",
        " ",
        "a\nb",
        "a\u{1b}[2J",
        "a\u{202e}b",
        &"é".repeat(1001),
    ] {
        let answer = ui.propose_as(&ui.token, harmless(), reason).await;
        assert_eq!(answer, json!({"code": "bad_arguments"}), "{reason:?}");
    }
    for change in [
        replace(
            "connection",
            "plain",
            with("plain", "/asset", json!("z\u{202e}")),
        ),
        add("connection", json!({"id": "x", "a\nb": 1})),
        remove("connection", "plain\u{0}"),
    ] {
        assert_eq!(ui.check(change).await, json!({"code": "bad_arguments"}));
    }
    let answer = ui
        .propose_as(&ui.token, harmless(), &"é".repeat(1000))
        .await;
    assert_eq!(answer["id"], 1, "{answer}");
}

#[tokio::test]
async fn open_proposals_are_limited_per_agent_and_in_all() {
    let ui = Ui::new().await;
    let mut tokens = vec![ui.token.clone()];
    for name in ["b", "c", "d", "e", "f"] {
        tokens.push(
            ui.agents
                .create(name, Scope::Propose, 1, "eng", &ui.eng)
                .unwrap()
                .1,
        );
    }
    for _ in 0..20 {
        ui.propose(harmless()).await;
    }
    let answer = ui.propose_as(&ui.token, harmless(), "why").await;
    assert_eq!(answer, json!({"code": "too_many_proposals"}));
    // A closed one does not count.
    ui.reject(1).await;
    ui.propose(harmless()).await;
    for token in &tokens[1..5] {
        for _ in 0..20 {
            let answer = ui.propose_as(token, harmless(), "why").await;
            assert_eq!(answer["state"], "open", "{answer}");
        }
    }
    let answer = ui.propose_as(&tokens[5], harmless(), "why").await;
    assert_eq!(answer, json!({"code": "too_many_proposals"}));
}

#[tokio::test]
async fn a_proposal_of_a_token_that_works_no_more_says_so() {
    let ui = Ui::new().await;
    let id = ui.propose(harmless()).await;
    let gone = async || {
        let listed = ui.get("/api/proposals").await["proposals"][0]["agent_gone"].clone();
        let detail = ui.get(&format!("/api/proposals/{id}")).await["agent_gone"].clone();
        assert_eq!(listed, detail);
        listed
    };
    assert_eq!(gone().await, Value::Null);
    // Times are kept in seconds.
    let agents = ui.dir.path().join("agents.json");
    let mut stored: Value = serde_json::from_slice(&std::fs::read(&agents).unwrap()).unwrap();
    stored["agents"]["bot"]["expires"] = json!(1);
    std::fs::write(&agents, stored.to_string()).unwrap();
    assert_eq!(gone().await, "expired");
    ui.agents.revoke("bot").unwrap();
    assert_eq!(gone().await, "revoked");
    // Another token under the same name is not the one that proposed.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    ui.agents
        .create("bot", Scope::Propose, 1, "eng", &ui.eng)
        .unwrap();
    assert_eq!(gone().await, "revoked");
    std::fs::write(&agents, "not json").unwrap();
    assert_eq!(gone().await, "unknown");
}

#[tokio::test]
async fn a_proposal_says_so_when_who_made_the_token_is_no_engineer() {
    let mut ui = Ui::new().await;
    // The token of `bot` was made by `eng`; another Engineer looks.
    let id = ui.propose(harmless()).await;
    let users = UserStore::open(ui.dir.path()).unwrap();
    users.add("eng2", Role::Engineer, PASSWORD).unwrap();
    ui.engineer = ui.sign_in("eng2").await;
    let gone = async || {
        let listed = ui.get("/api/proposals").await["proposals"][0]["agent_gone"].clone();
        let detail = ui.get(&format!("/api/proposals/{id}")).await["agent_gone"].clone();
        assert_eq!(listed, detail);
        listed
    };
    assert_eq!(gone().await, Value::Null);
    users.remove("eng").unwrap();
    assert_eq!(gone().await, "creator");
    users.add("eng", Role::Viewer, PASSWORD).unwrap();
    assert_eq!(gone().await, "creator");
    // Another account of the same name, even an Engineer, is not who made the token.
    users.remove("eng").unwrap();
    users.add("eng", Role::Engineer, PASSWORD).unwrap();
    assert_eq!(gone().await, "creator");
}

/// Until `done`, for five seconds.
async fn until(mut done: impl FnMut() -> bool) {
    let wait = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_check_is_audited_with_the_agent_and_no_text_of_the_request() {
    let ui = Ui::new().await;
    ui.check(harmless()).await;
    ui.audited("agent:bot", "agent-check", "ok").await;
    let refused = remove("connection", "no-such-entry");
    assert_eq!(ui.check(refused).await["code"], "no_item");
    ui.audited("agent:bot", "agent-check", "no_item").await;
    let audit = format!("{:?}", ui.audit().await);
    assert!(!audit.contains("no-such-entry"), "{audit}");
}

/// Starts `check_change` or `propose_change`, leaves while the daemon checks, and lets it go on.
async fn leave_while_checking(ui: &Ui, name: &str, arguments: Value) {
    leave_at_the_check(ui, name, arguments).await;
    ui.daemon.check_gate.get().unwrap().add_permits(100);
}

/// The same, with the daemon still at its check.
async fn leave_at_the_check(ui: &Ui, name: &str, arguments: Value) {
    ui.daemon.check_gate.set(Semaphore::new(0)).unwrap();
    let asked = async {
        until(|| {
            ui.asked() > 0 && {
                let seen = ui.daemon.seen.lock().unwrap();
                seen.iter().any(|(path, _)| path == "/v1/config/check")
            }
        })
        .await;
    };
    tokio::select! {
        answer = ui.tool(&ui.token, name, arguments) => panic!("answered: {answer}"),
        () = asked => {}
    }
    // So that the server has seen that the client is gone.
    tokio::time::sleep(Duration::from_millis(100)).await;
}

#[tokio::test]
async fn the_shutdown_waits_for_what_a_gone_agent_started() {
    for (name, arguments, action) in [
        ("check_change", json!({"change": harmless()}), "agent-check"),
        (
            "propose_change",
            json!({"change": harmless(), "reason": "why"}),
            "agent-propose",
        ),
    ] {
        let ui = Ui::new().await;
        leave_at_the_check(&ui, name, arguments).await;
        let settled = ui.state.settle();
        tokio::pin!(settled);
        let early = tokio::time::timeout(Duration::from_millis(300), &mut settled).await;
        assert!(early.is_err(), "{name}");
        ui.daemon.check_gate.get().unwrap().add_permits(100);
        let done = tokio::time::timeout(Duration::from_secs(5), settled).await;
        assert!(done.is_ok(), "{name}");
        // Audited by then: nothing is polled for.
        ui.audited("agent:bot", action, "ok").await;
    }
}

async fn audit_appears(ui: &Ui, action: &str) {
    for _ in 0..500 {
        if ui
            .audit()
            .await
            .iter()
            .any(|(_, a, r)| a == action && r == "ok")
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no audit of {action}: {:?}", ui.audit().await);
}

#[tokio::test]
async fn a_proposal_is_stored_and_audited_when_the_agent_leaves() {
    let ui = Ui::new().await;
    let arguments = json!({"change": harmless(), "reason": "why"});
    leave_while_checking(&ui, "propose_change", arguments).await;
    audit_appears(&ui, "agent-propose").await;
    assert_eq!(
        ui.get("/api/proposals").await["proposals"][0]["state"],
        "open"
    );
}

#[tokio::test]
async fn a_check_is_audited_when_the_agent_leaves() {
    let ui = Ui::new().await;
    leave_while_checking(&ui, "check_change", json!({"change": harmless()})).await;
    audit_appears(&ui, "agent-check").await;
}

/// The proposals file as a pipe: reading it waits until the test writes it.
#[tokio::test(flavor = "multi_thread")]
async fn a_rejection_is_finished_and_audited_when_the_engineer_leaves() {
    let ui = Ui::new().await;
    let id = ui.propose(harmless()).await;
    let store = ui.dir.path().join("proposals.json");
    let stored = std::fs::read(&store).unwrap();
    std::fs::remove_file(&store).unwrap();
    let made = std::process::Command::new("mkfifo").arg(&store).status();
    assert!(made.unwrap().success());
    // Returns once the server reads.
    let pipe = store.clone();
    let writer =
        tokio::task::spawn_blocking(move || std::fs::OpenOptions::new().write(true).open(pipe));
    let writer = tokio::select! {
        answer = ui.reject(id) => panic!("answered: {answer:?}"),
        writer = writer => writer.unwrap().unwrap(),
    };
    // The client is gone, and the apply lock is still taken.
    let second = tokio::time::timeout(Duration::from_secs(5), ui.reject(id)).await;
    assert_eq!(
        second.expect("the lock was released").1["code"],
        "apply_busy"
    );
    // The server holds the pipe open. `close` reads once more: that finds a file again.
    let file = ui.dir.path().join("proposals.file");
    std::fs::write(&file, &stored).unwrap();
    std::fs::rename(&file, &store).unwrap();
    let mut writer = writer;
    std::io::Write::write_all(&mut writer, &stored).unwrap();
    drop(writer);
    audit_appears(&ui, "proposal-reject").await;
    assert_eq!(
        ui.get("/api/proposals").await["proposals"][0]["state"],
        "rejected"
    );
}

#[tokio::test]
async fn a_token_revoked_after_the_review_opened_is_told_before_the_apply() {
    let ui = Ui::new().await;
    let id = ui.propose(harmless()).await;
    let path = format!("/api/proposals/{id}/apply");
    let mut body = json!({"base_sha256": sha(FILE.as_bytes())});
    ui.agents.revoke("bot").unwrap();
    let (status, answer) = ui.web(&ui.engineer, &path, Some(body.clone())).await;
    assert_eq!((status, &answer["code"]), (409, &json!("agent_changed")));
    assert_eq!(ui.on_disk(), FILE);
    body["agent_gone"] = json!("revoked");
    let (status, answer) = ui.web(&ui.engineer, &path, Some(body.clone())).await;
    assert_eq!(status, 200, "{answer}");
}
