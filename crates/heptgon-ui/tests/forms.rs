//! Edit a draft by item from the browser (FR-U04). These routes only transform the sent text.

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{Request, Uri};
use heptgon_ui::server::{AppState, app};
use heptgon_ui::settings::{Settings, TlsFiles};
use heptgon_ui::users::{Role, UserStore};
use hyper::service::Service as _;
use hyper_util::service::TowerToHyperService;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;

const PASSWORD: &str = "correct horse battery";
/// A config with a comment, a value that must not be logged and numbers in unusual spelling.
const TEXT: &str = "# KEEPMARKER\n\
connections:\n\
\x20 - id: a\n\
\x20   connector: sim\n\
\x20   asset: l/a\n\
\x20   password: PLAINSECRET\n\
\x20   factor: 5.0\n\
sinks:\n\
\x20 - id: j\n\
\x20   type: mqtt-json\n\
templates:\n\
\x20 t: {}\n";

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

async fn daemon(State(seen): State<Arc<Mutex<Vec<String>>>>, uri: Uri) {
    seen.lock().unwrap().push(uri.path().to_owned());
}

struct Ui {
    dir: TempDir,
    app: Router,
    seen: Arc<Mutex<Vec<String>>>,
    viewer: String,
    engineer: String,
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
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = listener.local_addr().unwrap();
        let router = Router::new().fallback(daemon).with_state(Arc::clone(&seen));
        tokio::spawn(async { axum::serve(listener, support::proving("0123token", router)).await });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        std::fs::write(path.join("heptgon.yaml"), "# ON DISK\n").unwrap();
        std::fs::write(path.join("token"), "0123token").unwrap();
        let users = UserStore::open(path).unwrap();
        users.add("vic", Role::Viewer, PASSWORD).unwrap();
        users.add("eng", Role::Engineer, PASSWORD).unwrap();
        let settings = Settings {
            listen: "127.0.0.1:0".parse().unwrap(),
            hosts: vec!["gw".into()],
            tls: tls.then(|| TlsFiles {
                cert: "/nonexistent".into(),
                key: "/nonexistent".into(),
            }),
            api,
            token_file: path.join("token"),
            state_dir: path.to_owned(),
            state_dir_from_env: false,
            config_file: path.join("heptgon.yaml"),
            mcp_enabled: false,
            update_url: None,
            fleet: None,
            ldap: None,
            oidc: None,
        };
        let state = AppState::new(&settings, users).unwrap();
        let mut ui = Self {
            app: app(state),
            dir,
            seen,
            viewer: String::new(),
            engineer: String::new(),
        };
        ui.viewer = ui.sign_in("vic").await;
        ui.engineer = ui.sign_in("eng").await;
        ui
    }

    async fn sign_in(&self, user: &str) -> String {
        let body = json!({"user": user, "password": PASSWORD}).to_string();
        let request = request("/api/login", "", Some(body), &[]);
        let app = TowerToHyperService::new(self.app.clone());
        let response = app.call(request).await.unwrap();
        let cookie = response.headers()["set-cookie"].to_str().unwrap();
        cookie.split(';').next().unwrap().to_owned()
    }

    /// `(status, answer)`. `drop_headers` leaves out headers that a page sends.
    async fn send(
        &self,
        path: &str,
        cookie: &str,
        body: Option<String>,
        drop_headers: &[&str],
    ) -> (u16, Value) {
        self.call(request(path, cookie, body, drop_headers)).await
    }

    /// As `send`, with a body of this content type.
    async fn raw(&self, path: &str, cookie: &str, kind: &str, body: String) -> (u16, Value) {
        let mut request = request(path, cookie, Some(body), &[]);
        let headers = request.headers_mut();
        headers.insert("content-type", kind.parse().unwrap());
        self.call(request).await
    }

    async fn call(&self, request: Request<Body>) -> (u16, Value) {
        let app = TowerToHyperService::new(self.app.clone());
        let response = app.call(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), 32 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    #[track_caller]
    fn post(&self, path: &str, body: &Value) -> impl Future<Output = (u16, Value)> {
        self.send(path, &self.engineer, Some(body.to_string()), &[])
    }
}

fn request(path: &str, cookie: &str, body: Option<String>, drop_headers: &[&str]) -> Request<Body> {
    let mut builder = match body {
        Some(_) => Request::post(path),
        None => Request::get(path),
    }
    .header("host", "gw");
    for (name, value) in [
        ("origin", "https://gw"),
        ("content-type", "application/json"),
        ("x-heptgon-active", "1"),
        ("cookie", cookie),
    ] {
        if !drop_headers.contains(&name) {
            builder = builder.header(name, value);
        }
    }
    let peer: SocketAddr = "10.0.0.7:5000".parse().unwrap();
    builder
        .extension(ConnectInfo(peer))
        .body(body.map_or_else(Body::empty, Body::from))
        .unwrap()
}

/// Every file below `dir` with its content.
fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut all = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            all.extend(files(&path));
        } else {
            all.push((path.display().to_string(), std::fs::read(&path).unwrap()));
        }
    }
    all.sort();
    all
}

fn routes() -> [(&'static str, Option<String>); 6] {
    let change = json!({"text": TEXT, "change": {"op": "remove", "kind": "sink", "id": "j"}});
    [
        ("/api/config/schema", None),
        ("/api/config/items", Some(json!({"text": TEXT}).to_string())),
        ("/api/config/change", Some(change.to_string())),
        (
            "/api/config/csv",
            Some(json!({"csv": "path,address,type\na,b,bool\n"}).to_string()),
        ),
        (
            "/api/config/tia",
            Some(json!({"kind": "sdf", "data": "Ik1vdG9yIiwiJU0wLjAiLCJCb29sIg=="}).to_string()),
        ),
        (
            "/api/config/script",
            Some(json!({"code": "a", "inputs": {"a": 1}}).to_string()),
        ),
    ]
}

#[tokio::test]
async fn only_an_engineer_over_tls_who_is_active_gets_in() {
    let ui = Ui::new(true).await;
    for (path, body) in routes() {
        let refused = async |cookie: &str, drop: &[&str], status: u16, code: &str| {
            let (got, answer) = ui.send(path, cookie, body.clone(), drop).await;
            assert_eq!((got, &answer["code"]), (status, &json!(code)), "{path}");
        };
        refused(&ui.viewer, &[], 403, "forbidden").await;
        refused("", &[], 401, "signed_out").await;
        refused(&ui.engineer, &["x-heptgon-active"], 403, "not_active").await;
        if body.is_some() {
            refused(&ui.engineer, &["origin"], 403, "bad_origin").await;
        }
        let (status, answer) = ui.send(path, &ui.engineer, body, &[]).await;
        assert_eq!(status, 200, "{path}: {answer}");
    }

    let ui = Ui::new(false).await;
    for (path, body) in routes() {
        let mut request = request(path, &ui.engineer, body, &["origin"]);
        request
            .headers_mut()
            .insert("origin", "http://gw".parse().unwrap());
        let app = TowerToHyperService::new(ui.app.clone());
        let response = app.call(request).await.unwrap();
        assert_eq!(response.status(), 403, "{path}");
    }
}

#[tokio::test]
async fn the_answers() {
    let ui = Ui::new(true).await;
    let before = files(ui.dir.path());

    let (_, schema) = ui.send("/api/config/schema", &ui.engineer, None, &[]).await;
    assert!(schema["properties"]["connections"].is_object(), "{schema}");

    let (status, answer) = ui.post("/api/config/items", &json!({"text": TEXT})).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(
        answer,
        json!({
            "connections": [{"id": "a", "editable": true, "value": {
                "id": "a", "connector": "sim", "asset": "l/a",
                "password": "PLAINSECRET", "factor": "5.0"}}],
            "sinks": [{"id": "j", "editable": true, "value": {"id": "j", "type": "mqtt-json"}}],
            "templates": ["t"],
        })
    );

    let change = |change: Value| json!({"text": TEXT, "change": change});
    let value = answer["connections"][0]["value"].clone();
    let same = json!({"op": "replace", "kind": "connection", "id": "a", "value": value});
    let (status, answer) = ui.post("/api/config/change", &change(same)).await;
    assert_eq!((status, answer), (200, json!({ "text": TEXT })));
    let add = json!({"op": "add", "kind": "sink", "value": {"id": "k", "type": "mqtt-json"}});
    let (status, answer) = ui.post("/api/config/change", &change(add)).await;
    assert_eq!(status, 200, "{answer}");
    let text = answer["text"].as_str().unwrap();
    assert!(
        text.contains("# KEEPMARKER") && text.contains("id: k"),
        "{text}"
    );

    let csv = json!({"csv": "path,address,type,bit\na,b,bool,3\n"});
    let (status, answer) = ui.post("/api/config/csv", &csv).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(
        answer,
        json!({"points": [{"path": "a", "address": "b", "type": "bool", "bit": 3}]})
    );

    assert_eq!(files(ui.dir.path()), before);
    assert_eq!(*ui.seen.lock().unwrap(), [""; 0]);
    assert_not_logged();
}

#[tokio::test]
async fn the_errors() {
    let ui = Ui::new(true).await;
    let fails = async |path: &str, body: Value, status: u16, code: &str| {
        let (got, answer) = ui.post(path, &body).await;
        assert_eq!(
            (got, &answer["code"]),
            (status, &json!(code)),
            "{path} {code}: {answer}"
        );
        answer
    };
    let change = |text: &str, change: Value| json!({"text": text, "change": change});
    let remove = |id: &str| json!({"op": "remove", "kind": "connection", "id": id});
    let path = "/api/config/change";

    let bad = "PLAINSECRET: 1\nb: [\n";
    let answer = fails(
        "/api/config/items",
        json!({ "text": bad }),
        422,
        "unparsable",
    )
    .await;
    assert!(answer["line"].is_u64() && answer["message"].is_string());
    fails(path, change(bad, remove("a")), 422, "unparsable").await;
    fails(path, change(TEXT, remove("z")), 404, "no_item").await;
    let add = json!({"op": "add", "kind": "connection", "value": {"id": "a"}});
    fails(path, change(TEXT, add), 422, "duplicate_id").await;
    let flow = "connections: [{id: a}]\n";
    fails(path, change(flow, remove("a")), 422, "flow_style").await;
    let shared = "connections:\n  - id: a\n    asset: &x l/a\n  - id: b\n    asset: *x\n";
    fails(path, change(shared, remove("a")), 422, "would_change_more").await;
    let csv = json!({"csv": "path,address,type\na,b\n"});
    let answer = fails("/api/config/csv", csv, 422, "csv").await;
    assert_eq!(answer["line"], 2);
    let csv = json!({"csv": "path,address\n"});
    let answer = fails("/api/config/csv", csv, 422, "csv").await;
    assert_eq!(answer.get("line"), None);

    let big = json!({"op": "add", "kind": "sink", "value": {"id": "k", "v": "a".repeat(1 << 20)}});
    fails(path, change(TEXT, big), 413, "too_large").await;
    fails(
        path,
        change(TEXT, json!({"op": "swap"})),
        400,
        "bad_request",
    )
    .await;
    let big = "#".repeat(1 << 20) + "#";
    for (path, body) in [
        ("/api/config/items", json!({ "text": big })),
        (path, change(&big, remove("a"))),
        ("/api/config/csv", json!({ "csv": big })),
    ] {
        fails(path, body, 413, "too_large").await;
    }
    // Over the limit of the request body itself.
    let huge = json!({ "text": "a".repeat(7 << 20) });
    fails("/api/config/items", huge, 413, "too_large").await;
    assert_not_logged();
}

/// A script is tried with sample values before it is saved: nothing is written or read.
#[tokio::test]
async fn a_script_is_tried_with_sample_values() {
    let ui = Ui::new(true).await;
    let before = files(ui.dir.path());
    let path = "/api/config/script";
    let total = "state t = 0; t = t + x * dt; t";
    let run = |code: &str| json!({"code": code, "inputs": {"x": 2}, "dt": 3, "runs": 3});
    let (status, answer) = ui.post(path, &run(total)).await;
    assert_eq!((status, answer), (200, json!({"values": [0.0, 6.0, 12.0]})));

    for (code, says) in [("y", "'y' is not known"), ("x / 0", "not a number")] {
        let (status, answer) = ui.post(path, &run(code)).await;
        assert_eq!(
            (status, &answer["code"]),
            (422, &json!("script")),
            "{answer}"
        );
        assert!(
            answer["message"].as_str().unwrap().contains(says),
            "{answer}"
        );
    }
    let many = json!({"code": "1", "inputs": {}, "runs": 101});
    let (status, answer) = ui.post(path, &many).await;
    assert_eq!(status, 422, "{answer}");

    assert_eq!(files(ui.dir.path()), before);
    assert_eq!(*ui.seen.lock().unwrap(), [""; 0]);
}

/// The body of a change is read before its turn and taken apart in it: the answers are those of
/// every other route.
#[tokio::test]
async fn the_bodies_of_a_change() {
    let ui = Ui::new(true).await;
    let path = "/api/config/change";
    let ok = json!({"text": TEXT, "change": {"op": "remove", "kind": "connection", "id": "a"}});
    let ok = ok.to_string();
    for (kind, body, status) in [
        ("application/json", ok.clone(), 200),
        ("text/plain", ok.clone(), 415),
        ("application/json", String::new(), 400),
        ("application/json", "{".into(), 400),
        ("application/json", format!("{ok}x"), 400),
        ("application/json", "[]".into(), 400),
        ("application/json", r#"{"text":"a"}"#.into(), 400),
        (
            "application/json",
            "[".repeat(1000) + &"]".repeat(1000),
            400,
        ),
        ("application/json", "a".repeat(7 << 20), 413),
    ] {
        let (got, answer) = ui.raw(path, &ui.engineer, kind, body.clone()).await;
        assert_eq!(got, status, "{kind} {:.40}: {answer}", body);
        // Who may not is told so, whatever the body is.
        let (got, _) = ui.raw(path, "", kind, body).await;
        assert_eq!(got, 401);
    }
}

/// The log of the binary so far: written to, and without the drafts.
#[track_caller]
fn assert_not_logged() {
    let log = String::from_utf8(LOG.lock().unwrap().clone()).unwrap();
    assert!(log.contains("audit"), "nothing captured");
    assert!(!log.contains("PLAINSECRET") && !log.contains("KEEPMARKER"));
}

#[tokio::test]
async fn a_tia_tag_table_becomes_csv() {
    let ui = Ui::new(true).await;
    // `"Motor","%M0.0","Bool"` in base64.
    let body = json!({"kind": "sdf", "data": "Ik1vdG9yIiwiJU0wLjAiLCJCb29sIg=="});
    let (status, answer) = ui.post("/api/config/tia", &body).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(
        answer["csv"],
        "path,address,type,description\nMotor,M0.0,bool,\"\"\n"
    );
    let (status, _) = ui
        .post("/api/config/tia", &json!({"kind": "db", "data": ""}))
        .await;
    assert_eq!(status, 422);
}
