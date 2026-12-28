//! The first config of an install, from the browser (FR-U07, FR-U09).

#![allow(clippy::unwrap_used, clippy::panic)]

use std::net::SocketAddr;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Request;
use heptgon_config::Config;
use heptgon_ui::server::{AppState, app};
use heptgon_ui::settings::{Settings, TlsFiles};
use heptgon_ui::users::{Role, UserStore};
use hyper::service::Service as _;
use hyper_util::service::TowerToHyperService;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

const PASSWORD: &str = "correct horse battery";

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

/// What the first-run page sends; `MARKER`s must not reach the log.
fn run() -> Value {
    json!({
        "node": {"id": "edge-MARKER", "enterprise": "acme", "site": "jakarta",
                 "hierarchy": ["line", "asset"]},
        "sink": {"id": "json-uns", "type": "mqtt-json", "url": "mqtt://brokerMARKER:1883",
                 "queue": {"overflow": "drop_oldest"}},
        "connection": {"id": "sim01", "connector": "sim", "asset": "line1/demo", "points": [
            {"path": "counter/parts", "address": "counter:step=1", "type": "int32"}]},
    })
}

struct Ui {
    dir: TempDir,
    app: Router,
    viewer: String,
    engineer: String,
}

struct Page {
    status: u16,
    body: Value,
}

impl Page {
    #[track_caller]
    fn is(&self, status: u16, code: &str) {
        assert_eq!(
            (self.status, &self.body["code"]),
            (status, &json!(code)),
            "{}",
            self.body
        );
    }
}

impl Ui {
    async fn new() -> Self {
        Self::with(true).await
    }

    /// The layout that `setup` leaves on an install with no config.
    async fn with(tls: bool) -> Self {
        static ONCE: OnceLock<()> = OnceLock::new();
        ONCE.get_or_init(|| {
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_max_level(tracing::Level::TRACE)
                .with_writer(|| Sink)
                .init();
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        std::fs::create_dir(path.join("managed")).unwrap();
        symlink("managed/heptgon.yaml", path.join("heptgon.yaml")).unwrap();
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
            // No daemon runs before the first config.
            api: "127.0.0.1:9".parse().unwrap(),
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

    async fn send(&self, request: Request<Body>) -> Page {
        let app = TowerToHyperService::new(self.app.clone());
        let response = app.call(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), 32 << 20)
            .await
            .unwrap();
        Page {
            status,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    async fn get(&self, path: &str) -> Page {
        self.send(request(path, &self.engineer, None, &[])).await
    }

    async fn first_run(&self, run: &Value) -> Page {
        let body = Some(run.to_string());
        self.send(request("/api/first-run", &self.engineer, body, &[]))
            .await
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("managed/heptgon.yaml")
    }

    fn names(&self) -> usize {
        std::fs::read_dir(self.dir.path().join("managed"))
            .unwrap()
            .count()
    }

    async fn audited(&self, user: &str, result: &str) {
        let page = self.get("/api/audit").await;
        let events = page.body["events"].as_array().unwrap();
        assert!(
            events
                .iter()
                .any(|e| e["target"] == user && e["kind"] == "first-run" && e["state"] == result),
            "{user} {result}: {events:?}"
        );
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

#[tokio::test]
async fn the_first_file_is_written_once() {
    let ui = Ui::new().await;
    let page = ui.get("/api/config/file").await;
    assert_eq!(page.body["reason"], "empty", "{}", page.body);
    assert_eq!(
        (
            &page.body["managed"],
            &page.body["writable"],
            &page.body["text"]
        ),
        (&json!(true), &json!(false), &Value::Null)
    );

    let page = ui.first_run(&run()).await;
    assert_eq!(page.status, 200, "{}", page.body);
    let text = std::fs::read_to_string(ui.file()).unwrap();
    let sha: String = Sha256::digest(&text)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(page.body, json!({"sha256": sha}));
    let config = Config::parse(&text).unwrap();
    assert_eq!(config.node.id.as_str(), "edge-MARKER");
    assert_eq!(config.node.enterprise.as_str(), "acme");
    assert_eq!(config.node.site.as_str(), "jakarta");
    assert_eq!(config.sinks[0].url.host, "brokerMARKER");
    assert_eq!(config.connections[0].id.as_str(), "sim01");
    // Block lists, which the forms can edit.
    let (connections, sinks, _) = heptgon_config::items(&text).unwrap();
    assert!(connections[0].editable && sinks[0].editable, "{text}");
    let mode = std::fs::metadata(ui.file()).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o640);
    assert_eq!(ui.names(), 1);
    ui.audited("eng", "ok").await;
    assert_eq!(ui.get("/api/config/file").await.body["text"], text);

    let mut other = run();
    other["node"]["id"] = json!("other");
    ui.first_run(&other).await.is(409, "not_empty");
    assert_eq!(std::fs::read_to_string(ui.file()).unwrap(), text);
    ui.audited("eng", "not_empty").await;

    let log = String::from_utf8(LOG.lock().unwrap().clone()).unwrap();
    assert!(!log.contains("MARKER"), "{log}");
}

#[tokio::test]
async fn two_at_once_write_one_file() {
    let ui = Ui::new().await;
    let mut other = run();
    other["node"]["id"] = json!("other");
    let first = run();
    let (a, b) = tokio::join!(ui.first_run(&first), ui.first_run(&other));
    let mut statuses = [a.status, b.status];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 409], "{} {}", a.body, b.body);
    let config = Config::parse(&std::fs::read_to_string(ui.file()).unwrap()).unwrap();
    let winner = if a.status == 200 {
        "edge-MARKER"
    } else {
        "other"
    };
    assert_eq!(config.node.id.as_str(), winner);
    assert_eq!(ui.names(), 1);
}

#[tokio::test]
async fn node_text_arrives_as_typed_or_is_refused() {
    let hostile = [
        "a: b",
        "a #b",
        "{a}",
        "a\"b",
        "a\", api: {bind: \"0.0.0.0:1\"}",
        "a\nsinks: []",
        "a\\",
        "a\u{85}",
        "a\u{2028}",
        "a\u{feff}",
        "a\u{7f}",
        "Gudang Utama é",
        "*a",
        "&a",
        "null",
        "true",
        "007",
        "1.50",
    ];
    // One sign-in for all: each takes a while.
    let ui = Ui::new().await;
    for field in ["id", "enterprise", "site", "hierarchy"] {
        for text in hostile {
            let mut body = run();
            if field == "hierarchy" {
                body["node"][field] = json!([text, "asset"]);
            } else {
                body["node"][field] = json!(text);
            }
            let page = ui.first_run(&body).await;
            if page.status == 200 {
                let written = std::fs::read_to_string(ui.file()).unwrap();
                let value: Value = serde_saphyr::from_str(&written).unwrap();
                assert_eq!(value["node"], body["node"], "{text:?}");
                std::fs::remove_file(ui.file()).unwrap();
            } else {
                page.is(422, "invalid");
                assert!(!ui.file().exists(), "{field} {text:?}");
            }
        }
    }
}

#[tokio::test]
async fn a_config_that_is_not_valid_writes_nothing() {
    let ui = Ui::new().await;
    let mut body = run();
    body["node"]["id"] = json!("a b");
    let page = ui.first_run(&body).await;
    page.is(422, "invalid");
    assert_eq!(
        page.body["diagnostics"][0]["path"], "node.id",
        "{}",
        page.body
    );
    for wrong in [json!(null), json!("x"), json!([]), json!({"id": "s"})] {
        for part in ["sink", "connection"] {
            let mut body = run();
            body[part] = wrong.clone();
            ui.first_run(&body).await.is(422, "invalid");
        }
    }
    let mut body = run();
    body["api"] = json!({});
    ui.first_run(&body).await.is(400, "bad_request");
    assert_eq!(ui.names(), 0);
    ui.audited("eng", "invalid").await;
}

#[tokio::test]
async fn no_secret_reference_is_accepted() {
    let ui = Ui::new().await;
    let stored = "${file:/var/lib/heptgon/secrets/pw}";
    for reference in ["${env:X}", "${file:/etc/shadow}", stored] {
        for (part, field) in [("sink", "password"), ("connection", "id"), ("node", "site")] {
            let mut body = run();
            body["sink"]["username"] = json!("u");
            body[part][field] = json!(reference);
            let page = ui.first_run(&body).await;
            page.is(422, "new_secret_reference");
            assert_eq!(page.body["references"], json!([reference]));
        }
    }
    assert_eq!(ui.names(), 0);
    ui.audited("eng", "new_secret_reference").await;
}

#[tokio::test]
async fn a_file_that_is_there_is_not_replaced() {
    // Written by hand while the page is open, also when it is empty.
    for text in ["", "by hand"] {
        let ui = Ui::new().await;
        std::fs::write(ui.file(), text).unwrap();
        ui.first_run(&run()).await.is(409, "not_empty");
        assert_eq!(std::fs::read_to_string(ui.file()).unwrap(), text);
    }
    // A second link is neither followed nor replaced.
    let ui = Ui::new().await;
    let elsewhere = ui.dir.path().join("elsewhere");
    symlink(&elsewhere, ui.file()).unwrap();
    ui.first_run(&run()).await.is(409, "not_empty");
    assert_eq!(std::fs::read_link(ui.file()).unwrap(), elsewhere);
    assert!(!elsewhere.exists());
    // No link of `setup`.
    let ui = Ui::new().await;
    std::fs::remove_file(ui.dir.path().join("heptgon.yaml")).unwrap();
    ui.first_run(&run()).await.is(409, "not_empty");
    assert_eq!(ui.names(), 0);
}

#[tokio::test]
async fn only_an_engineer_over_tls_who_is_active_gets_in() {
    let ui = Ui::new().await;
    let body = Some(run().to_string());
    let path = "/api/first-run";
    let send = |cookie: &str, drop: &[&str]| ui.send(request(path, cookie, body.clone(), drop));
    send(&ui.viewer, &[]).await.is(403, "forbidden");
    send("", &[]).await.is(401, "signed_out");
    send(&ui.engineer, &["x-heptgon-active"])
        .await
        .is(403, "not_active");
    send(&ui.engineer, &["origin"]).await.is(403, "bad_origin");
    assert_eq!(ui.names(), 0);
    ui.audited("vic", "forbidden").await;
    ui.audited("eng", "not_active").await;

    let ui = Ui::with(false).await;
    let request = request(path, &ui.engineer, body, &["origin"]);
    let (mut parts, body) = request.into_parts();
    parts.headers.insert("origin", "http://gw".parse().unwrap());
    ui.send(Request::from_parts(parts, body))
        .await
        .is(403, "tls_required");
    assert_eq!(ui.names(), 0);
}

#[tokio::test]
async fn every_connector_that_the_page_offers_can_be_the_first_one() {
    // What the page can fill: the block without its secret fields, then one point.
    let blocks = [
        ("sim", json!(null)),
        (
            "modbus",
            json!({"host": "plc", "transport": "tcp", "byte_order": "big", "word_order": "big", "address_base": 0}),
        ),
        ("mqtt", json!({"url": "mqtt://other:1883"})),
        ("opcua", json!({"endpoint": "opc.tcp://plc:4840"})),
        ("s7", json!({"host": "plc"})),
        ("slmp", json!({"host": "plc", "port": 5007})),
        ("fins", json!({"host": "plc"})),
        ("eip", json!({"host": "plc"})),
        (
            "ads",
            json!({"host": "plc", "target_net_id": "5.12.34.56.1.1"}),
        ),
        ("iec104", json!({"host": "plc", "common_address": 1})),
        ("bacnet", json!({"host": "plc"})),
        (
            "dnp3",
            json!({"host": "plc", "outstation_address": 1, "master_address": 2}),
        ),
        ("mtconnect", json!({"host": "plc"})),
        ("mbus", json!({"host": "plc", "port": 10001})),
    ];
    for (connector, block) in blocks {
        let ui = Ui::new().await;
        let mut run = run();
        run["connection"] = json!({
            "id": "c1", "connector": connector, "asset": "line1/demo",
            "interval_ms": 1000, "timeout_ms": 5000, "max_inflight": 1, "max_batch": 100,
            "points": [{"path": "p", "address": "a/b", "type": "int32"}],
        });
        if !block.is_null() {
            run["connection"][connector] = block;
        }
        let page = ui.first_run(&run).await;
        assert_eq!(page.status, 200, "{connector}: {}", page.body);
    }
}
