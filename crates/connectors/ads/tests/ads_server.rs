//! The connector against an in-process ADS server: types, refusals, faults. Read-only: the server
//! records command and index group of every request.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod mock;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_ads::{AdsConnector, AdsOptions};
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
        spec("real", "MAIN.Real", DataType::Float32),
        spec("int", "MAIN.Int", DataType::Int16),
        spec("dint", "MAIN.Dint", DataType::Int32),
        spec("lreal", "MAIN.Lreal", DataType::Float64),
        spec("name", "MAIN.Name", DataType::String),
        spec("flag", "MAIN.Flag", DataType::Bool),
    ]
}

#[tokio::test]
async fn reads_every_type_and_looks_symbols_up_once() {
    let plc = Plc::start().await;
    let pts = standard();
    let mut c = AdsConnector::new(plc.options(), &pts).unwrap();
    c.connect().await.unwrap();
    for _ in 0..2 {
        let r = c.read(&pts).await.unwrap();
        let values: Vec<_> = r.iter().map(|x| x.value.clone().unwrap()).collect();
        assert_eq!(
            values,
            [
                Value::F32(12.5),
                Value::I16(-1234),
                Value::I32(-100_000),
                Value::F64(2.25),
                Value::String("hello".into()),
                Value::Bool(true),
            ]
        );
    }
    // Six lookups once, then one sum read per call. Only the two read index groups.
    let seen = plc.shared.requests.lock().unwrap().clone();
    assert_eq!(seen.len(), 8);
    assert!(
        seen.iter()
            .all(|(c, g)| *c == 9 && [0xF009, 0xF080].contains(g))
    );
    assert!(!c.capabilities().write());
}

#[tokio::test]
async fn unknown_symbols_and_wrong_types_spoil_only_themselves() {
    let plc = Plc::start().await;
    let pts = vec![
        spec("a", "MAIN.Int", DataType::Int16),
        spec("b", "MAIN.Nothing", DataType::Int16),
        spec("c", "MAIN.Real", DataType::Int16),
    ];
    let mut c = AdsConnector::new(plc.options(), &pts).unwrap();
    c.connect().await.unwrap();
    let r = c.read(&pts).await.unwrap();
    assert_eq!(r[0].value, Some(Value::I16(-1234)));
    assert_eq!(
        (r[1].quality, r[1].reason),
        (Quality::Bad, Some(QualityReason::SourceReported))
    );
    assert_eq!(r[2].reason, Some(QualityReason::TypeMismatch));
}

#[tokio::test]
async fn faults_fail_the_call_and_drop_the_link() {
    let plc = Plc::start().await;
    let pts = [spec("real", "MAIN.Real", DataType::Float32)];
    for mode in [GARBAGE, SILENT, CLOSE] {
        let o = AdsOptions {
            timeout: Duration::from_millis(400),
            ..plc.options()
        };
        let mut c = AdsConnector::new(o, &pts).unwrap();
        c.connect().await.unwrap();
        plc.shared.mode.store(mode, Ordering::Relaxed);
        let e = c.read(&pts).await.unwrap_err();
        match mode {
            GARBAGE => assert!(matches!(e, ConnectorError::Protocol(_)), "{e:?}"),
            SILENT => assert!(matches!(e, ConnectorError::Timeout(_)), "{e:?}"),
            _ => assert!(matches!(e, ConnectorError::Connect(_)), "{e:?}"),
        }
        plc.shared.mode.store(PLAIN, Ordering::Relaxed);
        assert!(c.read(&pts).await.is_err(), "no link after a fault");
        c.connect().await.unwrap();
        assert_eq!(c.read(&pts).await.unwrap()[0].value, Some(Value::F32(12.5)));
    }
}

#[tokio::test]
async fn bad_names_stop_the_connector_before_it_starts() {
    let plc = Plc::start().await;
    let e =
        AdsConnector::new(plc.options(), &[spec("a", "no spaces", DataType::Bool)]).unwrap_err();
    assert!(matches!(e, ConnectorError::Config(m) if m.contains("plc1/a")));
}

#[tokio::test]
async fn conformance_basic() {
    let plc = Plc::start().await;
    let pts = standard();
    check_basic(AdsConnector::new(plc.options(), &pts).unwrap(), pts)
        .await
        .unwrap();
}

#[tokio::test]
async fn conformance_outage_cycle() {
    let plc = Arc::new(Mutex::new(Plc::start().await));
    let pts = standard();
    let c = AdsConnector::new(plc.lock().unwrap().options(), &pts).unwrap();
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

#[tokio::test]
async fn a_browse_lists_the_readable_symbols_and_only_reads() {
    let plc = Plc::start().await;
    let mut c = AdsConnector::new(plc.options(), &[]).unwrap();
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
            ("MAIN.Real".to_owned(), DataType::Float32),
            ("MAIN.Int".to_owned(), DataType::Int16),
            ("MAIN.Dint".to_owned(), DataType::Int32),
            ("MAIN.Lreal".to_owned(), DataType::Float64),
            ("MAIN.Name".to_owned(), DataType::String),
            ("MAIN.Flag".to_owned(), DataType::Bool),
        ]
    );
    let seen = plc.shared.requests.lock().unwrap().clone();
    assert_eq!(seen, [(2, 0xF00C), (2, 0xF00B)]);
}
