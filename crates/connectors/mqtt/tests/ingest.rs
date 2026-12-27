//! The MQTT ingest connector against the test broker (FR-C06, FR-C04, FR-C05).
//!
//! Needs the Mosquitto test broker (`just testenv-up`; host from `HEPTGON_TEST_MQTT_HOST`,
//! plain port 11883). Without it the tests are skipped, unless `HEPTGON_REQUIRE_BROKER` is set.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_mqtt::{MqttIngestConnector, MqttIngestOptions, Version};
use heptgon_connector_sdk::conformance::{check_basic, check_outage_cycle};
use heptgon_connector_sdk::push::Update;
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec, Settings};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};
use heptgon_mqtt::client::{self, Events, LinkSettings, PayloadKind, Publisher};
use heptgon_mqtt::message::Message;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

const PLAIN: u16 = 11883;

fn host() -> String {
    std::env::var("HEPTGON_TEST_MQTT_HOST").unwrap_or_else(|_| "127.0.0.1".into())
}

async fn broker_up() -> bool {
    let up = tokio::time::timeout(Duration::from_secs(2), TcpStream::connect((host(), PLAIN)))
        .await
        .is_ok_and(|r| r.is_ok());
    if !up {
        assert!(
            std::env::var_os("HEPTGON_REQUIRE_BROKER").is_none(),
            "broker not reachable on {}:{PLAIN} and HEPTGON_REQUIRE_BROKER is set",
            host()
        );
        eprintln!("skipped: no broker");
    }
    up
}

fn options(host: String, port: u16, name: &str) -> MqttIngestOptions {
    MqttIngestOptions {
        host,
        port,
        version: Version::V311,
        tls: None,
        qos: 1,
        client_id: format!("heptgon-test-ingest-{name}-{}", std::process::id()),
        username: None,
        password: None,
        own_namespaces: vec!["example".into(), "spBv1.0".into()],
        allow_own_namespace: false,
        timeout: Duration::from_secs(3),
    }
}

fn spec(path: &str, address: &str, ty: DataType) -> PointSpec {
    let h = Hierarchy::new(&[Level::Asset]).unwrap();
    PointSpec {
        id: PointId::new(
            AssetPath::parse(&h, "src1").unwrap(),
            PointPath::parse(path).unwrap(),
        ),
        address: address.into(),
        data_type: ty,
        interval: Duration::from_millis(100),
    }
}

/// A second client that publishes test data.
struct Feeder {
    publisher: client::RumqttPublisher,
    _task: JoinHandle<()>,
}

impl Feeder {
    async fn start(name: &str) -> Self {
        let (publisher, mut events) = client::connect(&LinkSettings {
            host: host(),
            port: PLAIN,
            client_id: format!("heptgon-test-feeder-{name}-{}", std::process::id()),
            version: Version::V311,
            username: None,
            password: None,
            tls: None,
            keep_alive: Duration::from_secs(30),
            will: Message::default(),
            payload_kind: PayloadKind::Json,
            queue: 64,
        })
        .unwrap();
        // Wait for the connection: a publish queued before it is thrown away with the old session.
        while !matches!(events.next().await, client::LinkEvent::Connected { .. }) {}
        let task = tokio::spawn(async move {
            loop {
                events.next().await;
            }
        });
        Self {
            publisher,
            _task: task,
        }
    }

    async fn put(&self, topic: &str, payload: &str, retain: bool) {
        self.publisher
            .publish(&Message {
                topic: topic.into(),
                payload: payload.as_bytes().to_vec(),
                retain,
                qos: 1,
            })
            .await
            .unwrap();
    }
}

/// Collects `n` distinct point updates.
async fn collect(
    sub: &mut heptgon_connector_sdk::push::Subscription,
    n: usize,
) -> Vec<Option<heptgon_connector_sdk::Reading>> {
    let mut got = vec![None; n];
    tokio::time::timeout(Duration::from_secs(5), async {
        while got.iter().any(Option::is_none) {
            match sub.recv().await {
                Update::Change { index, reading } => got[index] = Some(reading),
                Update::Closed(e) => unreachable!("stream closed: {e}"),
                Update::Alarm(a) => unreachable!("unexpected event: {}", a.id),
            }
        }
    })
    .await
    .expect("every point should get a value within 5 s");
    got
}

#[tokio::test]
async fn json_plain_and_wildcard_points_get_their_values() {
    if !broker_up().await {
        return;
    }
    let t = format!("heptgon-test/{}/a", std::process::id());
    let feeder = Feeder::start("values").await;
    feeder.put(&format!("{t}/counter"), "42", true).await;
    feeder
        .put(
            &format!("{t}/temp"),
            r#"{"value": 21.5, "nested": {"x": 7}}"#,
            true,
        )
        .await;
    feeder.put(&format!("{t}/flag"), "true", true).await;
    feeder.put(&format!("{t}/line1/text"), "hello", true).await;
    feeder.put(&format!("{t}/bad"), "{not json", true).await;
    let points = vec![
        spec("counter", &format!("{t}/counter"), DataType::Int32),
        spec("temp", &format!("{t}/temp|/value"), DataType::Float64),
        spec("x", &format!("{t}/temp|/nested/x"), DataType::UInt16),
        spec("flag", &format!("{t}/flag"), DataType::Bool),
        spec("text", &format!("{t}/+/text"), DataType::String),
        spec("bad", &format!("{t}/bad|/value"), DataType::Float64),
    ];
    let mut c = MqttIngestConnector::new(options(host(), PLAIN, "values"), &points).unwrap();
    c.connect().await.unwrap();
    let mut sub = c.subscribe(&points).await.unwrap();
    let got = collect(&mut sub, points.len()).await;
    let v = |i: usize| got[i].as_ref().unwrap().value.clone();
    assert_eq!(v(0), Some(Value::I32(42)));
    assert_eq!(v(1), Some(Value::F64(21.5)));
    assert_eq!(v(2), Some(Value::U16(7)));
    assert_eq!(v(3), Some(Value::Bool(true)));
    assert_eq!(v(4), Some(Value::String("hello".into())));
    let bad = got[5].as_ref().unwrap();
    assert_eq!(
        (bad.quality, bad.reason, bad.value.clone()),
        (Quality::Bad, Some(QualityReason::TypeMismatch), None)
    );
    // `read` serves the cache
    let r = c.read(&points).await.unwrap();
    assert_eq!(r[0].value, Some(Value::I32(42)));
    c.disconnect().await;
    // clear the retained test messages
    for s in ["counter", "temp", "flag", "line1/text", "bad"] {
        feeder.put(&format!("{t}/{s}"), "", true).await;
    }
}

#[tokio::test]
async fn own_namespaces_are_dropped_and_counted_unless_allowed() {
    if !broker_up().await {
        return;
    }
    let id = std::process::id();
    let own = format!("example/heptgon-test-{id}/x");
    let feeder = Feeder::start("loop").await;
    let points = vec![spec("p", &own, DataType::Int32)];
    let mut o = options(host(), PLAIN, "loop");
    let mut c = MqttIngestConnector::new(o.clone(), &points).unwrap();
    let stats = c.stats();
    c.connect().await.unwrap();
    let mut sub = c.subscribe(&points).await.unwrap();
    // give the broker time to process the SUBSCRIBE (it is not acknowledged to the caller)
    tokio::time::sleep(Duration::from_millis(300)).await;
    feeder.put(&own, "1", false).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(stats.dropped_own.load(Ordering::Relaxed), 1);
    assert_eq!(stats.readings.load(Ordering::Relaxed), 0);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), sub.recv())
            .await
            .is_err()
    );
    c.disconnect().await;

    o.allow_own_namespace = true;
    o.client_id.push_str("-allowed");
    let mut c = MqttIngestConnector::new(o, &points).unwrap();
    c.connect().await.unwrap();
    let mut sub = c.subscribe(&points).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    feeder.put(&own, "2", false).await;
    let got = collect(&mut sub, 1).await;
    assert_eq!(got[0].as_ref().unwrap().value, Some(Value::I32(2)));
    c.disconnect().await;
}

#[tokio::test]
async fn a_closed_port_is_a_connect_error_and_bad_points_are_config_errors() {
    let e = ModelessConnect::run().await;
    assert!(
        matches!(e, ConnectorError::Connect(_) | ConnectorError::Timeout(_)),
        "{e}"
    );
    let e = MqttIngestConnector::new(
        options("127.0.0.1".into(), 1, "cfg"),
        &[spec("d", "a/b", DataType::DateTime)],
    )
    .unwrap_err();
    assert!(
        e.is_permanent() && e.to_string().contains("not supported"),
        "{e}"
    );
    let e = MqttIngestConnector::new(
        options("127.0.0.1".into(), 1, "cfg"),
        &[spec("d", "a/b|value", DataType::Int32)],
    )
    .unwrap_err();
    assert!(e.to_string().contains("JSON pointer"), "{e}");
}

struct ModelessConnect;
impl ModelessConnect {
    async fn run() -> ConnectorError {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let mut c =
            MqttIngestConnector::new(options("127.0.0.1".into(), port, "closed"), &[]).unwrap();
        c.connect().await.unwrap_err()
    }
}

#[tokio::test]
async fn conformance_basic_with_retained_values() {
    if !broker_up().await {
        return;
    }
    let t = format!("heptgon-test/{}/basic", std::process::id());
    let feeder = Feeder::start("basic").await;
    feeder.put(&format!("{t}/a"), "1", true).await;
    feeder.put(&format!("{t}/b"), r#"{"v": 2}"#, true).await;
    let points = vec![
        spec("a", &format!("{t}/a"), DataType::Int32),
        spec("b", &format!("{t}/b|/v"), DataType::Int32),
    ];
    let c = MqttIngestConnector::new(options(host(), PLAIN, "basic"), &points).unwrap();
    check_basic(c, points).await.unwrap();
    feeder.put(&format!("{t}/a"), "", true).await;
    feeder.put(&format!("{t}/b"), "", true).await;
}

/// A TCP forwarder in front of the broker that can be cut and restored.
struct Proxy {
    port: u16,
    task: Option<JoinHandle<()>>,
}

impl Proxy {
    fn start() -> Self {
        let mut p = Self {
            port: 0,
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
        self.task = Some(tokio::spawn(async move {
            let mut conns = tokio::task::JoinSet::new();
            loop {
                let Ok((mut down, _)) = l.accept().await else {
                    return;
                };
                conns.spawn(async move {
                    if let Ok(mut up) = TcpStream::connect((host(), PLAIN)).await {
                        let _ = tokio::io::copy_bidirectional(&mut down, &mut up).await;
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
    if !broker_up().await {
        return;
    }
    let t = format!("heptgon-test/{}/outage", std::process::id());
    let feeder = Feeder::start("outage").await;
    feeder.put(&format!("{t}/a"), "5", true).await;
    let proxy = Arc::new(Mutex::new(Proxy::start()));
    let port = proxy.lock().unwrap().port;
    let points = vec![spec("a", &format!("{t}/a"), DataType::Int32)];
    let c = MqttIngestConnector::new(options("127.0.0.1".into(), port, "outage"), &points).unwrap();
    let settings = Settings {
        connect_timeout: Duration::from_secs(3),
        read_timeout: Duration::from_secs(2),
        initial_backoff: Duration::from_millis(200),
        max_backoff: Duration::from_millis(500),
        ..Settings::default()
    };
    let (p1, p2) = (proxy.clone(), proxy.clone());
    check_outage_cycle(
        c,
        points,
        settings,
        move || p1.lock().unwrap().cut(),
        move || p2.lock().unwrap().listen(),
    )
    .await
    .unwrap();
    feeder.put(&format!("{t}/a"), "", true).await;
}

#[test]
fn the_connector_never_publishes() {
    // FR-M07: the ingest connector subscribes only. No publish call may exist in its source.
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        for (n, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            assert!(
                !line.contains(".publish(") && !line.contains(".publish_tracked("),
                "{}:{}: {line}",
                path.display(),
                n + 1
            );
        }
    }
}
