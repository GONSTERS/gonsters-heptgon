//! Sign-in against a real OpenLDAP server (ADR-0051). Runs only with `HEPTGON_TEST_LDAP=1` and
//! a server set up by `testenv/ldap/run.sh`, which also says where its CA certificate is.
#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::path::PathBuf;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request};
use heptgon_ui::server::{AppState, app};
use heptgon_ui::settings::Settings;

use heptgon_ui::sso::{LdapSettings, SsoError, sign_in};
use heptgon_ui::users::{Role, UserStore};
use hyper::service::Service as _;
use hyper_util::service::TowerToHyperService;

fn settings(url: &str, starttls: bool) -> LdapSettings {
    LdapSettings {
        url: url.into(),
        starttls,
        ca_file: std::env::var_os("HEPTGON_TEST_LDAP_CA").map(PathBuf::from),
        user_dn: "uid={user},ou=people,dc=example,dc=org".into(),
        // The default rules of this server let a person read their own entry only.
        search_base: "uid={user},ou=people,dc=example,dc=org".into(),
        user_filter: "(uid={user})".into(),
        group_attribute: "memberOf".into(),
        engineers: vec!["cn=engineers,ou=groups,dc=example,dc=org".into()],
        viewers: vec!["cn=viewers,ou=groups,dc=example,dc=org".into()],
    }
}

#[tokio::test]
async fn a_real_directory_decides_who_signs_in_and_as_what() {
    if std::env::var_os("HEPTGON_TEST_LDAP").is_none() {
        eprintln!("skipped: HEPTGON_TEST_LDAP is not set");
        return;
    }
    for (url, starttls) in [
        ("ldap://localhost:389", false),
        ("ldap://localhost:389", true),
        ("ldaps://localhost:636", false),
    ] {
        let s = settings(url, starttls);
        let ask = |user: &'static str, password: &'static str| sign_in(&s, user, password);
        assert_eq!(ask("erin", "pw-erin").await, Ok(Role::Engineer), "{url}");
        assert_eq!(ask("vic", "pw-vic").await, Ok(Role::Viewer), "{url}");
        assert_eq!(ask("noa", "pw-noa").await, Err(SsoError::NoRole), "{url}");
        assert_eq!(ask("erin", "wrong").await, Err(SsoError::Refused), "{url}");
        assert_eq!(ask("ghost", "x").await, Err(SsoError::Refused), "{url}");
    }
    // A certificate that the given authority did not sign is not accepted.
    let mut s = settings("ldaps://127.0.0.2:636", false);
    s.ca_file = None;
    assert!(matches!(
        sign_in(&s, "erin", "pw-erin").await,
        Err(SsoError::Unavailable(_))
    ));
}

/// Signing in through the web server: the session, and what such an account may not do.
#[tokio::test]
async fn a_person_of_the_directory_gets_a_session_but_no_password_or_token() {
    if std::env::var_os("HEPTGON_TEST_LDAP").is_none() {
        eprintln!("skipped: HEPTGON_TEST_LDAP is not set");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().display().to_string();
    let file = dir.path().join("ui.yaml");
    let ldap = settings("ldaps://localhost:636", false);
    std::fs::write(
        &file,
        format!(
            "state_dir: {state}\nsso:\n  ldap:\n    url: '{}'\n    ca_file: '{}'\n    user_dn: '{}'\n    search_base: '{}'\n    user_filter: '{}'\n    engineers: ['{}']\n",
            ldap.url,
            ldap.ca_file.as_ref().unwrap().display(),
            ldap.user_dn,
            ldap.search_base,
            ldap.user_filter,
            ldap.engineers[0],
        ),
    )
    .unwrap();
    let parsed = Settings::load(&file).unwrap();
    let users = UserStore::open(dir.path()).unwrap();
    let app = app(AppState::new(&parsed, users).unwrap());
    let send = |path: &'static str, method: Method, cookie: String, body: String| {
        let app = app.clone();
        async move {
            let mut request = Request::builder()
                .method(method)
                .uri(path)
                .header("host", "localhost:8443")
                .header("origin", "http://localhost:8443")
                .header("content-type", "application/json")
                .header("cookie", cookie)
                .body(Body::from(body))
                .unwrap();
            let peer: SocketAddr = "127.0.0.1:5000".parse().unwrap();
            request.extensions_mut().insert(ConnectInfo(peer));
            TowerToHyperService::new(app).call(request).await.unwrap()
        }
    };
    let answer = send(
        "/api/login",
        Method::POST,
        String::new(),
        r#"{"user":"Erin","password":"pw-erin"}"#.into(),
    )
    .await;
    assert_eq!(answer.status(), 204);
    let cookie = answer.headers()["set-cookie"].to_str().unwrap();
    let cookie = cookie.split(';').next().unwrap().to_owned();
    let answer = send("/api/session", Method::GET, cookie.clone(), String::new()).await;
    let body = axum::body::to_bytes(answer.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&body),
        r#"{"user":"ldap:erin","role":"engineer"}"#
    );
    for (path, body) in [
        (
            "/api/password",
            r#"{"current":"pw-erin","new":"another long password"}"#,
        ),
        ("/api/agents", r#"{"name":"bot","scope":"read","days":1}"#),
    ] {
        let answer = send(path, Method::POST, cookie.clone(), body.into()).await;
        assert_eq!(answer.status(), 403, "{path}");
    }
}
