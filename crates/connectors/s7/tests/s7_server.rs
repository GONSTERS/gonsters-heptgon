//! The connector against an in-process S7 server: the memory map, block planning, PDU limits,
//! refusals, and faults (garbage, silence, closed socket, wrong reference). Read-only: the server
//! records every function code it receives.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod mock;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_s7::{S7Connector, S7Options};
use heptgon_connector_sdk::conformance::{check_basic, check_outage_cycle};
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec, Settings};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};
use mock::{CLOSE, GARBAGE, HEADER_ERROR, PLAIN, Plc, SILENT, WRONG_REFERENCE};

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
        spec("real", "DB1.DBD0", DataType::Float32),
        spec("int", "DB1.DBW4", DataType::Int16),
        spec("word", "DB1.DBW6", DataType::UInt16),
        spec("dint", "DB1.DBD8", DataType::Int32),
        spec("dword", "DB1.DBD12", DataType::UInt32),
        spec("bit0", "DB1.DBX16.0", DataType::Bool),
        spec("bit1", "DB1.DBX16.1", DataType::Bool),
        spec("text", "DB1.DBB20/8", DataType::String),
        spec("mw0", "MW0", DataType::Int16),
        spec("i01", "I0.1", DataType::Bool),
        spec("i02", "I0.2", DataType::Bool),
        spec("q00", "Q0.0", DataType::Bool),
    ]
}

#[tokio::test]
async fn reads_every_area_and_type() {
    let plc = Plc::start(480).await;
    let pts = standard();
    let mut c = S7Connector::new(plc.options(), &pts).unwrap();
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
            Value::Bool(true),
            Value::Bool(false),
            Value::String("hello".into()),
            Value::I16(77),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true),
        ]
    );
    assert!(r.iter().all(|x| x.quality == Quality::Good));
    c.disconnect().await;
}

#[tokio::test]
async fn neighbouring_points_share_a_block() {
    let plc = Plc::start(480).await;
    let pts = standard();
    let mut c = S7Connector::new(plc.options(), &pts).unwrap();
    c.connect().await.unwrap();
    c.read(&pts).await.unwrap();
    // DB1 (one block), M, I, Q: four items in one request.
    assert_eq!(*plc.reads.lock().unwrap(), vec![4]);
}

#[tokio::test]
async fn a_small_pdu_splits_the_read_into_requests_that_fit() {
    let plc = Plc::start(240).await;
    let mut o = plc.options();
    o.pdu_size = 240;
    // 30 points of 10 bytes, far enough apart that each is its own block.
    let pts: Vec<_> = (0..30)
        .map(|i| {
            spec(
                &format!("p{i}"),
                &format!("DB1.DBB{}", i * 8),
                DataType::UInt8,
            )
        })
        .collect();
    plc.mem.lock().unwrap().get_mut(&(0x84, 1)).unwrap()[0] = 9;
    let mut c = S7Connector::new(o, &pts).unwrap();
    c.connect().await.unwrap();
    let r = c.read(&pts).await.unwrap();
    assert_eq!(r[0].value, Some(Value::U8(9)));
    assert!(r.iter().all(|x| x.quality == Quality::Good));
    assert!(plc.reads.lock().unwrap().iter().all(|n| *n <= 20));
}

#[tokio::test]
async fn a_refused_point_does_not_spoil_its_neighbours() {
    let plc = Plc::start(480).await;
    let pts = vec![
        spec("real", "DB1.DBD0", DataType::Float32),
        // Past the end of DB1 (256 bytes): refused, though it is a neighbour of nothing else.
        spec("gone", "DB1.DBW300", DataType::Int16),
        spec("nodb", "DB99.DBW0", DataType::Int16),
        spec("mw0", "MW0", DataType::Int16),
        spec("bad", "DB1.DBD1.5", DataType::Float32),
    ];
    let c = {
        let mut c = S7Connector::new(plc.options(), &pts[..4]).unwrap();
        c.connect().await.unwrap();
        c
    };
    let r = c.read(&pts).await.unwrap();
    assert_eq!(r[0].value, Some(Value::F32(12.5)));
    assert_eq!(r[1].value, None);
    assert_eq!(
        (r[1].quality, r[1].reason),
        (Quality::Bad, Some(QualityReason::SourceReported))
    );
    assert_eq!(
        (r[2].quality, r[2].reason),
        (Quality::Bad, Some(QualityReason::SourceReported))
    );
    assert_eq!(r[3].value, Some(Value::I16(77)));
    assert_eq!(
        (r[4].quality, r[4].reason),
        (Quality::Bad, Some(QualityReason::ConfigError))
    );
}

#[tokio::test]
async fn one_refused_point_in_a_merged_block_leaves_the_others_good() {
    let plc = Plc::start(480).await;
    // 252..260 straddles the end of DB1: the merged block is refused, the singles are not all.
    let pts = vec![
        spec("a", "DB1.DBW250", DataType::Int16),
        spec("b", "DB1.DBW254", DataType::Int16),
        spec("c", "DB1.DBW256", DataType::Int16),
    ];
    let mut c = S7Connector::new(plc.options(), &pts).unwrap();
    c.connect().await.unwrap();
    let r = c.read(&pts).await.unwrap();
    assert_eq!(r[0].quality, Quality::Good);
    assert_eq!(r[1].quality, Quality::Good);
    assert_eq!(
        (r[2].quality, r[2].reason),
        (Quality::Bad, Some(QualityReason::SourceReported))
    );
}

#[tokio::test]
async fn settings_and_addresses_are_checked_before_anything_starts() {
    let plc = Plc::start(480).await;
    let ok = plc.options();
    let one = [spec("a", "DB1.DBD0", DataType::Float32)];
    for bad in [
        S7Options {
            rack: 8,
            ..ok.clone()
        },
        S7Options {
            slot: 32,
            ..ok.clone()
        },
        S7Options {
            pdu_size: 100,
            ..ok.clone()
        },
    ] {
        assert!(matches!(
            S7Connector::new(bad, &one),
            Err(ConnectorError::Config(_))
        ));
    }
    for (a, t) in [
        ("DB1.DBD0", DataType::Int16),
        ("DB1.DBB0/300", DataType::String),
        ("nonsense", DataType::Bool),
    ] {
        let e = S7Connector::new(ok.clone(), &[spec("a", a, t)]).unwrap_err();
        assert!(
            matches!(e, ConnectorError::Config(m) if m.contains("point 'plc1/a'") || m.contains("a"))
        );
    }
}

#[tokio::test]
async fn a_pdu_the_plc_lowers_is_enforced_for_points_that_no_longer_fit() {
    let plc = Plc::start(240).await;
    // 222 characters need 224 bytes: fine for the 480 we ask for, too big for the 240 the PLC grants (room for 222).
    let pts = [spec("long", "DB1.DBB0/222", DataType::String)];
    let mut o = plc.options();
    o.pdu_size = 480;
    let mut c = S7Connector::new(o, &pts).unwrap();
    let e = c.connect().await.unwrap_err();
    assert!(e.to_string().contains("PDU of 240"), "{e}");
    // Tried again: whoever answered once for the PLC must not stop the connection for good.
    assert!(!e.is_permanent());
}

#[tokio::test]
async fn faults_fail_the_call_with_the_right_error_and_never_panic() {
    let plc = Plc::start(480).await;
    let pts = [spec("real", "DB1.DBD0", DataType::Float32)];
    for (mode, check) in [
        (GARBAGE, "protocol"),
        (WRONG_REFERENCE, "protocol"),
        (SILENT, "timeout"),
        (CLOSE, "connect"),
    ] {
        let mut o = plc.options();
        o.timeout = Duration::from_millis(400);
        let mut c = S7Connector::new(o, &pts).unwrap();
        c.connect().await.unwrap();
        plc.mode.store(mode, Ordering::Relaxed);
        let e = c.read(&pts).await.unwrap_err();
        match check {
            "protocol" => assert!(matches!(e, ConnectorError::Protocol(_)), "{e:?}"),
            "timeout" => assert!(matches!(e, ConnectorError::Timeout(_)), "{e:?}"),
            _ => assert!(matches!(e, ConnectorError::Connect(_)), "{e:?}"),
        }
        // The broken link is gone; a fresh connect works again.
        plc.mode.store(PLAIN, Ordering::Relaxed);
        assert!(c.read(&pts).await.is_err(), "no link after a fault");
        c.connect().await.unwrap();
        assert_eq!(c.read(&pts).await.unwrap()[0].value, Some(Value::F32(12.5)));
    }
}

#[tokio::test]
async fn a_whole_request_refused_makes_its_points_bad_and_keeps_the_link() {
    let plc = Plc::start(480).await;
    let pts = standard();
    let mut c = S7Connector::new(plc.options(), &pts).unwrap();
    c.connect().await.unwrap();
    plc.mode.store(HEADER_ERROR, Ordering::Relaxed);
    let r = c.read(&pts).await.unwrap();
    assert!(
        r.iter()
            .all(|x| (x.quality, x.reason) == (Quality::Bad, Some(QualityReason::SourceReported)))
    );
    plc.mode.store(PLAIN, Ordering::Relaxed);
    assert!(
        c.read(&pts)
            .await
            .unwrap()
            .iter()
            .all(|x| x.quality == Quality::Good)
    );
    assert_eq!(
        plc.connections.load(Ordering::Relaxed),
        1,
        "same connection"
    );
}

#[tokio::test]
async fn the_connector_only_ever_sends_setup_and_read() {
    let plc = Plc::start(480).await;
    let pts = standard();
    let mut c = S7Connector::new(plc.options(), &pts).unwrap();
    c.connect().await.unwrap();
    for _ in 0..3 {
        c.read(&pts).await.unwrap();
    }
    let seen = plc.functions.lock().unwrap().clone();
    assert!(seen.iter().all(|f| *f == 240 || *f == 4), "{seen:?}");
    assert!(seen.contains(&240) && seen.contains(&4));
    assert!(!c.capabilities().write());
}

#[tokio::test]
async fn conformance_basic() {
    let plc = Plc::start(480).await;
    let pts = standard();
    check_basic(S7Connector::new(plc.options(), &pts).unwrap(), pts)
        .await
        .unwrap();
}

#[tokio::test]
async fn conformance_outage_cycle() {
    let plc = Arc::new(Mutex::new(Plc::start(480).await));
    let pts = standard();
    let c = S7Connector::new(plc.lock().unwrap().options(), &pts).unwrap();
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
