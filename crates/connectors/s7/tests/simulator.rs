//! The connector against the Snap7 test server (`testenv/simulators/s7`).
//!
//! Runs only when `HEPTGON_TEST_S7` is set to `host:port` (CI and the dev setup do). With
//! `HEPTGON_REQUIRE_SIMS=1` a missing server is a failure, not a skip. A pass says the connector
//! talks to this simulator, nothing about a real PLC or about S7-1200/1500 access settings.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use heptgon_connector_s7::{S7Connector, S7Options};
use heptgon_connector_sdk::{Connector, PointSpec};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};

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

fn server() -> Option<(String, u16)> {
    match std::env::var("HEPTGON_TEST_S7") {
        Ok(v) => {
            let (h, p) = v.rsplit_once(':').expect("HEPTGON_TEST_S7 is host:port");
            Some((h.to_owned(), p.parse().unwrap()))
        }
        Err(_) => {
            assert!(
                std::env::var("HEPTGON_REQUIRE_SIMS").is_err(),
                "HEPTGON_REQUIRE_SIMS is set but HEPTGON_TEST_S7 is not"
            );
            None
        }
    }
}

#[tokio::test]
async fn reads_the_scripted_memory_of_the_snap7_server() {
    let Some((host, port)) = server() else { return };
    let points = vec![
        spec("real", "DB1.DBD0", DataType::Float32),
        spec("int", "DB1.DBW4", DataType::Int16),
        spec("word", "DB1.DBW6", DataType::UInt16),
        spec("dint", "DB1.DBD8", DataType::Int32),
        spec("dword", "DB1.DBD12", DataType::UInt32),
        spec("bit0", "DB1.DBX16.0", DataType::Bool),
        spec("bit1", "DB1.DBX16.1", DataType::Bool),
        spec("bit2", "DB1.DBX16.2", DataType::Bool),
        spec("mw0", "MW0", DataType::Int16),
        spec("i00", "I0.0", DataType::Bool),
        spec("i01", "I0.1", DataType::Bool),
        spec("i02", "I0.2", DataType::Bool),
        spec("q00", "Q0.0", DataType::Bool),
        spec("nodb", "DB99.DBW0", DataType::Int16),
    ];
    let mut c = S7Connector::new(
        S7Options {
            host,
            port,
            rack: 0,
            slot: 1,
            pdu_size: 480,
            timeout: Duration::from_secs(3),
        },
        &points,
    )
    .unwrap();
    c.connect().await.unwrap();
    let r = c.read(&points).await.unwrap();
    let v = |i: usize| r[i].value.clone();
    assert_eq!(v(0), Some(Value::F32(12.5)));
    assert_eq!(v(1), Some(Value::I16(-1234)));
    assert_eq!(v(2), Some(Value::U16(65000)));
    assert_eq!(v(3), Some(Value::I32(-100_000)));
    assert_eq!(v(4), Some(Value::U32(4_000_000_000)));
    assert_eq!(
        [v(5), v(6), v(7)],
        [
            Some(Value::Bool(true)),
            Some(Value::Bool(false)),
            Some(Value::Bool(true))
        ]
    );
    assert_eq!(v(8), Some(Value::I16(77)));
    assert_eq!(
        [v(9), v(10), v(11)],
        [
            Some(Value::Bool(true)),
            Some(Value::Bool(true)),
            Some(Value::Bool(false))
        ]
    );
    assert_eq!(v(12), Some(Value::Bool(true)));
    assert!(r[..13].iter().all(|x| x.quality == Quality::Good));
    // A data block the server does not have is a bad point, not a failed call.
    assert_eq!(
        (r[13].quality, r[13].reason),
        (Quality::Bad, Some(QualityReason::SourceReported))
    );
    c.disconnect().await;
}
