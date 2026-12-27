//! The OPC UA connector against the `asyncua` test server (`testenv/simulators/opcua`, certificates
//! from `testenv/simulators/gen-opcua-certs.sh`).
//!
//! Runs only when `HEPTGON_TEST_OPCUA` is set to the server host (anonymous port 14840, secure
//! port 14841) and the certificates exist. With `HEPTGON_REQUIRE_SIMS` set, a missing server or
//! certificate is a failure. A pass says the connector works with this one server, nothing about
//! any other OPC UA product.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_opcua::{Alarms, Auth, Mode, OpcUaConnector, OpcUaOptions, Policy, Secret};
use heptgon_connector_sdk::conformance::{check_basic, check_outage_cycle};
use heptgon_connector_sdk::push::{Subscription, Update};
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec, Settings};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

fn certs() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../testenv/simulators/certs")
}

fn host() -> Option<String> {
    let host = std::env::var("HEPTGON_TEST_OPCUA").ok();
    let have_certs = certs().join("server.pem").exists();
    if host.is_none() || !have_certs {
        assert!(
            std::env::var_os("HEPTGON_REQUIRE_SIMS").is_none(),
            "OPC UA test server or certificates missing and HEPTGON_REQUIRE_SIMS is set"
        );
        return None;
    }
    host
}

fn spec(path: &str, address: &str, ty: DataType) -> PointSpec {
    let h = Hierarchy::new(&[Level::Asset]).unwrap();
    PointSpec {
        id: PointId::new(
            AssetPath::parse(&h, "srv1").unwrap(),
            PointPath::parse(path).unwrap(),
        ),
        address: address.into(),
        data_type: ty,
        interval: Duration::from_millis(100),
    }
}

fn plain(host: &str, port: u16) -> OpcUaOptions {
    OpcUaOptions {
        endpoint: format!("opc.tcp://{host}:{port}/heptgon"),
        policy: Policy::None,
        mode: Mode::None,
        auth: Auth::Anonymous,
        application_uri: "urn:heptgon:test-client".into(),
        client_certificate: None,
        private_key: None,
        trusted_certificates: Vec::new(),
        timeout: Duration::from_secs(5),
        sampling_ms: 100,
        publishing_ms: 100,
        queue_size: 4,
        alarms: None,
    }
}

fn secure(host: &str, mode: Mode, client: &str, trusted: &str, uri: &str) -> OpcUaOptions {
    let c = certs();
    OpcUaOptions {
        endpoint: format!("opc.tcp://{host}:14841/heptgon"),
        policy: Policy::Basic256Sha256,
        mode,
        auth: Auth::Anonymous,
        application_uri: uri.into(),
        client_certificate: Some(std::fs::read(c.join(format!("{client}.pem"))).unwrap()),
        private_key: Some(Secret::new(
            std::fs::read(c.join(format!("{client}.key.pem"))).unwrap(),
        )),
        trusted_certificates: vec![std::fs::read(c.join(format!("{trusted}.pem"))).unwrap()],
        timeout: Duration::from_secs(5),
        sampling_ms: 100,
        publishing_ms: 100,
        queue_size: 4,
        alarms: None,
    }
}

fn points() -> Vec<PointSpec> {
    vec![
        spec("fixed", "ns=2;s=Fixed", DataType::Float32),
        spec("name", "ns=2;s=Name", DataType::String),
        spec("counter", "ns=2;s=Counter", DataType::Int32),
        spec("flag", "ns=2;s=Flag", DataType::Bool),
    ]
}

#[tokio::test]
async fn anonymous_read_gives_values_status_and_source_time() {
    let Some(h) = host() else { return };
    let pts = points();
    let mut c = OpcUaConnector::new(plain(&h, 14840), &pts).unwrap();
    c.connect().await.unwrap();
    let r = c.read(&pts).await.unwrap();
    assert_eq!(r[0].value, Some(Value::F32(3.5)));
    assert_eq!(r[1].value, Some(Value::String("heptgon".into())));
    assert!(matches!(r[2].value, Some(Value::I32(_))));
    assert_eq!(r[3].value, Some(Value::Bool(true)));
    assert!(
        r.iter()
            .all(|r| r.quality == Quality::Good && r.source_ts.is_some())
    );
    c.disconnect().await;
}

#[tokio::test]
async fn an_unknown_node_is_bad_with_config_error_and_does_not_fail_the_call() {
    let Some(h) = host() else { return };
    let pts = vec![
        spec("fixed", "ns=2;s=Fixed", DataType::Float32),
        spec("nope", "ns=2;s=DoesNotExist", DataType::Float32),
    ];
    let mut c = OpcUaConnector::new(plain(&h, 14840), &pts).unwrap();
    c.connect().await.unwrap();
    let r = c.read(&pts).await.unwrap();
    assert_eq!(r[0].quality, Quality::Good);
    assert_eq!(
        (r[1].quality, r[1].reason, r[1].value.clone()),
        (Quality::Bad, Some(QualityReason::ConfigError), None)
    );
}

#[tokio::test]
async fn browse_lists_the_variables_under_objects() {
    let Some(h) = host() else { return };
    let mut c = OpcUaConnector::new(plain(&h, 14840), &[]).unwrap();
    c.connect().await.unwrap();
    let nodes = c.browse().await.unwrap();
    let names: Vec<_> = nodes.iter().map(|n| n.name.as_str()).collect();
    for want in ["Temp", "Counter", "Flag", "Name", "Array", "Fixed"] {
        assert!(names.contains(&want), "{want} not in {names:?}");
    }
    assert!(nodes.iter().any(|n| n.address == "ns=2;s=Temp"));
    let typed = |name: &str| {
        let node = nodes.iter().find(|n| n.name == name).unwrap();
        node.data_type.as_ref().map(ToString::to_string)
    };
    for (name, ty) in [
        ("Temp", "float64"),
        ("Counter", "int32"),
        ("Flag", "bool"),
        ("Name", "string"),
        ("Array", "array<int16>"),
        ("Fixed", "float32"),
    ] {
        assert_eq!(typed(name).as_deref(), Some(ty), "{name}");
    }
}

/// As the caller of a test read who goes away: nothing calls `disconnect`.
#[tokio::test]
async fn a_dropped_connection_closes_its_session() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let Some(h) = host() else { return };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    // Keeps what the client sends; the channel has no security, so the requests are readable.
    let sent = Arc::new(Mutex::new(Vec::new()));
    let log = sent.clone();
    tokio::spawn(async move {
        loop {
            let Ok((down, _)) = listener.accept().await else {
                return;
            };
            let up = TcpStream::connect((h.as_str(), 14840)).await.unwrap();
            let (mut from_client, mut to_client) = down.into_split();
            let (mut from_server, mut to_server) = up.into_split();
            tokio::spawn(async move { tokio::io::copy(&mut from_server, &mut to_client).await });
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = [0; 4096];
                while let Ok(n @ 1..) = from_client.read(&mut buf).await {
                    log.lock().unwrap().extend_from_slice(&buf[..n]);
                    if to_server.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    let mut c = OpcUaConnector::new(plain("127.0.0.1", port), &[]).unwrap();
    c.connect().await.unwrap();
    drop(c);
    // The type id of CloseSessionRequest (i=473), as a four byte node id.
    let close = [0x01, 0x00, 0xD9, 0x01];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !sent.lock().unwrap().windows(4).any(|w| w == close) {
        assert!(tokio::time::Instant::now() < deadline, "no CloseSession");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn secure_channels_work_with_trusted_certificates() {
    let Some(h) = host() else { return };
    let pts = points();
    for mode in [Mode::Sign, Mode::SignAndEncrypt] {
        let mut c = OpcUaConnector::new(
            secure(&h, mode, "client", "server", "urn:heptgon:test-client"),
            &pts,
        )
        .unwrap();
        c.connect()
            .await
            .unwrap_or_else(|e| unreachable!("{mode:?}: {e}"));
        let r = c.read(&pts).await.unwrap();
        assert_eq!(r[0].value, Some(Value::F32(3.5)), "{mode:?}");
        c.disconnect().await;
    }
}

#[tokio::test]
async fn untrusted_certificates_fail_closed() {
    let Some(h) = host() else { return };
    // The server's certificate is not in our trust store (we trust the client's own certificate instead).
    let mut c = OpcUaConnector::new(
        secure(
            &h,
            Mode::SignAndEncrypt,
            "client",
            "client",
            "urn:heptgon:test-client",
        ),
        &[],
    )
    .unwrap();
    let e = c.connect().await.unwrap_err();
    assert!(matches!(e, ConnectorError::Connect(_)), "{e}");
    assert!(e.to_string().contains("Certificate"), "{e}");
    // Our certificate is not trusted by the server.
    let mut c = OpcUaConnector::new(
        secure(
            &h,
            Mode::SignAndEncrypt,
            "untrusted",
            "server",
            "urn:heptgon:untrusted-client",
        ),
        &[],
    )
    .unwrap();
    let e = c.connect().await.unwrap_err();
    assert!(matches!(e, ConnectorError::Connect(_)), "{e}");
}

#[test]
fn settings_are_checked_before_anything_starts() {
    let mut o = plain("127.0.0.1", 1);
    o.policy = Policy::Basic256Sha256;
    assert!(
        OpcUaConnector::new(o, &[])
            .unwrap_err()
            .to_string()
            .contains("go together")
    );
    let mut o = plain("127.0.0.1", 1);
    o.auth = Auth::User {
        username: "u".into(),
        password: Secret::new(b"hunter2".to_vec()),
    };
    let e = OpcUaConnector::new(o, &[]).unwrap_err();
    assert!(
        e.to_string().contains("unsecured channel") && !e.to_string().contains("hunter2"),
        "{e}"
    );
    let mut o = plain("127.0.0.1", 1);
    o.mode = Mode::Sign;
    o.policy = Policy::Basic256Sha256;
    assert!(
        OpcUaConnector::new(o, &[])
            .unwrap_err()
            .to_string()
            .contains("client_certificate is required")
    );
    let e = OpcUaConnector::new(
        plain("127.0.0.1", 1),
        &[spec("x", "Temp", DataType::Float32)],
    )
    .unwrap_err();
    assert!(
        e.is_permanent() && e.to_string().contains("not a node id"),
        "{e}"
    );
    let mut o = plain("127.0.0.1", 1);
    o.endpoint = "http://x".into();
    assert!(OpcUaConnector::new(o, &[]).is_err());
}

#[test]
fn secrets_never_print() {
    let o = OpcUaOptions {
        auth: Auth::User {
            username: "u".into(),
            password: Secret::new(b"hunter2".to_vec()),
        },
        private_key: Some(Secret::new(b"PRIVATE".to_vec())),
        ..plain("h", 1)
    };
    let text = format!("{o:?}");
    assert!(
        !text.contains("hunter2") && !text.contains("PRIVATE"),
        "{text}"
    );
}

#[tokio::test]
async fn conformance_basic() {
    let Some(h) = host() else { return };
    let pts = points();
    let c = OpcUaConnector::new(plain(&h, 14840), &pts).unwrap();
    check_basic(c, pts).await.unwrap();
}

struct Proxy {
    port: u16,
    upstream: (String, u16),
    task: Option<JoinHandle<()>>,
}

impl Proxy {
    fn start(upstream: (String, u16)) -> Self {
        let mut p = Self {
            port: 0,
            upstream,
            task: None,
        };
        p.listen();
        p
    }

    fn listen(&mut self) {
        let l = std::net::TcpListener::bind(("127.0.0.1", self.port)).unwrap();
        l.set_nonblocking(true).unwrap();
        self.port = l.local_addr().unwrap().port();
        let l = TcpListener::from_std(l).unwrap();
        let up = self.upstream.clone();
        self.task = Some(tokio::spawn(async move {
            let mut conns = tokio::task::JoinSet::new();
            loop {
                let Ok((mut down, _)) = l.accept().await else {
                    return;
                };
                let up = up.clone();
                conns.spawn(async move {
                    if let Ok(mut s) = TcpStream::connect(up).await {
                        let _ = tokio::io::copy_bidirectional(&mut down, &mut s).await;
                    }
                });
            }
        }));
    }

    fn cut(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }
}

#[tokio::test]
async fn conformance_outage_cycle_through_a_cut_proxy() {
    let Some(h) = host() else { return };
    let proxy = Arc::new(Mutex::new(Proxy::start((h.clone(), 14840))));
    let port = proxy.lock().unwrap().port;
    let pts = points();
    // The server's endpoint URL still names the real host; the library connects to the URL we give.
    let c = OpcUaConnector::new(plain("127.0.0.1", port), &pts).unwrap();
    let settings = Settings {
        connect_timeout: Duration::from_secs(5),
        read_timeout: Duration::from_secs(5),
        initial_backoff: Duration::from_millis(200),
        max_backoff: Duration::from_millis(500),
        degraded_after: 1,
        ..Settings::default()
    };
    let (p1, p2) = (proxy.clone(), proxy.clone());
    check_outage_cycle(
        c,
        pts,
        settings,
        move || p1.lock().unwrap().cut(),
        move || p2.lock().unwrap().listen(),
    )
    .await
    .unwrap();
}

async fn next(sub: &mut Subscription, wait: Duration) -> Update {
    tokio::time::timeout(wait, sub.recv())
        .await
        .expect("an update within the wait")
}

#[tokio::test]
async fn monitored_items_push_the_first_value_and_every_change() {
    let Some(h) = host() else { return };
    let pts = vec![
        spec("fixed", "ns=2;s=Fixed", DataType::Float32),
        spec("counter", "ns=2;s=Counter", DataType::Int32),
        spec("missing", "ns=2;s=Nope", DataType::Int32),
    ];
    let mut c = OpcUaConnector::new(plain(&h, 14840), &pts).unwrap();
    assert!(c.capabilities().subscribe);
    c.connect().await.unwrap();
    let mut sub = c.subscribe(&pts).await.unwrap();
    let (mut fixed, mut missing, mut counts) = (None, None, Vec::new());
    while fixed.is_none() || missing.is_none() || counts.len() < 3 {
        match next(&mut sub, Duration::from_secs(10)).await {
            Update::Change { index: 0, reading } => fixed = Some(reading),
            Update::Change { index: 1, reading } => {
                if let Some(Value::I32(n)) = reading.value {
                    counts.push(n);
                }
            }
            Update::Change { index: 2, reading } => missing = Some(reading),
            other => unreachable!("unexpected update {other:?}"),
        }
    }
    assert_eq!(fixed.unwrap().value, Some(Value::F32(3.5)));
    let missing = missing.unwrap();
    assert_eq!(missing.value, None);
    assert_ne!(missing.quality, Quality::Good);
    assert!(
        counts.windows(2).all(|w| w[0] < w[1]),
        "changes arrive in order: {counts:?}"
    );
    c.disconnect().await;
}

#[tokio::test]
async fn events_of_the_server_arrive_as_alarms() {
    let Some(h) = host() else { return };
    let pts = vec![spec("counter", "ns=2;s=Counter", DataType::Int32)];
    let mut options = plain(&h, 14840);
    options.alarms = Some(Alarms {
        node: "i=2253".into(),
        min_severity: 1,
    });
    let mut c = OpcUaConnector::new(options, &pts).unwrap();
    c.connect().await.unwrap();
    let mut sub = c.subscribe(&pts).await.unwrap();
    let mut alarms = Vec::new();
    while alarms.len() < 2 {
        if let Update::Alarm(a) = next(&mut sub, Duration::from_secs(10)).await {
            alarms.push(a);
        }
    }
    let first = &alarms[0];
    assert_eq!(first.source, "Plant");
    assert_eq!(first.message, "Temperature high");
    assert_eq!(first.severity, 600);
    assert_eq!(first.condition.as_deref(), Some("TempHigh"));
    assert!(first.active.is_some() && first.ts.is_some());
    assert_ne!(first.id, alarms[1].id);
    c.disconnect().await;
}

#[tokio::test]
async fn losing_the_session_ends_the_subscription_and_a_new_connect_resumes() {
    let Some(h) = host() else { return };
    let mut proxy = Proxy::start((h.clone(), 14840));
    let pts = vec![spec("counter", "ns=2;s=Counter", DataType::Int32)];
    let mut c = OpcUaConnector::new(plain("127.0.0.1", proxy.port), &pts).unwrap();
    c.connect().await.unwrap();
    let mut sub = c.subscribe(&pts).await.unwrap();
    assert!(matches!(
        next(&mut sub, Duration::from_secs(10)).await,
        Update::Change { .. }
    ));
    proxy.cut();
    let closed = loop {
        match next(&mut sub, Duration::from_secs(30)).await {
            Update::Closed(e) => break e,
            Update::Change { .. } | Update::Alarm(_) => {}
        }
    };
    assert!(matches!(closed, ConnectorError::Connect(_)), "{closed:?}");
    assert!(
        c.read(&pts).await.is_err(),
        "reads fail while the session is gone"
    );
    proxy.listen();
    c.connect().await.unwrap();
    let mut sub = c.subscribe(&pts).await.unwrap();
    assert!(matches!(
        next(&mut sub, Duration::from_secs(10)).await,
        Update::Change { .. }
    ));
    c.disconnect().await;
}

#[test]
fn the_source_never_writes_or_calls() {
    // FR-M07: no Write and no Call service in the connector source (ADR-0017).
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let forbidden = [
        ".write(",
        ".call(",
        ".call_method",
        ".add_nodes",
        ".delete_nodes",
        "WriteValue",
        "CallMethodRequest",
    ];
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        let shipped = text.split("#[cfg(test)]").next().unwrap_or("");
        for (n, line) in shipped.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            for f in forbidden {
                assert!(
                    !line.contains(f),
                    "{}:{}: {f} in {line}",
                    path.display(),
                    n + 1
                );
            }
        }
    }
}
