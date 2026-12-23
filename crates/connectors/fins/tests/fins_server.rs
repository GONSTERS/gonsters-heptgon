//! The connector against an in-process FINS server: areas and types over TCP and UDP, refusals,
//! faults. Read-only: the server records every command.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod mock;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_fins::{FinsConnector, Transport};
use heptgon_connector_sdk::conformance::{check_basic, check_outage_cycle};
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec, Settings};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};
use mock::{END_CODE, GARBAGE, PLAIN, Plc, SILENT, STALE_FIRST};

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
        spec("dbit", "D11.02", DataType::Bool),
        spec("c0", "CIO0.00", DataType::Bool),
        spec("c1", "CIO0.01", DataType::Bool),
        spec("c2", "CIO0.02", DataType::Bool),
    ]
}

#[tokio::test]
async fn reads_every_type_over_tcp_and_udp() {
    for transport in [Transport::Tcp, Transport::Udp] {
        let plc = Plc::start(transport).await;
        let pts = standard();
        let mut c = FinsConnector::new(plc.options(), &pts).unwrap();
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
            ],
            "{transport:?}"
        );
        // D words, the D bit, the CIO bits: three reads.
        assert_eq!(plc.shared.commands.lock().unwrap().len(), 3);
        c.disconnect().await;
    }
}

#[tokio::test]
async fn a_refused_point_does_not_spoil_its_neighbours() {
    let plc = Plc::start(Transport::Tcp).await;
    let pts = vec![
        spec("a", "D1022", DataType::Int16),
        spec("b", "D1024", DataType::Int16),
    ];
    let mut c = FinsConnector::new(plc.options(), &pts).unwrap();
    c.connect().await.unwrap();
    let r = c.read(&pts).await.unwrap();
    let bad = (Quality::Bad, Some(QualityReason::SourceReported));
    assert_eq!(r[0].quality, Quality::Good);
    assert_eq!((r[1].quality, r[1].reason), bad);
    plc.shared.mode.store(END_CODE, Ordering::Relaxed);
    assert!(
        c.read(&pts)
            .await
            .unwrap()
            .iter()
            .all(|x| (x.quality, x.reason) == bad)
    );
    plc.shared.mode.store(PLAIN, Ordering::Relaxed);
    assert_eq!(c.read(&pts).await.unwrap()[0].quality, Quality::Good);
    assert_eq!(plc.shared.connections.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn faults_fail_the_call_and_drop_the_link() {
    for transport in [Transport::Tcp, Transport::Udp] {
        let plc = Plc::start(transport).await;
        let pts = [spec("real", "D0", DataType::Float32)];
        for mode in [GARBAGE, SILENT] {
            let mut o = plc.options();
            o.timeout = Duration::from_millis(400);
            let mut c = FinsConnector::new(o, &pts).unwrap();
            c.connect().await.unwrap();
            plc.shared.mode.store(mode, Ordering::Relaxed);
            let e = c.read(&pts).await.unwrap_err();
            if mode == SILENT {
                assert!(matches!(e, ConnectorError::Timeout(_)), "{e:?}");
            } else {
                assert!(matches!(e, ConnectorError::Protocol(_)), "{e:?}");
            }
            plc.shared.mode.store(PLAIN, Ordering::Relaxed);
            assert!(c.read(&pts).await.is_err(), "no link after a fault");
            c.connect().await.unwrap();
            assert_eq!(c.read(&pts).await.unwrap()[0].value, Some(Value::F32(12.5)));
        }
    }
}

#[tokio::test]
async fn a_late_udp_answer_is_ignored() {
    let plc = Plc::start(Transport::Udp).await;
    let pts = [spec("real", "D0", DataType::Float32)];
    let mut c = FinsConnector::new(plc.options(), &pts).unwrap();
    c.connect().await.unwrap();
    plc.shared.mode.store(STALE_FIRST, Ordering::Relaxed);
    assert_eq!(c.read(&pts).await.unwrap()[0].value, Some(Value::F32(12.5)));
}

#[tokio::test]
async fn only_memory_area_read_is_ever_sent() {
    let plc = Plc::start(Transport::Tcp).await;
    let pts = standard();
    let mut c = FinsConnector::new(plc.options(), &pts).unwrap();
    c.connect().await.unwrap();
    c.read(&pts).await.unwrap();
    let seen = plc.shared.commands.lock().unwrap().clone();
    assert!(!seen.is_empty());
    assert!(seen.iter().all(|c| *c == (1, 1)), "{seen:?}");
    assert!(!c.capabilities().write());
}

#[tokio::test]
async fn bad_addresses_stop_the_connector_before_it_starts() {
    let plc = Plc::start(Transport::Tcp).await;
    let e = FinsConnector::new(plc.options(), &[spec("a", "D1", DataType::Bool)]).unwrap_err();
    assert!(matches!(e, ConnectorError::Config(m) if m.contains("plc1/a")));
}

#[tokio::test]
async fn conformance_basic() {
    let plc = Plc::start(Transport::Tcp).await;
    let pts = standard();
    check_basic(FinsConnector::new(plc.options(), &pts).unwrap(), pts)
        .await
        .unwrap();
}

#[tokio::test]
async fn conformance_outage_cycle() {
    let plc = Arc::new(Mutex::new(Plc::start(Transport::Tcp).await));
    let pts = standard();
    let c = FinsConnector::new(plc.lock().unwrap().options(), &pts).unwrap();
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
