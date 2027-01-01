//! Check and apply a config from the browser (FR-U05, FR-U02, FR-U09).

#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::net::SocketAddr;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, State};
use axum::http::{Method, Request, StatusCode, Uri};
use axum::response::IntoResponse;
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
/// On disk. No part of it may reach the log.
const OLD: &str = "# OLDMARKER\npassword: ${env:KEPT_SECRET}\n";
const NEW: &str = "# NEWMARKER\npassword: ${env:KEPT_SECRET}\n";
/// The daemon's secret store, which holds `pw`.
const STORE: &str = "/var/lib/heptgon/secrets";

/// The daemon: what it was asked, and what it answers.
#[derive(Default)]
struct Daemon {
    seen: Mutex<Vec<(String, String)>>,
    check: Mutex<Option<Value>>,
    /// Taken from the front; then every reload is applied.
    reloads: Mutex<Vec<(u16, Value)>>,
    /// The file that a reload reads.
    file: OnceLock<PathBuf>,
    /// Closed means that a reload waits.
    gate: OnceLock<Semaphore>,
    /// What a test read or a browse answers.
    draft: Mutex<Option<(u16, Value)>>,
}

impl Daemon {
    fn requests(&self) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        seen.iter().map(|(path, _)| path.clone()).collect()
    }
    fn hold(&self) {
        self.gate.set(Semaphore::new(0)).unwrap();
    }
    fn release(&self) {
        self.gate.get().unwrap().add_permits(100);
    }
}

fn unchanged() -> Value {
    json!({"diagnostics": [], "refused": null, "added": [], "removed": [], "restarted": [],
           "unchanged": ["a"]})
}

fn applied() -> Value {
    json!({"result": "applied", "added": [], "removed": [], "restarted": ["a"], "unchanged": []})
}

async fn answer(
    State(daemon): State<Arc<Daemon>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> impl IntoResponse {
    let path = uri.path().to_owned();
    let text = String::from_utf8(body.to_vec()).unwrap();
    daemon.seen.lock().unwrap().push((path.clone(), text));
    let (status, body) = if method == Method::PUT {
        return (StatusCode::NO_CONTENT, String::new());
    } else if path == "/v1/secrets" {
        (200, json!({"dir": STORE, "names": ["pw"]}))
    } else if path == "/v1/config/check" {
        let check = daemon.check.lock().unwrap().clone();
        (200, check.unwrap_or_else(unchanged))
    } else {
        if let Some(gate) = daemon.gate.get() {
            drop(gate.acquire().await.unwrap());
        }
        if path != "/v1/reload" {
            let draft = daemon.draft.lock().unwrap().clone();
            let (status, body) = draft.unwrap_or_else(|| (200, json!({"connection": "a"})));
            return (StatusCode::from_u16(status).unwrap(), body.to_string());
        }
        let mut reloads = daemon.reloads.lock().unwrap();
        let (status, mut body) = if reloads.is_empty() {
            (200, applied())
        } else {
            reloads.remove(0)
        };
        if body.is_object() && status == 200 && body["config_sha256_after"].is_null() {
            let read = std::fs::read(daemon.file.get().unwrap()).unwrap();
            let sha: String = Sha256::digest(read)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            body["config_sha256_after"] = json!(sha);
        }
        (status, body)
    };
    (StatusCode::from_u16(status).unwrap(), body.to_string())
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

fn log() -> String {
    String::from_utf8(LOG.lock().unwrap().clone()).unwrap()
}

struct Ui {
    dir: TempDir,
    state: AppState,
    app: Router,
    daemon: Arc<Daemon>,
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
        Self::with(true, true).await
    }

    async fn with(tls: bool, daemon_runs: bool) -> Self {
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
        if daemon_runs {
            let router = Router::new()
                .fallback(answer)
                .with_state(Arc::clone(&daemon));
            tokio::spawn(async {
                axum::serve(listener, support::proving("0123token", router)).await
            });
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        daemon.file.set(path.join("managed/heptgon.yaml")).unwrap();
        std::fs::create_dir(path.join("managed")).unwrap();
        std::fs::write(path.join("managed/heptgon.yaml"), OLD).unwrap();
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
            app: app(state.clone()),
            state,
            dir,
            daemon,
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

    /// `drop_headers` leaves out headers that a page sends.
    async fn send(
        &self,
        path: &str,
        cookie: &str,
        body: Option<String>,
        drop_headers: &[&str],
    ) -> Page {
        send(self.app.clone(), request(path, cookie, body, drop_headers)).await
    }

    async fn get(&self, path: &str) -> Page {
        self.send(path, &self.engineer, None, &[]).await
    }

    async fn check(&self, text: &str) -> Page {
        let body = json!({ "text": text }).to_string();
        self.send("/api/config/check", &self.engineer, Some(body), &[])
            .await
    }

    async fn base(&self) -> String {
        let page = self.get("/api/config/file").await;
        page.body["sha256"].as_str().unwrap().to_owned()
    }

    async fn apply_from(&self, base: &str, text: &str) -> Page {
        let body = apply_body(base, text);
        self.send("/api/config/apply", &self.engineer, Some(body), &[])
            .await
    }

    async fn apply(&self, text: &str) -> Page {
        let base = self.base().await;
        self.daemon.seen.lock().unwrap().clear();
        self.apply_from(&base, text).await
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("managed/heptgon.yaml")
    }

    fn on_disk(&self) -> String {
        std::fs::read_to_string(self.file()).unwrap()
    }

    /// `(actor, action, result)`.
    async fn audit(&self) -> Vec<(String, String, String)> {
        let page = self.get("/api/audit").await;
        let text = |v: &Value| v.as_str().unwrap().to_owned();
        let events = page.body["events"].as_array().unwrap();
        events
            .iter()
            .map(|e| (text(&e["target"]), text(&e["kind"]), text(&e["state"])))
            .filter(|(_, action, _)| action.starts_with("config-") || action.starts_with("secret-"))
            .collect()
    }

    async fn audited(&self, action: &str, result: &str) {
        let audit = self.audit().await;
        let wanted = ("eng".to_owned(), action.to_owned(), result.to_owned());
        assert!(audit.contains(&wanted), "{wanted:?} not in {audit:?}");
    }
}

fn apply_body(base: &str, text: &str) -> String {
    json!({"base_sha256": base, "text": text, "note": "NOTEMARKER"}).to_string()
}

fn request(path: &str, cookie: &str, body: Option<String>, drop_headers: &[&str]) -> Request<Body> {
    let mut builder = match body {
        Some(_) if path.starts_with("/api/secrets/") => Request::put(path),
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

async fn send(app: Router, request: Request<Body>) -> Page {
    let response = TowerToHyperService::new(app).call(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 32 << 20)
        .await
        .unwrap();
    Page {
        status,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

const READS: [&str; 3] = [
    "/api/config/file",
    "/api/config/versions",
    "/api/config/versions/1",
];
const WRITES: [&str; 2] = ["/api/config/check", "/api/config/apply"];

/// Every route of the group with the request it takes.
fn routes(base: &str) -> Vec<(&'static str, Option<String>)> {
    let reads = READS.map(|path| (path, None));
    let writes = WRITES.map(|path| (path, Some(apply_body(base, NEW))));
    let more = [
        ("/api/config/test-read", Some(draft_body(NEW))),
        ("/api/config/browse", Some(draft_body(NEW))),
        ("/api/secrets", None),
        ("/api/secrets/pw", Some(json!({"value": "x"}).to_string())),
    ];
    reads.into_iter().chain(writes).chain(more).collect()
}

#[tokio::test]
async fn only_an_engineer_over_tls_who_is_active_gets_in() {
    let ui = Ui::new().await;
    for (path, body) in routes("x") {
        let viewer = ui.send(path, &ui.viewer, body.clone(), &[]).await;
        viewer.is(403, "forbidden");
        ui.send(path, "", body.clone(), &[])
            .await
            .is(401, "signed_out");
        ui.send(path, &ui.engineer, body.clone(), &["x-heptgon-active"])
            .await
            .is(403, "not_active");
        if body.is_some() {
            ui.send(path, &ui.engineer, body, &["origin"])
                .await
                .is(403, "bad_origin");
        }
    }
    assert_eq!(ui.on_disk(), OLD);
    assert_eq!(ui.daemon.requests(), [""; 0]);
    let audit = ui.audit().await;
    assert!(
        audit
            .iter()
            .any(|a| a == &("vic".into(), "config-apply".into(), "forbidden".into()))
    );
    ui.audited("config-apply", "not_active").await;

    let ui = Ui::with(false, true).await;
    for (path, body) in routes("x") {
        let request = request(path, &ui.engineer, body, &["origin"]);
        let (mut parts, body) = request.into_parts();
        parts.headers.insert("origin", "http://gw".parse().unwrap());
        // The cookie name has no prefix without TLS.
        let page = send(ui.app.clone(), Request::from_parts(parts, body)).await;
        page.is(403, "tls_required");
    }
    assert_eq!(ui.on_disk(), OLD);
    assert_eq!(ui.daemon.requests(), [""; 0]);
}

#[tokio::test]
async fn the_file_its_versions_and_an_apply() {
    let ui = Ui::new().await;
    let page = ui.get("/api/config/file").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(page.body["text"], OLD);
    assert_eq!(
        (
            &page.body["managed"],
            &page.body["writable"],
            &page.body["reason"]
        ),
        (&json!(true), &json!(true), &Value::Null)
    );
    assert_eq!(
        page.body["running"],
        json!({"state": "same", "check": null})
    );
    let base = ui.base().await;
    ui.daemon.seen.lock().unwrap().clear();

    let page = ui.apply_from(&base, NEW).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(page.body["result"]["result"], "applied");
    assert_eq!(
        (&page.body["version"]["user"], &page.body["version"]["note"]),
        (&json!("eng"), &json!("NOTEMARKER"))
    );
    assert_eq!(ui.on_disk(), NEW);
    assert_eq!(ui.daemon.requests(), ["/v1/config/check", "/v1/reload"]);
    assert_eq!(ui.daemon.seen.lock().unwrap()[0].1, NEW);
    ui.audited("config-apply", "ok").await;

    // The base is stale now: nothing is asked or written.
    ui.daemon.seen.lock().unwrap().clear();
    ui.apply_from(&base, OLD).await.is(409, "changed");
    assert_eq!(ui.on_disk(), NEW);
    assert_eq!(ui.daemon.requests(), [""; 0]);
    ui.audited("config-apply", "changed").await;

    let page = ui.get("/api/config/versions").await;
    let versions = page.body["versions"].as_array().unwrap();
    let current: Vec<_> = versions.iter().map(|v| v["current"].clone()).collect();
    assert_eq!(current, [json!(true), json!(false)], "{}", page.body);
    let page = ui.get("/api/config/versions/1").await;
    assert_eq!(page.body, json!({"id": 1, "text": OLD}));
    ui.get("/api/config/versions/9").await.is(404, "not_found");
    ui.get("/api/config/versions/x").await.is(404, "not_found");

    for secret in [
        "OLDMARKER",
        "NEWMARKER",
        "NOTEMARKER",
        "KEPT_SECRET",
        "0123token",
    ] {
        assert!(!log().contains(secret), "{secret} is in the log");
    }
    assert!(log().contains("action=config-apply"), "{}", log());
}

/// Only somebody with the file on the gateway says that it runs scripts.
#[tokio::test]
async fn the_web_page_cannot_turn_scripts_on() {
    let ui = Ui::new().await;
    for text in [
        "node: { allow_scripts: true }",
        "a: &n { allow_scripts: true }\nnode: { <<: *n }",
    ] {
        for page in [ui.check(text).await, ui.apply(text).await] {
            page.is(422, "scripts_admin");
        }
        assert_eq!(ui.drafts_sent(), [""; 0], "{text}");
        assert_eq!(ui.on_disk(), OLD);
    }
    ui.audited("config-apply", "scripts_admin").await;

    // Once it is in the file, a draft keeps it.
    std::fs::write(ui.file(), "node: { allow_scripts: true }").unwrap();
    let page = ui.check("node: { allow_scripts: true }\na: 2").await;
    assert_eq!(page.status, 200, "{}", page.body);
}

#[tokio::test]
async fn the_catalogue_of_what_the_file_publishes() {
    let ui = Ui::new().await;
    std::fs::write(ui.file(), config("c", "sim", "", "counter")).unwrap();
    let page = ui.get("/api/catalogue?format=csv").await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(page.body["name"], "uns-catalogue.csv");
    assert!(
        page.body["text"].as_str().unwrap().contains("/data/"),
        "{}",
        page.body
    );
    let page = ui.get("/api/catalogue?format=asyncapi").await;
    assert_eq!(page.body["name"], "uns-asyncapi.json");
    ui.get("/api/catalogue?format=xml")
        .await
        .is(400, "bad_request");
    std::fs::write(ui.file(), "a: [").unwrap();
    ui.get("/api/catalogue?format=csv")
        .await
        .is(422, "file_unparsable");
}

#[tokio::test]
async fn a_new_secret_reference_never_reaches_the_daemon() {
    let ui = Ui::new().await;
    for text in [
        "password: ${file:/etc/shadow}",
        "password: \"\\x24{file:/etc/shadow}\"",
        "a: &s ${file:/etc/shadow}\npassword: *s",
        "password: !!binary JHtmaWxlOi9ldGMvc2hhZG93fQ==",
        "base: &m {password: '${file:/etc/shadow}'}\nsink: {<<: *m}",
    ] {
        for page in [ui.check(text).await, ui.apply(text).await] {
            page.is(422, "new_secret_reference");
            assert_eq!(page.body["references"], json!(["${file:/etc/shadow}"]));
        }
        assert_eq!(ui.drafts_sent(), [""; 0], "{text}");
        assert_eq!(ui.on_disk(), OLD);
    }
    ui.audited("config-apply", "new_secret_reference").await;
    ui.audited("config-check", "new_secret_reference").await;
    assert!(!log().contains("shadow"));

    // A draft that cannot be read is reported by line and goes nowhere.
    let page = ui.check("a: 1\nb: [").await;
    assert_eq!(page.status, 200);
    assert!(
        page.body["diagnostics"][0]["line"].is_u64(),
        "{}",
        page.body
    );
    ui.apply("a: [").await.is(422, "invalid");
    assert_eq!(ui.drafts_sent(), [""; 0]);

    // So does any draft while the file on disk cannot be read.
    std::fs::write(ui.file(), "a: [").unwrap();
    ui.check(NEW).await.is(422, "file_unparsable");
    ui.apply(NEW).await.is(422, "file_unparsable");
    assert_eq!(ui.drafts_sent(), [""; 0]);
    assert_eq!(ui.on_disk(), "a: [");
}

#[tokio::test]
async fn a_broken_hand_edit_is_named_as_a_difference_with_its_line() {
    let ui = Ui::new().await;
    std::fs::write(ui.file(), "a: 1\nb: [").unwrap();
    let page = ui.get("/api/config/file").await;
    assert_eq!(page.body["running"]["state"], "differs", "{}", page.body);
    let problem = &page.body["running"]["check"]["diagnostics"][0];
    assert!(problem["line"].is_u64(), "{}", page.body);
    // Nothing of it goes to the daemon.
    assert_eq!(ui.daemon.requests(), [""; 0]);
}

#[tokio::test]
async fn what_the_daemon_would_refuse_is_not_written() {
    let ui = Ui::new().await;
    let mut check = unchanged();
    check["refused"] = json!("node.site cannot change");
    check["restart_only"] = json!(false);
    *ui.daemon.check.lock().unwrap() = Some(check.clone());
    let page = ui.check(NEW).await;
    assert_eq!((page.status, &page.body), (200, &check));
    let page = ui.apply(NEW).await;
    page.is(422, "invalid");
    assert_eq!(page.body["check"], check);
    assert_eq!(ui.daemon.requests(), ["/v1/config/check"]);
    assert_eq!(ui.on_disk(), OLD);
    ui.audited("config-apply", "invalid").await;

    // The start check, and the same in the answer for the file.
    ui.state.report_running().await;
    let page = ui.get("/api/config/file").await;
    assert_eq!(
        page.body["running"],
        json!({"state": "differs", "check": check})
    );
    assert!(log().contains("differs from the running one"), "{}", log());
}

#[tokio::test]
async fn a_change_that_waits_for_a_restart_is_written_and_not_reloaded() {
    let ui = Ui::new().await;
    let mut check = unchanged();
    check["refused"] = json!("node.site cannot change");
    check["restart_only"] = json!(true);
    *ui.daemon.check.lock().unwrap() = Some(check);
    let page = ui.apply(NEW).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(page.body["restart_needed"], true);
    assert_eq!(page.body["result"], json!(null));
    assert_eq!(ui.daemon.requests(), ["/v1/config/check"]);
    assert_eq!(ui.on_disk(), NEW);
    ui.audited("config-apply", "ok").await;
}

#[tokio::test]
async fn a_refused_reload_puts_the_old_file_back() {
    let ui = Ui::new().await;
    *ui.daemon.reloads.lock().unwrap() = vec![(
        422,
        json!({"error": "REASON", "code": "reload_invalid",
               "diagnostics": [{"path": "a", "line": 2, "column": 1, "message": "m"}]}),
    )];
    let page = ui.apply(NEW).await;
    page.is(422, "reload_failed");
    assert_eq!(page.body["reason"], "REASON");
    assert_eq!(page.body["diagnostics"][0]["line"], 2);
    assert_eq!(
        (&page.body["restored"], &page.body["reloaded"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(ui.on_disk(), OLD);
    assert_eq!(
        ui.daemon.requests(),
        ["/v1/config/check", "/v1/reload", "/v1/reload"]
    );
    ui.audited("config-apply", "reload_failed").await;
    ui.audited("config-restore", "ok").await;
    // Both texts are kept.
    let page = ui.get("/api/config/versions").await;
    assert_eq!(page.body["versions"].as_array().unwrap().len(), 3);

    // The daemon fails half way: its message is still shown, and nobody knows what runs.
    *ui.daemon.reloads.lock().unwrap() = vec![(
        500,
        json!({"error": "sink did not start", "code": "internal"}),
    )];
    let page = ui.apply(NEW).await;
    page.is(422, "reload_failed");
    assert_eq!(page.body["reason"], "sink did not start");
    assert_eq!(
        (
            &page.body["restored"],
            &page.body["reloaded"],
            &page.body["restart_needed"]
        ),
        (&json!(true), &json!(false), &json!(true))
    );
    assert_eq!(ui.on_disk(), OLD);

    // The daemon undid all of it itself: the second reload counts, and no restart is needed.
    *ui.daemon.reloads.lock().unwrap() = vec![(
        500,
        json!({"error": "sink did not start; nothing was changed", "code": "reload_undone"}),
    )];
    let page = ui.apply(NEW).await;
    page.is(422, "reload_failed");
    assert_eq!(
        (
            &page.body["restored"],
            &page.body["reloaded"],
            &page.body["restart_needed"]
        ),
        (&json!(true), &json!(true), &json!(false))
    );
    assert_eq!(ui.on_disk(), OLD);

    // Another reload runs: it is waited for.
    *ui.daemon.reloads.lock().unwrap() =
        vec![(409, json!({"error": "busy", "code": "reload_busy"}))];
    assert_eq!(ui.apply(NEW).await.status, 200);
    assert_eq!(ui.on_disk(), NEW);
}

#[tokio::test]
async fn a_daemon_that_does_not_answer_leaves_the_old_file() {
    // It is down from the start: the check fails and nothing is written.
    let ui = Ui::with(true, false).await;
    ui.state.report_running().await;
    let page = ui.get("/api/config/file").await;
    assert_eq!(
        page.body["running"],
        json!({"state": "unknown", "check": null})
    );
    ui.apply(NEW).await.is(502, "daemon_unreachable");
    assert_eq!(ui.on_disk(), OLD);
    ui.audited("config-apply", "daemon_unreachable").await;

    // It takes the check and then goes away.
    let ui = Ui::new().await;
    *ui.daemon.reloads.lock().unwrap() = vec![(200, json!("junk")), (200, json!("junk"))];
    let page = ui.apply(NEW).await;
    page.is(422, "reload_failed");
    assert_eq!(page.body["reason"], "the daemon sent an invalid answer");
    assert_eq!(
        (&page.body["restored"], &page.body["reloaded"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(ui.on_disk(), OLD);
}

#[tokio::test]
async fn a_hand_edit_during_the_reload_is_not_overwritten() {
    let ui = Ui::new().await;
    ui.daemon.hold();
    *ui.daemon.reloads.lock().unwrap() =
        vec![(422, json!({"error": "no", "code": "reload_invalid"}))];
    let base = ui.base().await;
    let apply = ui.apply_from(&base, NEW);
    let edit = async {
        while !ui.daemon.requests().contains(&"/v1/reload".to_owned()) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        std::fs::write(ui.file(), "by: hand").unwrap();
        ui.daemon.release();
    };
    let (page, ()) = tokio::join!(apply, edit);
    page.is(500, "restore_failed");
    assert_eq!(ui.on_disk(), "by: hand");
    ui.audited("config-restore", "failed").await;
}

#[tokio::test]
async fn an_apply_counts_only_if_the_daemon_read_that_text() {
    // It reads another file.
    let ui = Ui::new().await;
    let mut other = applied();
    other["config_sha256_after"] = json!("0".repeat(64));
    *ui.daemon.reloads.lock().unwrap() = vec![(200, other)];
    let page = ui.apply(NEW).await;
    page.is(409, "not_applied");
    assert_eq!(page.body["restored"], true);
    assert_eq!(ui.on_disk(), OLD);
    ui.audited("config-apply", "not_applied").await;

    // The file is edited by hand just before it is read: the edit stays.
    let ui = Ui::new().await;
    ui.daemon.hold();
    let base = ui.base().await;
    let apply = ui.apply_from(&base, NEW);
    let edit = async {
        while !ui.daemon.requests().contains(&"/v1/reload".to_owned()) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        std::fs::write(ui.file(), "by: hand").unwrap();
        ui.daemon.release();
    };
    let (page, ()) = tokio::join!(apply, edit);
    page.is(409, "not_applied");
    assert_eq!(page.body["restored"], false);
    assert_eq!(ui.on_disk(), "by: hand");
}

/// systemd and compose must not kill an apply before the old file is back.
#[test]
fn the_service_may_take_as_long_as_an_apply() {
    let deploy = concat!(env!("CARGO_MANIFEST_DIR"), "/../../deploy/");
    for (file, key) in [
        ("systemd/heptgon-ui.service", "TimeoutStopSec="),
        ("containers/compose.yaml", "stop_grace_period: "),
    ] {
        let text = std::fs::read_to_string(format!("{deploy}{file}")).unwrap();
        let value = text.lines().find_map(|l| l.trim().strip_prefix(key));
        let seconds: u64 = value
            .and_then(|v| v.strip_suffix('s'))
            .unwrap_or_else(|| panic!("{file} has no {key}"))
            .parse()
            .unwrap();
        // 5 s for open requests come before the wait.
        let needed = heptgon_ui::SETTLE_LIMIT.as_secs() + 5;
        assert!(seconds > needed, "{file}: {seconds} s");
    }
}

#[tokio::test]
async fn one_apply_at_a_time_and_it_finishes_without_its_client() {
    let ui = Ui::new().await;
    ui.daemon.hold();
    *ui.daemon.reloads.lock().unwrap() =
        vec![(422, json!({"error": "no", "code": "reload_invalid"}))];
    let base = ui.base().await;
    let request = request(
        "/api/config/apply",
        &ui.engineer,
        Some(apply_body(&base, NEW)),
        &[],
    );
    let first = tokio::spawn(send(ui.app.clone(), request));
    while !ui.daemon.requests().contains(&"/v1/reload".to_owned()) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    ui.apply_from(&base, NEW).await.is(409, "apply_busy");
    // The client leaves.
    first.abort();
    assert!(first.await.is_err());
    ui.daemon.release();
    ui.state.settle().await;
    assert_eq!(ui.on_disk(), OLD);
    ui.audited("config-restore", "ok").await;
    ui.audited("config-apply", "reload_failed").await;
}

#[tokio::test]
async fn a_file_that_cannot_be_used_is_named() {
    let ui = Ui::new().await;
    let reason = async |ui: &Ui| {
        let page = ui.get("/api/config/file").await;
        assert_eq!(page.status, 200, "{}", page.body);
        assert_eq!(page.body["writable"], false);
        page.body["reason"].as_str().unwrap().to_owned()
    };
    std::fs::write(ui.file(), b"\xff").unwrap();
    assert_eq!(reason(&ui).await, "not_utf8");
    ui.apply_from("x", NEW).await.is(409, "file_unreadable");
    std::fs::write(ui.file(), "#".repeat((1 << 20) + 1)).unwrap();
    assert_eq!(reason(&ui).await, "too_large");
    std::fs::remove_file(ui.file()).unwrap();
    assert_eq!(reason(&ui).await, "empty");
    symlink("nowhere", ui.file()).unwrap();
    assert_eq!(reason(&ui).await, "missing");
    std::fs::remove_file(ui.file()).unwrap();
    // A FIFO has no writer: opening it would wait for ever.
    let made = std::process::Command::new("mkfifo").arg(ui.file()).status();
    assert!(made.unwrap().success());
    assert_eq!(reason(&ui).await, "not_regular");

    // A plain file instead of the link: shown, not written.
    let link = ui.dir.path().join("heptgon.yaml");
    std::fs::remove_file(&link).unwrap();
    std::fs::write(&link, OLD).unwrap();
    assert_eq!(reason(&ui).await, "not_managed");
    let base = ui.base().await;
    ui.apply_from(&base, NEW).await.is(409, "not_managed");

    let long = "n".repeat(501);
    let body = json!({"base_sha256": base, "text": NEW, "note": long}).to_string();
    ui.send("/api/config/apply", &ui.engineer, Some(body), &[])
        .await
        .is(400, "bad_request");
    ui.apply_from(&base, &"#".repeat((1 << 20) + 1))
        .await
        .is(413, "too_large");
}

fn draft_body(text: &str) -> String {
    json!({"text": text, "connection": "a", "points": ["p"]}).to_string()
}

impl Ui {
    /// The calls that carried a draft: all but the question what the store holds.
    fn drafts_sent(&self) -> Vec<String> {
        let mut seen = self.daemon.requests();
        seen.retain(|path| path != "/v1/secrets");
        seen
    }

    async fn post(&self, path: &str, body: String) -> Page {
        self.send(path, &self.engineer, Some(body), &[]).await
    }

    /// Every route that takes a draft.
    async fn everywhere(&self, text: &str) -> [Page; 4] {
        [
            self.check(text).await,
            self.apply(text).await,
            self.post("/api/config/test-read", draft_body(text)).await,
            self.post("/api/config/browse", draft_body(text)).await,
        ]
    }
}

#[tokio::test]
async fn a_reference_that_is_neither_in_the_file_nor_in_the_store_goes_nowhere() {
    let ui = Ui::new().await;
    for reference in [
        "${env:OTHER}",
        "${file:/etc/shadow}",
        "${file:STORE/nope}",
        "${file:STORE/}",
        "${file:STORE//pw}",
        "${file:STORE/./pw}",
        "${file:STORE/pw/}",
        "${file:STORE/../secrets/pw}",
        "${file:STORE/pw/../../api-token}",
        "${file:STORE/pw}}",
        "${file:STORE/pw}${env:OTHER}",
        "${file:STORE/pw}${file:STORE/pw}",
        "${file:STORE2/pw}",
        "${file:STORE/PW}",
        "${file:/var/lib/heptgon//secrets/pw}",
    ] {
        let reference = reference.replace("STORE", STORE);
        for page in ui.everywhere(&format!("password: '{reference}'")).await {
            page.is(422, "new_secret_reference");
            assert_eq!(page.body["references"], json!([reference]));
        }
    }
    // One good reference does not let another through, and it is found however it is written.
    for text in [
        "a: ${file:/var/lib/heptgon/secrets/pw}\nb: ${env:OTHER}",
        "a: \"\\x24{env:OTHER}\"",
        "a: &s ${env:OTHER}\nb: *s",
        "a: !!binary JHtlbnY6T1RIRVJ9",
        "base: &m {password: '${env:OTHER}'}\nsink: {<<: *m}",
        "a: !x ${env:OTHER}",
    ] {
        for page in ui.everywhere(text).await {
            page.is(422, "new_secret_reference");
            assert_eq!(page.body["references"], json!(["${env:OTHER}"]), "{text}");
        }
    }
    for path in ["/api/config/test-read", "/api/config/browse"] {
        let page = ui.post(path, draft_body("a: [")).await;
        page.is(422, "invalid");
        assert!(page.body["check"]["diagnostics"][0]["line"].is_u64());
        let big = "#".repeat(1024 * 1024 + 1);
        ui.post(path, draft_body(&big)).await.is(413, "too_large");
    }
    assert_eq!(ui.drafts_sent(), [""; 0]);
    assert_eq!(ui.on_disk(), OLD);
    ui.audited("config-test-read:a", "new_secret_reference")
        .await;
    ui.audited("config-browse:a", "invalid").await;
}

/// A config whose connection `id` has the settings block `settings` of `connector`.
fn config(id: &str, connector: &str, settings: &str, address: &str) -> String {
    format!(
        "node: {{ id: n, enterprise: e, site: s }}\n\
         sinks: [{{ id: j, type: mqtt-json, url: 'mqtt://b', allow_password_without_tls: true, username: u, password: '${{env:SINK}}', \
         queue: {{ overflow: drop_oldest }} }}]\n\
         connections: [{{ id: {id}, connector: {connector}, asset: a, {settings}\
         points: [{{ path: p, address: '{address}', type: int32 }}] }}]\n"
    )
}

fn mqtt(host: &str, password: &str) -> String {
    format!(
        "mqtt: {{ url: 'mqtt://{host}', allow_password_without_tls: true, username: u, password: '{password}' }}, "
    )
}

fn opcua(host: &str) -> String {
    format!(
        "opcua: {{ endpoint: 'opc.tcp://{host}:4840', security_policy: none, security_mode: none, \
         auth: user, username: u, password: '${{env:KEPT_SECRET}}' }}, "
    )
}

fn snmp(host: &str) -> String {
    format!("snmp: {{ host: {host}, version: v2c, community: '${{env:KEPT_SECRET}}' }}, ")
}

fn http(host: &str) -> String {
    format!("http: {{ url: 'https://{host}/x', username: u, password: '${{env:KEPT_SECRET}}' }}, ")
}

fn sparkplug(host: &str) -> String {
    format!(
        "sparkplug: {{ url: 'mqtt://{host}', allow_password_without_tls: true, username: u, password: '${{env:KEPT_SECRET}}', \
         group_id: g, edge_node_id: x }}, "
    )
}

fn plugin(host: &str) -> String {
    format!(
        "plugin: {{ path: /usr/lib/heptgon/plugins/p, settings: {{ host: {host} }}, \
         secrets: {{ key: '${{env:KEPT_SECRET}}' }} }}, "
    )
}

const DRAFT_PATHS: [&str; 2] = ["/api/config/test-read", "/api/config/browse"];

#[tokio::test]
async fn a_kept_reference_stays_with_its_server_in_a_test() {
    let kept = "${env:KEPT_SECRET}";
    let address = "ns=2;s=x";
    for (connector, here, moved) in [
        ("mqtt", mqtt("plc", kept), mqtt("elsewhere", kept)),
        ("opcua", opcua("plc"), opcua("elsewhere")),
        ("snmp", snmp("plc"), snmp("elsewhere")),
        ("http", http("plc"), http("elsewhere")),
        ("sparkplug", sparkplug("plc"), sparkplug("elsewhere")),
        ("plugin", plugin("plc"), plugin("elsewhere")),
    ] {
        let address = if connector == "snmp" {
            "1.3.6.1"
        } else if connector == "http" {
            "/x"
        } else {
            address
        };
        let ui = Ui::new().await;
        let disk = config("z", connector, &here, address);
        std::fs::write(ui.dir.path().join("managed/heptgon.yaml"), disk).unwrap();

        // The id and the points are free.
        let other = if connector == "snmp" {
            "1.3.6.2"
        } else {
            "ns=2;s=y"
        };
        let text = config("a", connector, &here, other);
        for path in DRAFT_PATHS {
            let page = ui.post(path, draft_body(&text)).await;
            assert_eq!(page.status, 200, "{connector}: {}", page.body);
        }
        ui.daemon.seen.lock().unwrap().clear();

        let text = config("a", connector, &moved, address);
        for path in DRAFT_PATHS {
            let page = ui.post(path, draft_body(&text)).await;
            page.is(422, "new_secret_reference");
            assert_eq!(page.body["references"], json!([kept]), "{connector}");
        }
        assert_eq!(ui.drafts_sent(), [""; 0]);
        assert_eq!(ui.check(&text).await.status, 200);
        assert_eq!(ui.apply(&text).await.status, 200);
    }
}

#[tokio::test]
async fn a_stored_secret_may_go_anywhere_and_a_sink_is_not_tested() {
    let ui = Ui::new().await;
    let stored = format!("${{file:{STORE}/pw}}");
    // The disk file has a kept reference for the sink only, and the draft moves nothing to "a".
    let disk = config("z", "mqtt", &mqtt("plc", "${env:KEPT_SECRET}"), "t");
    std::fs::write(ui.dir.path().join("managed/heptgon.yaml"), disk).unwrap();
    let text = config("a", "mqtt", &mqtt("elsewhere", &stored), "t");
    for path in DRAFT_PATHS {
        ui.daemon.seen.lock().unwrap().clear();
        let page = ui.post(path, draft_body(&text)).await;
        assert_eq!(
            (page.status, &page.body),
            (200, &json!({"connection": "a"}))
        );
        let seen = ui.daemon.seen.lock().unwrap().clone();
        let path = path.replace("/api/", "/v1/");
        let sent: Value = serde_json::from_str(&seen.last().unwrap().1).unwrap();
        assert_eq!(seen.last().unwrap().0, path);
        assert_eq!(
            (&sent["yaml"], &sent["connection"]),
            (&json!(text), &json!("a"))
        );
    }
    ui.audited("config-test-read:a", "ok").await;
    ui.audited("config-browse:a", "ok").await;

    // A draft that cannot be read is not sent with a kept reference in it.
    let unread = "password: ${env:KEPT_SECRET}\n";
    ui.daemon.seen.lock().unwrap().clear();
    let disk = format!("{unread}url: here\n");
    std::fs::write(ui.dir.path().join("managed/heptgon.yaml"), disk).unwrap();
    for path in DRAFT_PATHS {
        ui.post(path, draft_body(unread)).await.is(422, "invalid");
    }
    assert_eq!(ui.drafts_sent(), [""; 0]);

    // What the daemon says about a test is passed on. Only a valid id is audited.
    let failed = json!({"error": "connect failed", "code": "source_error"});
    *ui.daemon.draft.lock().unwrap() = Some((502, failed.clone()));
    let body = json!({"text": "# NEWMARKER\n", "connection": "ID MARKER"}).to_string();
    let page = ui.post("/api/config/browse", body).await;
    assert_eq!((page.status, page.body), (502, failed));
    ui.audited("config-browse", "failed").await;
    let audit = format!("{:?}", ui.audit().await);
    assert!(!audit.contains("MARKER"), "{audit}");
    assert!(!log().contains("NEWMARKER"));
}

#[tokio::test]
async fn a_list_of_secrets_is_audited_without_a_daemon() {
    let ui = Ui::new().await;
    std::fs::remove_file(ui.dir.path().join("token")).unwrap();
    assert_eq!(ui.get("/api/secrets").await.status, 502);
    ui.audited("secret-list", "failed").await;
}

#[tokio::test]
async fn one_draft_test_at_a_time_and_it_holds_nothing_else_up() {
    let ui = Ui::new().await;
    ui.daemon.hold();
    let slow = ui.post("/api/config/browse", draft_body("url: x\n"));
    let others = async {
        for _ in 0..500 {
            if !ui.drafts_sent().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            !ui.drafts_sent().is_empty(),
            "the browse reached the daemon"
        );
        let second = ui
            .post("/api/config/test-read", draft_body("url: x\n"))
            .await;
        second.is(429, "rate_limited");
        assert_eq!(ui.check(NEW).await.status, 200);
        ui.daemon.release();
    };
    let (slow, ()) = tokio::join!(slow, others);
    assert_eq!(slow.status, 200, "{}", slow.body);
    ui.audited("config-test-read:a", "rate_limited").await;
}

#[tokio::test]
async fn secrets_are_listed_and_set_and_their_values_told_nowhere() {
    let ui = Ui::new().await;
    let page = ui.get("/api/secrets").await;
    assert_eq!(page.body, json!({"dir": STORE, "names": ["pw"]}));
    ui.audited("secret-list", "ok").await;
    ui.daemon.seen.lock().unwrap().clear();

    let value = json!({"value": "VALUEMARKER \"x"}).to_string();
    let page = ui.post("/api/secrets/broker-pw_1", value.clone()).await;
    assert_eq!((page.status, &page.body), (204, &Value::Null));
    {
        let seen = ui.daemon.seen.lock().unwrap();
        assert_eq!(seen[0].0, "/v1/secrets/broker-pw_1");
        assert_eq!(seen[0].1, value);
    }
    ui.audited("secret-set:broker-pw_1", "ok").await;
    ui.daemon.seen.lock().unwrap().clear();

    for name in ["..", "..%2Fpw", "a%2Fb", "A", "a.tmp", &"a".repeat(65)] {
        let page = ui
            .post(&format!("/api/secrets/{name}"), value.clone())
            .await;
        page.is(400, "bad_request");
    }
    for body in [
        r#"{"value":["VALUEMARKER"]}"#,
        r#"{"value":"VALUEMARKER","x":1}"#,
        r#"{"VALUEMARKER":1}"#,
        r#""VALUEMARKER""#,
        r#"{"value":"VALUEMARKER""#,
    ] {
        let page = ui.post("/api/secrets/pw", body.into()).await;
        page.is(400, "bad_request");
        assert!(!page.body.to_string().contains("VALUEMARKER"));
    }
    let big = json!({"value": "x".repeat(33 * 1024)}).to_string();
    ui.post("/api/secrets/pw", big).await.is(413, "too_large");
    assert_eq!(ui.daemon.requests(), [""; 0]);
    let audit = format!("{:?}", ui.audit().await);
    assert!(!audit.contains("VALUEMARKER"), "{audit}");
    assert!(!log().contains("VALUEMARKER"), "a value is in the log");
}

#[tokio::test]
async fn a_stored_secret_of_the_file_stays_with_its_server_in_a_test() {
    let ui = Ui::new().await;
    let stored = format!("${{file:{STORE}/pw}}");
    let disk = config("z", "mqtt", &mqtt("plc", &stored), "t");
    std::fs::write(ui.dir.path().join("managed/heptgon.yaml"), disk).unwrap();

    let same = config("a", "mqtt", &mqtt("plc", &stored), "u");
    for path in DRAFT_PATHS {
        let page = ui.post(path, draft_body(&same)).await;
        assert_eq!(page.status, 200, "{}", page.body);
    }
    ui.daemon.seen.lock().unwrap().clear();

    let moved = config("a", "mqtt", &mqtt("elsewhere", &stored), "t");
    for path in DRAFT_PATHS {
        let page = ui.post(path, draft_body(&moved)).await;
        page.is(422, "new_secret_reference");
        assert_eq!(page.body["references"], json!([stored]));
    }
    assert_eq!(ui.drafts_sent(), [""; 0]);
}
