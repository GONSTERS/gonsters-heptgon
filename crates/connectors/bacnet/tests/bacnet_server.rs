//! The connector against an in-process BACnet/IP device: types, status flags, refusals, loss and
//! faults. Read-only: the device records every service.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod mock;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_bacnet::BacnetConnector;
use heptgon_connector_sdk::conformance::{check_basic, check_outage_cycle};
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec, Settings};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};
use mock::{Device, GARBAGE, LOSSY, PLAIN, SILENT};

fn spec(path: &str, address: &str, ty: DataType) -> PointSpec {
    let h = Hierarchy::new(&[Level::Asset]).unwrap();
    PointSpec {
        id: PointId::new(
            AssetPath::parse(&h, "ahu1").unwrap(),
            PointPath::parse(path).unwrap(),
        ),
        address: address.into(),
        data_type: ty,
        interval: Duration::from_millis(100),
    }
}

fn standard() -> Vec<PointSpec> {
    vec![
        spec("temp", "analog-input:1", DataType::Float32),
        spec("set", "av:1", DataType::Int32),
        spec("fan", "bi:1", DataType::Bool),
        spec("mode", "mi:1", DataType::UInt32),
        spec("name", "analog-value:9", DataType::String),
    ]
}

#[tokio::test]
async fn reads_types_and_status_flags() {
    let dev = Device::start().await;
    let mut pts = standard();
    pts.push(spec("faulty", "ai:2", DataType::Float32));
    pts.push(spec("oos", "ai:3", DataType::Float32));
    pts.push(spec("gone", "ai:99", DataType::Float32));
    pts.push(spec("wrong", "ai:1", DataType::Int32));
    let mut c = BacnetConnector::new(dev.options(), &pts).unwrap();
    c.connect().await.unwrap();
    let r = c.read(&pts).await.unwrap();
    let values: Vec<_> = r[..5].iter().map(|x| x.value.clone().unwrap()).collect();
    assert_eq!(
        values,
        [
            Value::F32(12.5),
            Value::I32(-1234),
            Value::Bool(true),
            Value::U32(3),
            Value::String("hello".into()),
        ]
    );
    let bad = (Quality::Bad, Some(QualityReason::SourceReported));
    assert_eq!((r[5].quality, r[5].reason), bad);
    assert_eq!(
        (r[6].quality, r[6].value.clone()),
        (Quality::Uncertain, Some(Value::F32(2.0)))
    );
    assert_eq!((r[7].quality, r[7].reason), bad);
    assert_eq!(r[8].reason, Some(QualityReason::TypeMismatch));
    let seen = dev.shared.services.lock().unwrap().clone();
    assert!(seen.iter().all(|s| [12, 14].contains(s)), "{seen:?}");
    assert!(!c.capabilities().write());
}

#[tokio::test]
async fn a_lost_datagram_is_asked_again() {
    let dev = Device::start().await;
    let pts = [spec("temp", "ai:1", DataType::Float32)];
    let mut c = BacnetConnector::new(dev.options(), &pts).unwrap();
    dev.shared.mode.store(LOSSY, Ordering::Relaxed);
    c.connect().await.unwrap();
    assert_eq!(c.read(&pts).await.unwrap()[0].value, Some(Value::F32(12.5)));
}

#[tokio::test]
async fn a_silent_or_broken_device_fails_the_call() {
    let dev = Device::start().await;
    let pts = [spec("temp", "ai:1", DataType::Float32)];
    for mode in [SILENT, GARBAGE] {
        let mut c = BacnetConnector::new(dev.options(), &pts).unwrap();
        c.connect().await.unwrap();
        dev.shared.mode.store(mode, Ordering::Relaxed);
        let e = c.read(&pts).await.unwrap_err();
        if mode == SILENT {
            assert!(matches!(e, ConnectorError::Timeout(_)), "{e:?}");
            assert!(matches!(c.connect().await, Err(ConnectorError::Timeout(_))));
        } else {
            assert!(matches!(e, ConnectorError::Protocol(_)), "{e:?}");
        }
        dev.shared.mode.store(PLAIN, Ordering::Relaxed);
        c.connect().await.unwrap();
        assert_eq!(c.read(&pts).await.unwrap()[0].value, Some(Value::F32(12.5)));
    }
}

#[tokio::test]
async fn bad_addresses_stop_the_connector_before_it_starts() {
    let dev = Device::start().await;
    for a in ["ai", "xx:1", "ai:4194303", "ai:-1"] {
        let e =
            BacnetConnector::new(dev.options(), &[spec("a", a, DataType::Float32)]).unwrap_err();
        assert!(matches!(e, ConnectorError::Config(_)));
    }
}

#[tokio::test]
async fn conformance_basic() {
    let dev = Device::start().await;
    let pts = standard();
    check_basic(BacnetConnector::new(dev.options(), &pts).unwrap(), pts)
        .await
        .unwrap();
}

#[tokio::test]
async fn conformance_outage_cycle() {
    let dev = Arc::new(Mutex::new(Device::start().await));
    let pts = standard();
    let c = BacnetConnector::new(dev.lock().unwrap().options(), &pts).unwrap();
    let settings = Settings {
        connect_timeout: Duration::from_secs(2),
        read_timeout: Duration::from_secs(2),
        initial_backoff: Duration::from_millis(100),
        max_backoff: Duration::from_millis(400),
        degraded_after: 1,
        ..Settings::default()
    };
    let (p1, p2) = (dev.clone(), dev.clone());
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
