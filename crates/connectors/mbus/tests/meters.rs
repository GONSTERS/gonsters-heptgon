//! The connector against the test meters (`testenv/simulators/mbus`) and in-process ones.
//!
//! The first runs only when `HEPTGON_TEST_MBUS` is `host:port`. With `HEPTGON_REQUIRE_SIMS=1` a
//! missing server is a failure, not a skip.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod mock;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_mbus::{MbusConnector, MbusOptions};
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
            AssetPath::parse(&h, "meters").unwrap(),
            PointPath::parse(path).unwrap(),
        ),
        address: address.into(),
        data_type: ty,
        interval: Duration::from_millis(100),
    }
}

fn standard() -> Vec<PointSpec> {
    vec![
        spec("energy", "1:0", DataType::UInt64),
        spec("temp", "1:1", DataType::Float64),
        spec("volume", "1:2", DataType::Float64),
        spec("volts", "2:0", DataType::Float64),
        spec("power", "2:1", DataType::Int32),
    ]
}

fn options(host: &str, port: u16) -> MbusOptions {
    MbusOptions {
        serial: None,
        host: host.into(),
        port,
        timeout: Duration::from_secs(2),
    }
}

async fn check_values(o: MbusOptions) {
    let mut pts = standard();
    pts.push(spec("gone", "1:9", DataType::Float64));
    pts.push(spec("frac", "1:1", DataType::Int32));
    pts.push(spec("absent", "7:0", DataType::Float64));
    let mut c = MbusConnector::new(o, &pts).unwrap();
    c.connect().await.unwrap();
    for _ in 0..3 {
        let r = c.read(&pts).await.unwrap();
        let values: Vec<_> = r[..5].iter().filter_map(|x| x.value.clone()).collect();
        assert_eq!(
            values,
            [
                Value::U64(12345),
                Value::F64(21.5),
                Value::F64(12.34),
                Value::F64(229.4),
                Value::I32(-1500),
            ],
            "{r:?}"
        );
        assert_eq!(r[0].quality, Quality::Good);
        assert_eq!(r[3].quality, Quality::Uncertain, "meter 2 reports trouble");
        assert_eq!(r[5].reason, Some(QualityReason::SourceReported));
        assert_eq!(r[6].reason, Some(QualityReason::TypeMismatch));
        assert_eq!(r[7].reason, Some(QualityReason::Timeout), "no meter 7");
    }
}

#[tokio::test]
async fn reads_from_the_test_meters() {
    let Ok(v) = std::env::var("HEPTGON_TEST_MBUS") else {
        assert!(
            std::env::var("HEPTGON_REQUIRE_SIMS").is_err(),
            "HEPTGON_REQUIRE_SIMS is set but HEPTGON_TEST_MBUS is not"
        );
        return;
    };
    let (h, p) = v.rsplit_once(':').expect("host:port");
    check_values(options(h, p.parse().unwrap())).await;
}

#[tokio::test]
async fn only_link_reset_and_data_requests_are_sent() {
    let mock = Mock::start().await;
    check_values(options("127.0.0.1", mock.port)).await;
    let controls = mock.controls();
    assert!(controls.iter().all(|c| matches!(c, 0x40 | 0x5B | 0x7B)));
    assert!(
        controls.contains(&0x5B) && controls.contains(&0x7B),
        "FCB toggles"
    );
}

#[tokio::test]
async fn faults_are_errors_and_the_connector_recovers() {
    for fault in [Fault::Garbage, Fault::Silent, Fault::Close] {
        let mock = Mock::start().await;
        let mut c = MbusConnector::new(options("127.0.0.1", mock.port), &standard()).unwrap();
        c.connect().await.unwrap();
        mock.set(Some(fault));
        assert!(c.read(&standard()).await.is_err(), "{fault:?}");
        assert!(matches!(
            c.read(&standard()).await,
            Err(ConnectorError::Connect(_))
        ));
        mock.set(None);
        c.connect().await.unwrap();
        assert!(c.read(&standard()).await.unwrap()[0].value.is_some());
    }
}

#[tokio::test]
async fn conformance() {
    let mock = Mock::start().await;
    let o = options("127.0.0.1", mock.port);
    // Meter 1 only: the suite wants good readings, and meter 2 reports trouble.
    let points = standard()[..3].to_vec();
    let c = MbusConnector::new(o.clone(), &points).unwrap();
    check_basic(c, points.clone()).await.unwrap();
    let c = MbusConnector::new(o, &points).unwrap();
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
        points,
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
        baud: 2400,
        parity: heptgon_serial::Parity::Even,
        stop_bits: 1,
    };
    let mut o = options("unused", 1);
    o.serial = Some(line);
    check_values(o).await;
}
