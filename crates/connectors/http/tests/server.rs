//! The connector against the test server (`testenv/simulators/http`) and in-process servers.
//!
//! The first test runs only when `HEPTGON_TEST_HTTP` is `host:port`. With
//! `HEPTGON_REQUIRE_SIMS=1` a missing variable is a failure.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_http::{HttpAuth, HttpConnector, HttpOptions};
use heptgon_connector_sdk::conformance::check_basic;
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

const DOCUMENT: &str = r#"{"press":{"temp":12.5,"count":-1234,"total":4000000000,"running":true,"state":"auto","none":null},"list":[7]}"#;

fn spec(path: &str, address: &str, ty: DataType) -> PointSpec {
    let h = Hierarchy::new(&[Level::Asset]).unwrap();
    PointSpec {
        id: PointId::new(
            AssetPath::parse(&h, "a").unwrap(),
            PointPath::parse(path).unwrap(),
        ),
        address: address.into(),
        data_type: ty,
        interval: Duration::from_millis(100),
    }
}

fn standard() -> Vec<PointSpec> {
    vec![
        spec("temp", "/press/temp", DataType::Float32),
        spec("count", "/press/count", DataType::Int16),
        spec("total", "/press/total", DataType::UInt32),
        spec("running", "/press/running", DataType::Bool),
        spec("state", "/press/state", DataType::String),
        spec("first", "/list/0", DataType::Int64),
    ]
}

fn options(url: String) -> HttpOptions {
    HttpOptions {
        url,
        ca_file: None,
        auth: None,
        timeout: Duration::from_secs(2),
    }
}

async fn check_values(o: HttpOptions) {
    let mut points = standard();
    points.push(spec("null", "/press/none", DataType::Int16));
    points.push(spec("missing", "/press/other", DataType::Int16));
    points.push(spec("wrong", "/press/temp", DataType::Int16));
    let mut c = HttpConnector::new(o, &points).unwrap();
    c.connect().await.unwrap();
    let r = c.read(&points).await.unwrap();
    let values: Vec<_> = r[..6].iter().filter_map(|x| x.value.clone()).collect();
    assert_eq!(
        values,
        [
            Value::F32(12.5),
            Value::I16(-1234),
            Value::U32(4_000_000_000),
            Value::Bool(true),
            Value::String("auto".into()),
            Value::I64(7),
        ],
        "{r:?}"
    );
    let bad: Vec<_> = r[6..].iter().map(|x| (x.quality, x.reason)).collect();
    assert_eq!(
        bad,
        [
            (Quality::Bad, Some(QualityReason::SourceReported)),
            (Quality::Bad, Some(QualityReason::SourceReported)),
            (Quality::Bad, Some(QualityReason::TypeMismatch)),
        ]
    );
}

/// Answers every request with `response` and records the request heads.
async fn answer<S: AsyncRead + AsyncWrite + Unpin>(
    mut s: S,
    response: String,
    seen: Arc<Mutex<Vec<String>>>,
) {
    let mut head = Vec::new();
    let mut part = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut part).await {
            Ok(n @ 1..) => head.extend(&part[..n]),
            _ => return,
        }
    }
    seen.lock()
        .unwrap()
        .push(String::from_utf8_lossy(&head).into_owned());
    let _ = s.write_all(response.as_bytes()).await;
    let _ = s.shutdown().await;
}

fn ok(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
}

async fn serve(response: String, tls: Option<TlsAcceptor>) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (response, log, tls) = (response.clone(), log.clone(), tls.clone());
            tokio::spawn(async move {
                match tls {
                    Some(a) => {
                        if let Ok(s) = a.accept(stream).await {
                            answer(s, response, log).await;
                        }
                    }
                    None => answer(stream, response, log).await,
                }
            });
        }
    });
    (port, seen)
}

#[tokio::test]
async fn reads_from_the_test_server() {
    let Ok(v) = std::env::var("HEPTGON_TEST_HTTP") else {
        assert!(
            std::env::var("HEPTGON_REQUIRE_SIMS").is_err(),
            "HEPTGON_REQUIRE_SIMS is set but HEPTGON_TEST_HTTP is not"
        );
        return;
    };
    check_values(options(format!("http://{v}/data.json"))).await;
}

#[tokio::test]
async fn only_get_is_sent_and_the_conformance_suite_passes() {
    let (port, seen) = serve(ok(DOCUMENT), None).await;
    check_values(options(format!("http://127.0.0.1:{port}/a?b=1"))).await;
    let c = HttpConnector::new(options(format!("http://127.0.0.1:{port}/")), &standard()).unwrap();
    assert!(!c.capabilities().write());
    check_basic(c, standard()).await.unwrap();
    let seen = seen.lock().unwrap();
    assert!(
        !seen.is_empty() && seen.iter().all(|h| h.starts_with("GET ")),
        "{seen:?}"
    );
    assert!(
        seen[0].starts_with("GET /a?b=1 HTTP/1.1\r\n"),
        "{}",
        seen[0]
    );
}

#[tokio::test]
async fn bad_responses_fail_the_call() {
    let huge = ok(&format!("\"{}\"", "x".repeat(2 * 1024 * 1024)));
    let redirect =
        "HTTP/1.1 302 Found\r\nlocation: http://127.0.0.1:1/\r\ncontent-length: 0\r\n\r\n";
    for response in [
        ok("not json"),
        ok(&"[".repeat(10_000)),
        huge,
        redirect.to_owned(),
        "HTTP/1.1 500 Oops\r\ncontent-length: 0\r\n\r\n".to_owned(),
        "garbage".to_owned(),
    ] {
        let (port, _) = serve(response.clone(), None).await;
        let mut c =
            HttpConnector::new(options(format!("http://127.0.0.1:{port}/")), &standard()).unwrap();
        assert!(c.connect().await.is_err(), "{:.40}", response);
    }
}

#[tokio::test]
async fn what_cannot_be_safe_is_refused_before_it_starts() {
    let token = || Some(HttpAuth::Bearer("s3cret".into()));
    for (url, auth, address) in [
        ("http://h/", token(), "/a"),
        ("ftp://h/", None, "/a"),
        ("http://user:s3cret@h/", None, "/a"),
        ("/only/a/path", None, "/a"),
        ("http://h/", None, "press.temp"),
    ] {
        let mut o = options(url.into());
        o.auth = auth;
        let e = HttpConnector::new(o, &[spec("a", address, DataType::Bool)]).unwrap_err();
        assert!(matches!(&e, ConnectorError::Config(_)), "{url}: {e}");
        assert!(!format!("{e}{e:?}").contains("s3cret"), "{e}");
    }
}

/// Uses the certificates of the test broker (`testenv/compose/gen-certs.sh`).
#[tokio::test]
async fn https_checks_the_certificate_and_sends_the_token() {
    let certs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../testenv/compose/certs");
    if !certs.join("server.key").exists() {
        assert!(
            std::env::var("HEPTGON_REQUIRE_SIMS").is_err(),
            "HEPTGON_REQUIRE_SIMS is set but the test certificates are missing"
        );
        return;
    }
    let chain = CertificateDer::pem_file_iter(certs.join("server.crt"))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let key = PrivateKeyDer::from_pem_file(certs.join("server.key")).unwrap();
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .unwrap();
    let (port, seen) = serve(ok(DOCUMENT), Some(TlsAcceptor::from(Arc::new(server)))).await;
    let mut o = options(format!("https://localhost:{port}/"));
    o.auth = Some(HttpAuth::Basic {
        username: "u".into(),
        password: "p".into(),
    });
    o.ca_file = Some(certs.join("ca.crt"));
    check_values(o.clone()).await;
    assert!(seen.lock().unwrap()[0].contains("authorization: Basic dTpw\r\n"));
    // Without the CA the certificate is not trusted, and nothing is sent.
    let before = seen.lock().unwrap().len();
    o.ca_file = None;
    let mut c = HttpConnector::new(o, &standard()).unwrap();
    assert!(c.connect().await.is_err());
    assert_eq!(seen.lock().unwrap().len(), before);
}

#[test]
fn a_ca_file_that_is_not_a_small_regular_file_is_refused() {
    let certs =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../testenv/compose/certs");
    let Ok(mut pem) = std::fs::read(certs.join("ca.crt")) else {
        return;
    };
    pem.resize(pem.len() + (2 << 20), b'\n');
    let dir = std::env::temp_dir().join(format!("heptgon-http-ca-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let large = dir.join("large.crt");
    std::fs::write(&large, pem).unwrap();
    let mut o = options("https://localhost:1/".into());
    o.ca_file = Some(large);
    let refused = HttpConnector::new(o, &standard()).is_err();
    let _ = std::fs::remove_dir_all(dir);
    assert!(refused);
}
