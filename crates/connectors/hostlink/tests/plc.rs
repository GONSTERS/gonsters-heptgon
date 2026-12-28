//! The connector against the test server (`testenv/simulators/hostlink`) and an in-process one.
//! Read-only: the in-process server records every command.
//!
//! The first test runs only when `HEPTGON_TEST_HOSTLINK` is `host:port`. With
//! `HEPTGON_REQUIRE_SIMS=1` a missing variable is a failure.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod mock;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_hostlink::{HostlinkConnector, HostlinkOptions};
use heptgon_connector_sdk::conformance::{check_basic, check_outage_cycle};
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec, Settings};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};
use mock::{Mode, Plc};

fn spec(path: &str, address: &str, ty: DataType) -> PointSpec {
    let h = Hierarchy::new(&[Level::Asset]).unwrap();
    PointSpec {
        id: PointId::new(
            AssetPath::parse(&h, "plc1").unwrap(),
            PointPath::parse(path).unwrap(),
        ),
        address: address.into(),
        data_type: ty,
        interval: Duration::from_millis(100),
    }
}

fn standard() -> Vec<PointSpec> {
    vec![
        spec("real", "DM0", DataType::Float32),
        spec("int", "DM2", DataType::Int16),
        spec("word", "DM3", DataType::UInt16),
        spec("dint", "DM4", DataType::Int32),
        spec("dword", "DM6", DataType::UInt32),
        spec("dbit", "DM11.2", DataType::Bool),
        spec("hex", "W1F", DataType::UInt16),
        spec("m0", "MR100", DataType::Bool),
        spec("m1", "MR101", DataType::Bool),
        spec("m2", "MR102", DataType::Bool),
    ]
}

fn options(host: &str, port: u16) -> HostlinkOptions {
    HostlinkOptions {
        serial: None,
        host: host.into(),
        port,
        timeout: Duration::from_secs(2),
    }
}

async fn check_values(o: HostlinkOptions) {
    let mut pts = standard();
    pts.push(spec("beyond", "DM5000", DataType::Int16));
    let mut c = HostlinkConnector::new(o, &pts).unwrap();
    c.connect().await.unwrap();
    let r = c.read(&pts).await.unwrap();
    let values: Vec<_> = r[..10].iter().filter_map(|x| x.value.clone()).collect();
    assert_eq!(
        values,
        [
            Value::F32(12.5),
            Value::I16(-1234),
            Value::U16(65000),
            Value::I32(-100_000),
            Value::U32(4_000_000_000),
            Value::Bool(true),
            Value::U16(31),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true),
        ],
        "{r:?}"
    );
    assert_eq!(
        (r[10].quality, r[10].reason),
        (Quality::Bad, Some(QualityReason::SourceReported))
    );
}

#[tokio::test]
async fn reads_from_the_test_server() {
    let Ok(v) = std::env::var("HEPTGON_TEST_HOSTLINK") else {
        assert!(
            std::env::var("HEPTGON_REQUIRE_SIMS").is_err(),
            "HEPTGON_REQUIRE_SIMS is set but HEPTGON_TEST_HOSTLINK is not"
        );
        return;
    };
    let (h, p) = v.rsplit_once(':').expect("host:port");
    check_values(options(h, p.parse().unwrap())).await;
}

#[tokio::test]
async fn only_consecutive_reads_are_sent() {
    let plc = Plc::start().await;
    check_values(options("127.0.0.1", plc.port)).await;
    let seen = plc.commands();
    assert!(
        !seen.is_empty() && seen.iter().all(|c| c.starts_with("RDS ")),
        "{seen:?}"
    );
}

#[tokio::test]
async fn faults_fail_the_call_and_drop_the_link() {
    for mode in [Mode::Garbage, Mode::Silent, Mode::Twice] {
        let plc = Plc::start().await;
        let pts = [spec("real", "DM0", DataType::Float32)];
        let mut o = options("127.0.0.1", plc.port);
        o.timeout = Duration::from_millis(400);
        let mut c = HostlinkConnector::new(o, &pts).unwrap();
        c.connect().await.unwrap();
        plc.set(mode);
        assert!(c.read(&pts).await.is_err(), "{mode:?}");
        plc.set(Mode::Plain);
        assert!(matches!(
            c.read(&pts).await,
            Err(ConnectorError::Connect(_))
        ));
        c.connect().await.unwrap();
        assert_eq!(c.read(&pts).await.unwrap()[0].value, Some(Value::F32(12.5)));
    }
}

#[tokio::test]
async fn bad_addresses_stop_the_connector_before_it_starts() {
    let e = HostlinkConnector::new(options("127.0.0.1", 1), &[spec("a", "DM1", DataType::Bool)])
        .unwrap_err();
    assert!(matches!(e, ConnectorError::Config(m) if m.contains("plc1/a")));
}

#[tokio::test]
async fn conformance() {
    let plc = Arc::new(Mutex::new(Plc::start().await));
    let port = plc.lock().unwrap().port;
    let points = standard();
    let c = HostlinkConnector::new(options("127.0.0.1", port), &points).unwrap();
    check_basic(c, points.clone()).await.unwrap();
    let c = HostlinkConnector::new(options("127.0.0.1", port), &points).unwrap();
    assert!(!c.capabilities().write());
    let settings = Settings {
        connect_timeout: Duration::from_secs(2),
        read_timeout: Duration::from_secs(2),
        initial_backoff: Duration::from_millis(100),
        max_backoff: Duration::from_millis(400),
        degraded_after: 1,
        ..Settings::default()
    };
    let (p1, p2) = (plc.clone(), plc.clone());
    check_outage_cycle(
        c,
        points,
        settings,
        move || p1.lock().unwrap().stop(),
        move || p2.lock().unwrap().listen(),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn reads_over_a_serial_line() {
    let plc = Plc::start().await;
    let line = heptgon_serial::Line {
        device: plc.serial(),
        baud: 9600,
        parity: heptgon_serial::Parity::Even,
        stop_bits: 1,
    };
    let mut o = options("unused", 1);
    o.serial = Some(line);
    check_values(o).await;
    assert_eq!(plc.commands().first().map(String::as_str), Some("CR"));
}
