//! Sign-in through an `OpenID` provider (ADR-0051): against a provider in this file, which can
//! misbehave, and against Dex when `testenv/oidc/run.sh` runs one.
#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use heptgon_ui::server::{AppState, app};
use heptgon_ui::settings::Settings;
use heptgon_ui::users::UserStore;
use hyper::service::Service as _;
use hyper_util::service::TowerToHyperService;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

const REDIRECT: &str = "http://localhost:8443/api/oidc/callback";

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
}

impl Answer {
    fn location(&self) -> String {
        assert_eq!(self.status, StatusCode::SEE_OTHER, "{}", self.text);
        self.headers[header::LOCATION].to_str().unwrap().to_owned()
    }

    fn cookie(&self, name: &str) -> Option<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok()?.split(';').next())
            .find(|pair| pair.starts_with(&format!("{name}=")) && !pair.ends_with('='))
            .map(str::to_owned)
    }
}

struct Ui {
    _dir: TempDir,
    app: Router,
}

impl Ui {
    fn new(sso: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().display();
        let file = dir.path().join("ui.yaml");
        std::fs::write(dir.path().join("secret"), "test-secret\n").unwrap();
        let sso = sso.replace("SECRET", &format!("{state}/secret"));
        std::fs::write(&file, format!("state_dir: {state}\n{sso}")).unwrap();
        let settings = Settings::load(&file).unwrap();
        let users = UserStore::open(dir.path()).unwrap();
        Self {
            app: app(AppState::new(&settings, users).unwrap()),
            _dir: dir,
        }
    }

    async fn send(&self, method: Method, path: &str, cookie: &str, body: &str) -> Answer {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost:8443")
            .header("origin", "http://localhost:8443")
            .header("content-type", "application/json")
            .header("cookie", cookie)
            .body(Body::from(body.to_owned()))
            .unwrap();
        let peer: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        request.extensions_mut().insert(ConnectInfo(peer));
        let response = TowerToHyperService::new(self.app.clone())
            .call(request)
            .await
            .unwrap();
        let (parts, body) = response.into_parts();
        Answer {
            status: parts.status,
            headers: parts.headers,
            text: String::from_utf8(to_bytes(body, 1 << 20).await.unwrap().to_vec()).unwrap(),
        }
    }

    async fn get(&self, path: &str, cookie: &str) -> Answer {
        self.send(Method::GET, path, cookie, "").await
    }

    /// The address of the provider and the cookie of this browser.
    async fn start(&self) -> (String, String) {
        let answer = self.get("/api/oidc/start", "").await;
        (answer.location(), answer.cookie("heptgon_oidc").unwrap())
    }
}

fn parameter(url: &str, name: &str) -> String {
    let query = url.split_once('?').unwrap().1;
    let found = query
        .split('&')
        .find_map(|pair| pair.strip_prefix(&format!("{name}=")));
    found.unwrap().to_owned()
}

/// What the provider of the tests puts into its token.
#[derive(Clone)]
struct Fake {
    issuer: String,
    claims: Arc<Mutex<Value>>,
    challenge: Arc<Mutex<String>>,
}

async fn discovery(State(fake): State<Fake>) -> Json<Value> {
    Json(json!({
        "issuer": fake.issuer,
        "authorization_endpoint": format!("{}/authorize", fake.issuer),
        "token_endpoint": format!("{}/token", fake.issuer),
    }))
}

async fn token(
    State(fake): State<Fake>,
    headers: HeaderMap,
    form: String,
) -> (StatusCode, Json<Value>) {
    let verifier = form
        .split('&')
        .find_map(|pair| pair.strip_prefix("code_verifier="))
        .unwrap_or_default();
    let proven =
        URL_SAFE_NO_PAD.encode(Sha256::digest(verifier)) == *fake.challenge.lock().unwrap();
    // `heptgon:test-secret`.
    let client = headers
        .get(header::AUTHORIZATION)
        .map(|v| v.to_str().unwrap());
    if !proven || client != Some("Basic aGVwdGdvbjp0ZXN0LXNlY3JldA==") || !form.contains("code=c1")
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid_grant"})),
        );
    }
    let claims = fake.claims.lock().unwrap().to_string();
    let token = format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(claims));
    (StatusCode::OK, Json(json!({"id_token": token})))
}

async fn fake() -> Fake {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fake = Fake {
        issuer: format!("http://{}", listener.local_addr().unwrap()),
        claims: Arc::default(),
        challenge: Arc::default(),
    };
    let router = Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/token", post(token))
        .with_state(fake.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    fake
}

fn oidc(issuer: &str, user_claim: &str, engineers: &str) -> String {
    format!(
        "sso:\n  oidc:\n    issuer: '{issuer}'\n    client_id: heptgon\n    \
         client_secret_file: SECRET\n    redirect_url: '{REDIRECT}'\n    \
         scopes: [openid, profile, email, groups]\n    user_claim: {user_claim}\n    \
         engineers: ['{engineers}']\n"
    )
}

impl Fake {
    /// Goes to the provider and comes back with `claims`, changed by `change`.
    async fn round(&self, ui: &Ui, change: Value) -> (Answer, String, String) {
        let (url, cookie) = ui.start().await;
        assert_eq!(parameter(&url, "code_challenge_method"), "S256");
        assert_eq!(parameter(&url, "client_id"), "heptgon");
        *self.challenge.lock().unwrap() = parameter(&url, "code_challenge");
        let mut claims = json!({
            "iss": self.issuer, "aud": "heptgon", "exp": 4_000_000_000_u64,
            "nonce": parameter(&url, "nonce"), "sub": "1",
            "preferred_username": "jane", "groups": ["plant-eng"],
        });
        for (key, value) in change.as_object().unwrap() {
            claims[key] = value.clone();
        }
        *self.claims.lock().unwrap() = claims;
        let path = format!(
            "/api/oidc/callback?code=c1&state={}",
            parameter(&url, "state")
        );
        (ui.get(&path, &cookie).await, path, cookie)
    }
}

#[tokio::test]
async fn a_person_of_the_provider_gets_a_session_but_no_password_or_token() {
    let fake = fake().await;
    let ui = Ui::new(&oidc(&fake.issuer, "preferred_username", "plant-eng"));
    assert_eq!(ui.get("/api/oidc", "").await.text, r#"{"enabled":true}"#);
    let (answer, path, asked) = fake.round(&ui, json!({})).await;
    assert_eq!(answer.location(), "/");
    let session = answer.cookie("heptgon_session").unwrap();
    assert_eq!(
        ui.get("/api/session", &session).await.text,
        r#"{"user":"oidc:jane (1)","role":"engineer"}"#
    );
    for (path, body) in [
        (
            "/api/password",
            r#"{"current":"x","new":"another long password"}"#,
        ),
        ("/api/agents", r#"{"name":"bot","scope":"read","days":1}"#),
    ] {
        let answer = ui.send(Method::POST, path, &session, body).await;
        assert_eq!(answer.status, 403, "{path} {}", answer.text);
    }
    // The same answer of the provider does not work twice.
    let again = ui.get(&path, &asked).await;
    assert_eq!(again.location(), "/?sso=denied");
    assert!(again.cookie("heptgon_session").is_none());
}

#[tokio::test]
async fn a_token_that_does_not_fit_signs_nobody_in() {
    let fake = fake().await;
    let ui = Ui::new(&oidc(&fake.issuer, "preferred_username", "plant-eng"));
    for change in [
        json!({"nonce": "another"}),
        json!({"aud": "another"}),
        json!({"iss": "http://127.0.0.1:1"}),
        json!({"exp": 1}),
        json!({"groups": ["others"]}),
    ] {
        let (answer, ..) = fake.round(&ui, change.clone()).await;
        assert_eq!(answer.location(), "/?sso=denied", "{change}");
        assert!(answer.cookie("heptgon_session").is_none(), "{change}");
    }
}

#[tokio::test]
async fn only_the_browser_that_started_can_finish() {
    let fake = fake().await;
    let ui = Ui::new(&oidc(&fake.issuer, "preferred_username", "plant-eng"));
    let (url, _) = ui.start().await;
    let (_, other) = ui.start().await;
    let path = format!(
        "/api/oidc/callback?code=c1&state={}",
        parameter(&url, "state")
    );
    for cookie in ["", other.as_str()] {
        assert_eq!(ui.get(&path, cookie).await.location(), "/?sso=denied");
    }
    let answer = ui.get("/api/oidc/callback?error=access_denied", "").await;
    assert_eq!(answer.location(), "/?sso=denied");
}

#[tokio::test]
async fn without_a_provider_there_is_nothing_to_start() {
    let off = Ui::new("");
    assert_eq!(off.get("/api/oidc", "").await.text, r#"{"enabled":false}"#);
    assert_eq!(off.get("/api/oidc/start", "").await.status, 404);
    let gone = Ui::new(&oidc("http://127.0.0.1:1", "sub", "e"));
    let answer = gone.get("/api/oidc/start", "").await;
    assert_eq!(answer.location(), "/?sso=unavailable");
}

/// One `GET` without following anything: status and `Location`.
async fn hop(url: &str) -> (u16, String) {
    let rest = url.strip_prefix("http://").unwrap();
    let (authority, path) = rest.split_once('/').unwrap();
    let mut stream = TcpStream::connect(authority).await.unwrap();
    let request = format!("GET /{path} HTTP/1.1\r\nhost: {authority}\r\nconnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    let status = text.split(' ').nth(1).unwrap().parse().unwrap();
    let location = text
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(": ")?;
            name.eq_ignore_ascii_case("location").then_some(value)
        })
        .unwrap_or_default();
    let location = if location.starts_with('/') {
        format!("http://{authority}{location}")
    } else {
        location.to_owned()
    };
    (status, location)
}

/// A provider that others wrote: discovery, PKCE, the client's secret and the token.
#[tokio::test]
async fn dex_signs_a_person_in() {
    let Some(issuer) = std::env::var_os("HEPTGON_TEST_OIDC") else {
        eprintln!("skipped: HEPTGON_TEST_OIDC is not set");
        return;
    };
    let ui = Ui::new(&oidc(issuer.to_str().unwrap(), "email", "authors"));
    let (mut url, cookie) = ui.start().await;
    for _ in 0..6 {
        if url.starts_with(REDIRECT) {
            break;
        }
        let (status, next) = hop(&url).await;
        assert!((300..400).contains(&status), "{status} at {url}");
        url = next;
    }
    let path = url.strip_prefix("http://localhost:8443").unwrap();
    let answer = ui.get(path, &cookie).await;
    assert_eq!(answer.location(), "/");
    let session = answer.cookie("heptgon_session").unwrap();
    let who = ui.get("/api/session", &session).await.text;
    assert!(
        who.starts_with(r#"{"user":"oidc:kilgore@kilgore.trout ("#),
        "{who}"
    );
    assert!(who.ends_with(r#")","role":"engineer"}"#), "{who}");
}
