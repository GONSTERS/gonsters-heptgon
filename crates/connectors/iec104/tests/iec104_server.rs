//! The connector against an in-process IEC 104 station: types, quality, refusals, faults.
//! Read-only: the station records the type of every data frame.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod mock;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_iec104::{Iec104Connector, Iec104Options};
use heptgon_connector_sdk::conformance::{check_basic, check_outage_cycle};
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec, Settings};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};
use mock::{CLOSE, GARBAGE, NEGATIVE, PLAIN, Plc, SILENT};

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
        spec("sp", "100", DataType::Bool),
        spec("sp2", "101", DataType::Bool),
        spec("dp", "200", DataType::Bool),
        spec("scaled", "300", DataType::Int16),
        spec("float", "400", DataType::Float32),
        spec("counter", "500", DataType::Int32),
    ]
}

#[tokio::test]
async fn reads_types_and_quality_by_interrogation() {
    let plc = Plc::start().await;
    let mut pts = standard();
    let good = pts.len();
    pts.push(spec("dpx", "201", DataType::Bool));
    pts.push(spec("invalid", "401", DataType::Float32));
    pts.push(spec("old", "402", DataType::Float32));
    pts.push(spec("missing", "999", DataType::Float32));
    pts.push(spec("wrong", "400", DataType::Int16));
    let mut c = Iec104Connector::new(plc.options(), &pts).unwrap();
    c.connect().await.unwrap();
    for _ in 0..3 {
        let r = c.read(&pts).await.unwrap();
        let values: Vec<_> = r[..good].iter().map(|x| x.value.clone().unwrap()).collect();
        assert_eq!(
            values,
            [
                Value::Bool(true),
                Value::Bool(false),
                Value::Bool(true),
                Value::I16(-1234),
                Value::F32(12.5),
                Value::I32(4711),
            ]
        );
        assert_eq!(r[6].reason, Some(QualityReason::SourceReported));
        assert_eq!((r[7].quality, r[7].value.clone()), (Quality::Bad, None));
        assert_eq!(
            (r[8].quality, r[8].value.clone()),
            (Quality::Uncertain, Some(Value::F32(2.0)))
        );
        assert_eq!(r[9].quality, Quality::Bad);
        assert_eq!(r[10].reason, Some(QualityReason::TypeMismatch));
    }
    let types = plc.shared.types.lock().unwrap().clone();
    assert_eq!(types, [100, 100, 100], "only interrogations");
    assert!(plc.shared.acks.load(Ordering::Relaxed) >= 2);
    assert!(!c.capabilities().write());
}

#[tokio::test]
async fn faults_fail_the_call_and_drop_the_link() {
    let plc = Plc::start().await;
    let pts = [spec("float", "400", DataType::Float32)];
    for mode in [GARBAGE, SILENT, CLOSE, NEGATIVE] {
        let o = Iec104Options {
            timeout: Duration::from_millis(400),
            ..plc.options()
        };
        let mut c = Iec104Connector::new(o, &pts).unwrap();
        c.connect().await.unwrap();
        plc.shared.mode.store(mode, Ordering::Relaxed);
        let e = c.read(&pts).await.unwrap_err();
        match mode {
            SILENT => assert!(matches!(e, ConnectorError::Timeout(_)), "{e:?}"),
            CLOSE => assert!(matches!(e, ConnectorError::Connect(_)), "{e:?}"),
            _ => assert!(matches!(e, ConnectorError::Protocol(_)), "{e:?}"),
        }
        plc.shared.mode.store(PLAIN, Ordering::Relaxed);
        assert!(c.read(&pts).await.is_err(), "no link after a fault");
        c.connect().await.unwrap();
        assert_eq!(c.read(&pts).await.unwrap()[0].value, Some(Value::F32(12.5)));
    }
}

#[tokio::test]
async fn bad_points_stop_the_connector_before_it_starts() {
    let plc = Plc::start().await;
    for (a, t) in [
        ("0", DataType::Bool),
        ("x", DataType::Bool),
        ("1", DataType::String),
    ] {
        let e = Iec104Connector::new(plc.options(), &[spec("a", a, t)]).unwrap_err();
        assert!(matches!(e, ConnectorError::Config(_)));
    }
}

#[tokio::test]
async fn conformance_basic() {
    let plc = Plc::start().await;
    let pts = standard();
    check_basic(Iec104Connector::new(plc.options(), &pts).unwrap(), pts)
        .await
        .unwrap();
}

#[tokio::test]
async fn conformance_outage_cycle() {
    let plc = Arc::new(Mutex::new(Plc::start().await));
    let pts = standard();
    let c = Iec104Connector::new(plc.lock().unwrap().options(), &pts).unwrap();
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
