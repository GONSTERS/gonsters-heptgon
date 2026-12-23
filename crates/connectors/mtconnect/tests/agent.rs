//! The connector against the test agent (`testenv/simulators/mtconnect`) and an in-process one.
//!
//! The first runs only when `HEPTGON_TEST_MTCONNECT` is `host:port`. With `HEPTGON_REQUIRE_SIMS=1`
//! a missing server is a failure, not a skip.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod mock;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_mtconnect::{MtconnectConnector, MtconnectOptions};
use heptgon_connector_sdk::conformance::{check_basic, check_outage_cycle};
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec, Settings};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::QualityReason;
use heptgon_core::value::{DataType, Value};
use mock::{Fault, Mock};

fn spec(path: &str, address: &str, ty: DataType) -> PointSpec {
    let h = Hierarchy::new(&[Level::Asset]).unwrap();
    PointSpec {
        id: PointId::new(
            AssetPath::parse(&h, "mill").unwrap(),
            PointPath::parse(path).unwrap(),
        ),
        address: address.into(),
        data_type: ty,
        interval: Duration::from_millis(100),
    }
}

fn standard() -> Vec<PointSpec> {
    vec![
        spec("x", "xpos", DataType::Float64),
        spec("parts", "parts", DataType::UInt32),
        spec("exec", "exec", DataType::String),
        spec("power", "power", DataType::Bool),
        spec("alarm", "system", DataType::String),
    ]
}

fn options(host: &str, port: u16) -> MtconnectOptions {
    MtconnectOptions {
        host: host.into(),
        port,
        device: None,
        timeout: Duration::from_secs(2),
    }
}

async fn check_values(o: MtconnectOptions) {
    let mut pts = standard();
    pts.push(spec("program", "program", DataType::String));
    pts.push(spec("gone", "nothing", DataType::String));
    pts.push(spec("wrong", "exec", DataType::Int32));
    let mut c = MtconnectConnector::new(o, &pts).unwrap();
    c.connect().await.unwrap();
    let r = c.read(&pts).await.unwrap();
    let values: Vec<_> = r[..5].iter().filter_map(|x| x.value.clone()).collect();
    assert_eq!(
        values,
        [
            Value::F64(-12.25),
            Value::U32(42),
            Value::String("ACTIVE".into()),
            Value::Bool(true),
            Value::String("Fault".into()),
        ],
        "{r:?}"
    );
    assert!(r[0].source_ts.is_some());
    assert_eq!(r[5].reason, Some(QualityReason::SourceReported));
    assert_eq!(r[6].reason, Some(QualityReason::SourceReported));
    assert_eq!(r[7].reason, Some(QualityReason::TypeMismatch));
}

#[tokio::test]
async fn reads_from_the_test_agent() {
    let Ok(v) = std::env::var("HEPTGON_TEST_MTCONNECT") else {
        assert!(
            std::env::var("HEPTGON_REQUIRE_SIMS").is_err(),
            "HEPTGON_REQUIRE_SIMS is set but HEPTGON_TEST_MTCONNECT is not"
        );
        return;
    };
    let (h, p) = v.rsplit_once(':').expect("host:port");
    let o = options(h, p.parse().unwrap());
    check_values(o.clone()).await;
    check_values(MtconnectOptions {
        device: Some("mill".into()),
        ..o
    })
    .await;
}

#[tokio::test]
async fn only_get_current_is_requested() {
    let mock = Mock::start().await;
    let o = options("127.0.0.1", mock.port);
    check_values(o.clone()).await;
    check_values(MtconnectOptions {
        device: Some("mill".into()),
        ..o
    })
    .await;
    assert!(
        mock.requests()
            .iter()
            .all(|r| { r == "GET /current HTTP/1.1" || r == "GET /mill/current HTTP/1.1" })
    );
}

#[tokio::test]
async fn faults_are_errors_and_the_connector_recovers() {
    for fault in [
        Fault::Garbage,
        Fault::Silent,
        Fault::Close,
        Fault::Redirect,
        Fault::NotFound,
        Fault::Huge,
    ] {
        let mock = Mock::start().await;
        let mut c = MtconnectConnector::new(options("127.0.0.1", mock.port), &standard()).unwrap();
        c.connect().await.unwrap();
        mock.set(Some(fault));
        let e = c.read(&standard()).await;
        assert!(e.is_err(), "{fault:?}");
        mock.set(None);
        assert!(c.read(&standard()).await.unwrap()[0].value.is_some());
    }
}

#[tokio::test]
async fn unsafe_device_names_and_empty_addresses_are_refused() {
    let o = options("127.0.0.1", 1);
    for bad in ["", "..", "a/b", "a?b", "a b", "a\r\nb"] {
        let o = MtconnectOptions {
            device: Some(bad.into()),
            ..o.clone()
        };
        assert!(MtconnectConnector::new(o, &[]).is_err(), "{bad:?}");
    }
    assert!(MtconnectConnector::new(o.clone(), &[spec("a", " ", DataType::String)]).is_err());
    let mut c = MtconnectConnector::new(o, &[]).unwrap();
    assert!(matches!(c.connect().await, Err(ConnectorError::Connect(_))));
}

#[tokio::test]
async fn conformance() {
    let mock = Mock::start().await;
    let o = options("127.0.0.1", mock.port);
    let c = MtconnectConnector::new(o.clone(), &standard()).unwrap();
    check_basic(c, standard()).await.unwrap();
    let c = MtconnectConnector::new(o, &standard()).unwrap();
    let settings = Settings {
        connect_timeout: Duration::from_secs(2),
        read_timeout: Duration::from_secs(2),
        initial_backoff: Duration::from_millis(100),
        max_backoff: Duration::from_millis(400),
        degraded_after: 1,
        ..Settings::default()
    };
    let mock = Arc::new(Mutex::new(mock));
    let (a, b) = (mock.clone(), mock.clone());
    check_outage_cycle(
        c,
        standard(),
        settings,
        move || a.lock().unwrap().stop(),
        move || b.lock().unwrap().listen(),
    )
    .await
    .unwrap();
}
