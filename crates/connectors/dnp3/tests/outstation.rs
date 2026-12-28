//! The connector against the test outstation (`testenv/simulators/dnp3`).
//!
//! Runs only when `HEPTGON_TEST_DNP3` is `host:port`. With `HEPTGON_REQUIRE_SIMS=1` a missing
//! server is a failure, not a skip.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod mock;

use std::time::Duration;

use heptgon_connector_dnp3::{Dnp3Connector, Dnp3Options};
use heptgon_connector_sdk::conformance::{check_basic, check_outage_cycle};
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec, Settings};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};
use mock::{Fault, Mock};

fn spec(path: &str, address: &str, ty: DataType) -> PointSpec {
    let h = Hierarchy::new(&[Level::Asset]).unwrap();
    PointSpec {
        id: PointId::new(
            AssetPath::parse(&h, "rtu1").unwrap(),
            PointPath::parse(path).unwrap(),
        ),
        address: address.into(),
        data_type: ty,
        interval: Duration::from_millis(100),
    }
}

fn standard() -> Vec<PointSpec> {
    vec![
        spec("in", "bi:0", DataType::Bool),
        spec("count", "counter:0", DataType::UInt32),
        spec("level", "ai:0", DataType::Int32),
        spec("temp", "ai:1", DataType::Float32),
        spec("set", "ao:0", DataType::Int16),
    ]
}

fn options(addr: &str) -> Dnp3Options {
    let (h, p) = addr.rsplit_once(':').expect("host:port");
    Dnp3Options {
        serial: None,
        host: h.to_owned(),
        port: p.parse().unwrap(),
        outstation_address: 10,
        master_address: 1,
        timeout: Duration::from_secs(2),
    }
}

fn server() -> Option<Dnp3Options> {
    let Ok(v) = std::env::var("HEPTGON_TEST_DNP3") else {
        assert!(
            std::env::var("HEPTGON_REQUIRE_SIMS").is_err(),
            "HEPTGON_REQUIRE_SIMS is set but HEPTGON_TEST_DNP3 is not"
        );
        return None;
    };
    Some(options(&v))
}

fn expected() -> [Value; 5] {
    [
        Value::Bool(true),
        Value::U32(4_000_000_000),
        Value::I32(-1234),
        Value::F32(21.5),
        Value::I16(7),
    ]
}

async fn check_values(o: Dnp3Options) {
    let mut pts = standard();
    pts.push(spec("off", "ai:2", DataType::Int32));
    pts.push(spec("gone", "ai:9", DataType::Int32));
    pts.push(spec("wrong", "ai:1", DataType::Bool));
    let mut c = Dnp3Connector::new(o, &pts).unwrap();
    c.connect().await.unwrap();
    // Enough reads for the 6-bit transport sequence to wrap.
    for _ in 0..70 {
        let r = c.read(&pts).await.unwrap();
        let values: Vec<_> = r[..5].iter().filter_map(|x| x.value.clone()).collect();
        assert_eq!(values, expected(), "{r:?}");
        assert!(r[..5].iter().all(|x| x.quality == Quality::Good));
        assert_eq!(r[5].reason, Some(QualityReason::SourceReported));
        assert_eq!(r[6].reason, Some(QualityReason::SourceReported));
        assert_eq!(r[7].reason, Some(QualityReason::TypeMismatch));
    }
}

#[tokio::test]
async fn reads_every_kind_from_the_test_outstation() {
    let Some(o) = server() else { return };
    check_values(o).await;
}

#[tokio::test]
async fn reads_from_the_mock_across_fragments_and_link_housekeeping() {
    let mock = Mock::start().await;
    check_values(options(&mock.addr)).await;
    assert!(
        mock.functions().iter().all(|f| *f == 0 || *f == 1),
        "only read and confirm"
    );
    assert!(mock.functions().contains(&0), "a confirm was asked for");
}

#[tokio::test]
async fn faults_are_errors_and_the_connector_recovers() {
    for fault in [Fault::Garbage, Fault::Silent, Fault::Close] {
        let mock = Mock::start().await;
        let mut c = Dnp3Connector::new(options(&mock.addr), &standard()).unwrap();
        c.connect().await.unwrap();
        mock.set(Some(fault));
        assert!(c.read(&standard()).await.is_err(), "{fault:?}");
        assert!(
            matches!(c.read(&standard()).await, Err(ConnectorError::Connect(_))),
            "{fault:?}: the broken link is not reused"
        );
        mock.set(None);
        c.connect().await.unwrap();
        assert!(c.read(&standard()).await.unwrap()[0].value.is_some());
    }
}

#[tokio::test]
async fn a_wrong_outstation_address_does_not_connect() {
    let mock = Mock::start().await;
    let mut o = options(&mock.addr);
    o.outstation_address = 11;
    o.timeout = Duration::from_millis(300);
    let mut c = Dnp3Connector::new(o, &standard()).unwrap();
    assert!(matches!(c.connect().await, Err(ConnectorError::Timeout(_))));
}

#[tokio::test]
async fn bad_addresses_are_refused() {
    let o = options("127.0.0.1:1");
    for bad in ["ai", "xx:1", "ai:70000", "ai:-1"] {
        assert!(Dnp3Connector::new(o.clone(), &[spec("a", bad, DataType::Int32)]).is_err());
    }
}

#[tokio::test]
async fn conformance() {
    let mock = Mock::start().await;
    let c = Dnp3Connector::new(options(&mock.addr), &standard()).unwrap();
    check_basic(c, standard()).await.unwrap();
    let c = Dnp3Connector::new(options(&mock.addr), &standard()).unwrap();
    let settings = Settings {
        connect_timeout: Duration::from_secs(2),
        read_timeout: Duration::from_secs(2),
        initial_backoff: Duration::from_millis(100),
        max_backoff: Duration::from_millis(400),
        degraded_after: 1,
        ..Settings::default()
    };
    let mock = std::sync::Arc::new(std::sync::Mutex::new(mock));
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

#[tokio::test]
async fn reads_over_a_serial_line() {
    let device = Mock::start().await;
    let line = heptgon_serial::Line {
        device: device.serial(),
        baud: 9600,
        parity: heptgon_serial::Parity::None,
        stop_bits: 1,
    };
    let mut o = options("unused:1");
    o.serial = Some(line);
    check_values(o).await;
}
