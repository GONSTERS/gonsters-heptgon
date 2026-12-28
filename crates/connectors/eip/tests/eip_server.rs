//! The connector against an in-process EtherNet/IP server: tags and types, packing, routing,
//! refusals, faults. Read-only: the server records every CIP service.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod mock;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_eip::{EipConnector, EipOptions};
use heptgon_connector_sdk::conformance::{check_basic, check_outage_cycle};
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec, Settings};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};
use mock::{CLOSE, GARBAGE, PLAIN, Plc, SILENT};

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
        spec("real", "Real", DataType::Float32),
        spec("int", "Int", DataType::Int16),
        spec("dint", "Dint", DataType::Int32),
        spec("lint", "Lint", DataType::Int64),
        spec("lreal", "Lreal", DataType::Float64),
        spec("flag", "Flag", DataType::Bool),
        spec("bit", "Word.9", DataType::Bool),
        spec("name", "Name", DataType::String),
        spec("elem", "Line[3].Count", DataType::Int32),
        spec("prog", "Program:Main.Speed", DataType::Int16),
    ]
}

fn expected() -> Vec<Value> {
    vec![
        Value::F32(12.5),
        Value::I16(-1234),
        Value::I32(-100_000),
        Value::I64(-5_000_000_000),
        Value::F64(2.25),
        Value::Bool(true),
        Value::Bool(true),
        Value::String("hello".into()),
        Value::I32(77),
        Value::I16(1500),
    ]
}

#[tokio::test]
async fn reads_every_type_direct_and_routed() {
    for slot in [None, Some(0)] {
        let plc = Plc::start().await;
        let pts = standard();
        let o = EipOptions {
            slot,
            ..plc.options()
        };
        let mut c = EipConnector::new(o, &pts).unwrap();
        c.connect().await.unwrap();
        let r = c.read(&pts).await.unwrap();
        let values: Vec<_> = r.iter().map(|x| x.value.clone().unwrap()).collect();
        assert_eq!(values, expected(), "slot {slot:?}");
        // All ten fit one Multiple Service Packet.
        assert_eq!(plc.shared.requests.load(Ordering::Relaxed), 1);
        assert_eq!(
            plc.shared.services.lock().unwrap().contains(&0x52),
            slot.is_some()
        );
        c.disconnect().await;
    }
}

#[tokio::test]
async fn a_missing_tag_or_wrong_type_spoils_only_itself() {
    let plc = Plc::start().await;
    let pts = vec![
        spec("a", "Int", DataType::Int16),
        spec("b", "Nothing", DataType::Int16),
        spec("c", "Real", DataType::Int16),
    ];
    let mut c = EipConnector::new(plc.options(), &pts).unwrap();
    c.connect().await.unwrap();
    let r = c.read(&pts).await.unwrap();
    assert_eq!(r[0].value, Some(Value::I16(-1234)));
    assert_eq!(
        (r[1].quality, r[1].reason),
        (Quality::Bad, Some(QualityReason::SourceReported))
    );
    assert_eq!(
        (r[2].quality, r[2].reason),
        (Quality::Bad, Some(QualityReason::TypeMismatch))
    );
    let alone = c.read(&pts[1..2]).await.unwrap();
    assert_eq!(alone[0].reason, Some(QualityReason::SourceReported));
}

#[tokio::test]
async fn faults_fail_the_call_and_drop_the_session() {
    let plc = Plc::start().await;
    let pts = [spec("real", "Real", DataType::Float32)];
    for mode in [GARBAGE, SILENT, CLOSE] {
        let o = EipOptions {
            timeout: Duration::from_millis(400),
            ..plc.options()
        };
        let mut c = EipConnector::new(o, &pts).unwrap();
        c.connect().await.unwrap();
        plc.shared.mode.store(mode, Ordering::Relaxed);
        let e = c.read(&pts).await.unwrap_err();
        match mode {
            GARBAGE => assert!(matches!(e, ConnectorError::Protocol(_)), "{e:?}"),
            SILENT => assert!(matches!(e, ConnectorError::Timeout(_)), "{e:?}"),
            _ => assert!(matches!(e, ConnectorError::Connect(_)), "{e:?}"),
        }
        plc.shared.mode.store(PLAIN, Ordering::Relaxed);
        assert!(c.read(&pts).await.is_err(), "no session after a fault");
        c.connect().await.unwrap();
        assert_eq!(c.read(&pts).await.unwrap()[0].value, Some(Value::F32(12.5)));
    }
}

#[tokio::test]
async fn only_read_services_are_ever_sent() {
    let plc = Plc::start().await;
    let pts = standard();
    let o = EipOptions {
        slot: Some(0),
        ..plc.options()
    };
    let mut c = EipConnector::new(o, &pts).unwrap();
    c.connect().await.unwrap();
    c.read(&pts).await.unwrap();
    let seen = plc.shared.services.lock().unwrap().clone();
    assert!(
        seen.iter().all(|s| [0x4C, 0x0A, 0x52].contains(s)),
        "{seen:?}"
    );
    assert!(!c.capabilities().write());
}

#[tokio::test]
async fn a_browse_lists_the_readable_tags_of_every_scope() {
    for slot in [None, Some(0)] {
        let plc = Plc::start().await;
        let o = EipOptions {
            slot,
            ..plc.options()
        };
        let mut c = EipConnector::new(o, &[]).unwrap();
        c.connect().await.unwrap();
        let found: Vec<_> = c
            .browse()
            .await
            .unwrap()
            .into_iter()
            .map(|n| (n.address, n.data_type.unwrap()))
            .collect();
        assert_eq!(
            found,
            [
                ("Real".to_owned(), DataType::Float32),
                ("Name".to_owned(), DataType::String),
                ("Counts[0]".to_owned(), DataType::Int32),
                ("Program:Main.Speed".to_owned(), DataType::Int16),
            ],
            "slot {slot:?}"
        );
        let seen = plc.shared.services.lock().unwrap().clone();
        assert!(seen.iter().all(|s| [0x55, 0x52].contains(s)), "{seen:?}");
    }
}

#[tokio::test]
async fn bad_tags_stop_the_connector_before_it_starts() {
    let plc = Plc::start().await;
    let e = EipConnector::new(plc.options(), &[spec("a", "1x", DataType::Bool)]).unwrap_err();
    assert!(matches!(e, ConnectorError::Config(m) if m.contains("plc1/a")));
}

#[tokio::test]
async fn conformance_basic() {
    let plc = Plc::start().await;
    let pts = standard();
    check_basic(EipConnector::new(plc.options(), &pts).unwrap(), pts)
        .await
        .unwrap();
}

#[tokio::test]
async fn conformance_outage_cycle() {
    let plc = Arc::new(Mutex::new(Plc::start().await));
    let pts = standard();
    let c = EipConnector::new(plc.lock().unwrap().options(), &pts).unwrap();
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
