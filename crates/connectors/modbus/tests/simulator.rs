//! The connector against the `pymodbus` test server (`testenv/simulators/modbus`).
//!
//! Runs only when `HEPTGON_TEST_MODBUS` is set to `host:port` (CI and the dev setup do). With
//! `HEPTGON_REQUIRE_SIMS=1` a missing server is a failure, not a skip. A pass says the connector
//! talks to this simulator, nothing about any real device (docs/connectors/modbus.md).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use heptgon_connector_modbus::{Endian, ModbusConnector, ModbusOptions, Transport};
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
    match std::env::var("HEPTGON_TEST_MODBUS") {
        Ok(v) => {
            let (h, p) = v
                .rsplit_once(':')
                .expect("HEPTGON_TEST_MODBUS is host:port");
            Some((h.to_owned(), p.parse().unwrap()))
        }
        Err(_) => {
            assert!(
                std::env::var("HEPTGON_REQUIRE_SIMS").is_err(),
                "HEPTGON_REQUIRE_SIMS is set but HEPTGON_TEST_MODBUS is not"
            );
            None
        }
    }
}

#[tokio::test]
async fn reads_the_scripted_register_map() {
    let Some((host, port)) = server() else { return };
    let points = vec![
        spec("f32", "hr:100", DataType::Float32),
        spec("i32", "hr:102", DataType::Int32),
        spec("u64", "hr:104", DataType::UInt64),
        spec("u32", "hr:200", DataType::UInt32),
        spec("ir", "ir:0", DataType::UInt16),
        spec("c0", "co:0", DataType::Bool),
        spec("c1", "co:1", DataType::Bool),
        spec("d1", "di:1", DataType::Bool),
        spec("refused", "hr:999", DataType::UInt16),
    ];
    let mut c = ModbusConnector::new(
        ModbusOptions {
            transport: Transport::Tcp { host, port },
            unit_id: 1,
            byte_order: Endian::Big,
            word_order: Endian::Big,
            address_base: 0,
            max_registers_per_read: 125,
            max_coils_per_read: 2000,
            max_gap: 0,
            timeout: Duration::from_secs(2),
        },
        &points,
    )
    .unwrap();
    c.connect().await.unwrap();
    let r = c.read(&points).await.unwrap();
    let v = |i: usize| r[i].value.clone();
    assert_eq!(v(0), Some(Value::F32(24.0)));
    assert_eq!(v(1), Some(Value::I32(-1)));
    assert_eq!(v(2), Some(Value::U64(0x0001_0002_0003_0004)));
    assert_eq!(v(3), Some(Value::U32(0x1234_5678)));
    assert_eq!(v(4), Some(Value::U16(42)));
    assert_eq!(
        (v(5), v(6), v(7)),
        (
            Some(Value::Bool(true)),
            Some(Value::Bool(false)),
            Some(Value::Bool(true))
        )
    );
    assert_eq!(
        (r[8].quality, r[8].reason),
        (Quality::Bad, Some(QualityReason::SourceReported))
    );
    assert!(r[..8].iter().all(|r| r.quality == Quality::Good));
    c.disconnect().await;
}
