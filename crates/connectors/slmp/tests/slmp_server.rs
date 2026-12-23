//! The connector against an in-process SLMP server: devices and types, refusals, faults
//! (garbage, silence, closed socket, cancelled read). Read-only: the server records every command.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod mock;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_sdk::conformance::{check_basic, check_outage_cycle};
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec, Settings};
use heptgon_connector_slmp::SlmpConnector;
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};
use mock::{CLOSE, END_CODE, GARBAGE, PLAIN, Plc, SILENT};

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
        spec("real", "D0", DataType::Float32),
        spec("int", "D2", DataType::Int16),
        spec("word", "D3", DataType::UInt16),
        spec("dint", "D4", DataType::Int32),
        spec("dword", "D6", DataType::UInt32),
        spec("text", "D8/8", DataType::String),
        spec("wbit", "D12.2", DataType::Bool),
        spec("m0", "M0", DataType::Bool),
        spec("m1", "M1", DataType::Bool),
        spec("m2", "M2", DataType::Bool),
        spec("x1f", "X1F", DataType::Bool),
    ]
}

#[tokio::test]
async fn reads_every_type() {
    let plc = Plc::start().await;
    let pts = standard();
    let mut c = SlmpConnector::new(plc.options(), &pts).unwrap();
    c.connect().await.unwrap();
    let r = c.read(&pts).await.unwrap();
    let values: Vec<_> = r.iter().map(|x| x.value.clone().unwrap()).collect();
    assert_eq!(
        values,
        [
            Value::F32(12.5),
            Value::I16(-1234),
            Value::U16(65000),
            Value::I32(-100_000),
            Value::U32(4_000_000_000),
            Value::String("hello".into()),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(true),
        ]
    );
    assert!(r.iter().all(|x| x.quality == Quality::Good));
    // D (one block), M (one block), X: three batch reads.
    assert_eq!(plc.shared.commands.lock().unwrap().len(), 3);
    c.disconnect().await;
}

#[tokio::test]
async fn a_refused_point_does_not_spoil_its_neighbours() {
    let plc = Plc::start().await;
    let pts = vec![
        spec("a", "D1020", DataType::Int16),
        spec("b", "D1022", DataType::Int16),
        spec("c", "D1024", DataType::Int16),
        spec("far", "D5000", DataType::Int16),
    ];
    let mut c = SlmpConnector::new(plc.options(), &pts).unwrap();
    c.connect().await.unwrap();
    let r = c.read(&pts).await.unwrap();
    let bad = (Quality::Bad, Some(QualityReason::SourceReported));
    assert_eq!(r[0].quality, Quality::Good);
    assert_eq!(r[1].quality, Quality::Good);
    assert_eq!((r[2].quality, r[2].reason), bad);
    assert_eq!((r[3].quality, r[3].reason), bad);
    assert_eq!(r[3].value, None);

    // An end code on everything makes points bad and keeps the connection.
    plc.shared.mode.store(END_CODE, Ordering::Relaxed);
    let r = c.read(&pts).await.unwrap();
    assert!(r.iter().all(|x| (x.quality, x.reason) == bad));
    plc.shared.mode.store(PLAIN, Ordering::Relaxed);
    assert_eq!(c.read(&pts).await.unwrap()[0].quality, Quality::Good);
    assert_eq!(plc.shared.connections.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn faults_fail_the_call_with_the_right_error_and_drop_the_link() {
    let plc = Plc::start().await;
    let pts = [spec("real", "D0", DataType::Float32)];
    for (mode, kind) in [
        (GARBAGE, "protocol"),
        (SILENT, "timeout"),
        (CLOSE, "connect"),
    ] {
        let mut o = plc.options();
        o.timeout = Duration::from_millis(400);
        let mut c = SlmpConnector::new(o, &pts).unwrap();
        c.connect().await.unwrap();
        plc.shared.mode.store(mode, Ordering::Relaxed);
        let e = c.read(&pts).await.unwrap_err();
        match kind {
            "protocol" => assert!(matches!(e, ConnectorError::Protocol(_)), "{e:?}"),
            "timeout" => assert!(matches!(e, ConnectorError::Timeout(_)), "{e:?}"),
            _ => assert!(matches!(e, ConnectorError::Connect(_)), "{e:?}"),
        }
        plc.shared.mode.store(PLAIN, Ordering::Relaxed);
        assert!(c.read(&pts).await.is_err(), "no link after a fault");
        c.connect().await.unwrap();
        assert_eq!(c.read(&pts).await.unwrap()[0].value, Some(Value::F32(12.5)));
    }
}

#[tokio::test]
async fn a_cancelled_read_drops_the_link() {
    let plc = Plc::start().await;
    let pts = [spec("real", "D0", DataType::Float32)];
    let mut c = SlmpConnector::new(plc.options(), &pts).unwrap();
    c.connect().await.unwrap();
    plc.shared.mode.store(SILENT, Ordering::Relaxed);
    let cancelled = tokio::time::timeout(Duration::from_millis(100), c.read(&pts)).await;
    assert!(cancelled.is_err());
    plc.shared.mode.store(PLAIN, Ordering::Relaxed);
    assert!(matches!(
        c.read(&pts).await,
        Err(ConnectorError::Connect(_))
    ));
}

#[tokio::test]
async fn addresses_are_checked_before_anything_starts() {
    let plc = Plc::start().await;
    let e = SlmpConnector::new(plc.options(), &[spec("a", "D1", DataType::Bool)]).unwrap_err();
    assert!(matches!(e, ConnectorError::Config(m) if m.contains("plc1/a")));
}

#[tokio::test]
async fn the_connector_only_ever_sends_batch_read() {
    let plc = Plc::start().await;
    let pts = standard();
    let mut c = SlmpConnector::new(plc.options(), &pts).unwrap();
    c.connect().await.unwrap();
    c.read(&pts).await.unwrap();
    let seen = plc.shared.commands.lock().unwrap().clone();
    assert!(!seen.is_empty());
    assert!(
        seen.iter().all(|(c, s)| *c == 0x0401 && *s <= 1),
        "{seen:?}"
    );
    assert!(!c.capabilities().write());
}

#[tokio::test]
async fn conformance_basic() {
    let plc = Plc::start().await;
    let pts = standard();
    check_basic(SlmpConnector::new(plc.options(), &pts).unwrap(), pts)
        .await
        .unwrap();
}

#[tokio::test]
async fn conformance_outage_cycle() {
    let plc = Arc::new(Mutex::new(Plc::start().await));
    let pts = standard();
    let c = SlmpConnector::new(plc.lock().unwrap().options(), &pts).unwrap();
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
        pts,
        settings,
        move || p1.lock().unwrap().stop(),
        move || p2.lock().unwrap().listen(),
    )
    .await
    .unwrap();
}

#[test]
fn no_write_or_control_command_in_the_shipped_source() {
    let sources = [
        include_str!("../src/address.rs"),
        include_str!("../src/frame.rs"),
        include_str!("../src/lib.rs"),
        include_str!("../src/link.rs"),
        include_str!("../src/plan.rs"),
    ];
    // Batch, random, block and label writes; remote run, stop, pause, latch clear, reset.
    for code in [
        "0x1401", "0x1402", "0x1406", "0x141B", "0x1001", "0x1002", "0x1003", "0x1005", "0x1006",
    ] {
        assert!(sources.iter().all(|s| !s.contains(code)), "{code}");
    }
}
