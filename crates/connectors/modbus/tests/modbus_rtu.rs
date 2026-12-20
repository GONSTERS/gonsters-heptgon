//! The RTU transport over a pseudo-terminal pair, with an in-process RTU server on the master
//! side (FR-C06). This proves framing, CRC and the serial setup. It does **not** prove RS-485
//! timing, turnaround behaviour or electrical behaviour (docs/connectors/modbus.md).
#![allow(clippy::unwrap_used, clippy::expect_used, deprecated)]

use std::fs::File;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_modbus::{Endian, ModbusConnector, ModbusOptions, Parity, Transport};
use heptgon_connector_sdk::conformance::check_basic;
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};
use rustix::fs::{OFlags, fcntl_setfl};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use tokio::io::unix::AsyncFd;

#[derive(Default)]
struct State {
    log: Mutex<Vec<(u8, u16, u16)>>,
    refuse: Mutex<Vec<u16>>,
    silent: Mutex<bool>,
    bad_crc: Mutex<bool>,
}

fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for b in data {
        crc ^= u16::from(*b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                crc >> 1 ^ 0xA001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

struct Pty {
    slave_path: String,
    state: Arc<State>,
    _task: tokio::task::JoinHandle<()>,
}

fn start_server() -> Pty {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&master).unwrap();
    unlockpt(&master).unwrap();
    let slave_path = ptsname(&master, Vec::new())
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    fcntl_setfl(&master, OFlags::NONBLOCK).unwrap();
    let fd = AsyncFd::new(File::from(master)).unwrap();
    let state = Arc::new(State::default());
    let st = state.clone();
    let task = tokio::spawn(async move {
        let mut buf: Vec<u8> = Vec::new();
        loop {
            let mut guard = fd.readable().await.unwrap();
            let mut chunk = [0u8; 64];
            match guard.try_io(|f| f.get_ref().read(&mut chunk)) {
                Ok(Ok(n)) if n > 0 => buf.extend_from_slice(&chunk[..n]),
                Ok(_) => {
                    // the slave side closed (EIO) or nothing: wait a little and look again
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    continue;
                }
                Err(_) => continue,
            }
            while buf.len() >= 8 {
                let req: Vec<u8> = buf.drain(..8).collect();
                if crc16(&req[..6]).to_le_bytes() != [req[6], req[7]] {
                    continue;
                }
                let (unit, fc) = (req[0], req[1]);
                let (addr, count) = (
                    u16::from_be_bytes([req[2], req[3]]),
                    u16::from_be_bytes([req[4], req[5]]),
                );
                st.log.lock().unwrap().push((fc, addr, count));
                if *st.silent.lock().unwrap() {
                    continue;
                }
                let refused = st
                    .refuse
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|a| (addr..addr + count).contains(a));
                let mut out = vec![unit];
                if refused || !(1..=4).contains(&fc) {
                    out.extend([fc | 0x80, 2]);
                } else if fc <= 2 {
                    let n = usize::from(count).div_ceil(8);
                    out.extend([fc, u8::try_from(n).unwrap()]);
                    out.extend(vec![0b0000_0101; n]);
                } else {
                    out.extend([fc, u8::try_from(count * 2).unwrap()]);
                    for i in 0..count {
                        out.extend((addr + i).to_be_bytes()); // register value = its address
                    }
                }
                let mut crc = crc16(&out).to_le_bytes();
                if *st.bad_crc.lock().unwrap() {
                    crc[0] ^= 0xFF;
                }
                out.extend(crc);
                loop {
                    let mut g = fd.writable().await.unwrap();
                    match g.try_io(|f| f.get_ref().write(&out)) {
                        Ok(_) => break,
                        Err(_) => continue,
                    }
                }
            }
        }
    });
    Pty {
        slave_path,
        state,
        _task: task,
    }
}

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

fn options(device: &str) -> ModbusOptions {
    ModbusOptions {
        transport: Transport::Rtu {
            device: device.into(),
            baud: 115_200,
            parity: Parity::Even,
            stop_bits: 1,
        },
        unit_id: 1,
        byte_order: Endian::Big,
        word_order: Endian::Big,
        address_base: 0,
        max_registers_per_read: 125,
        max_coils_per_read: 2000,
        max_gap: 0,
        timeout: Duration::from_millis(500),
    }
}

#[tokio::test]
async fn reads_registers_and_coils_over_a_serial_line() {
    let p = start_server();
    let points = vec![
        spec("a", "hr:10", DataType::UInt16),
        spec("b", "hr:11", DataType::UInt32), // registers 11 and 12 hold 11 and 12
        spec("c", "co:0", DataType::Bool),
        spec("d", "co:1", DataType::Bool),
    ];
    let mut c = ModbusConnector::new(options(&p.slave_path), &points).unwrap();
    c.connect().await.unwrap();
    let r = c.read(&points).await.unwrap();
    assert_eq!(r[0].value, Some(Value::U16(10)));
    assert_eq!(r[1].value, Some(Value::U32((11 << 16) | 12)));
    assert_eq!(
        (r[2].value.clone(), r[3].value.clone()),
        (Some(Value::Bool(true)), Some(Value::Bool(false)))
    );
    let log = p.state.log.lock().unwrap().clone();
    assert!(log.iter().all(|(fc, _, _)| (1..=4).contains(fc)), "{log:?}");
    c.disconnect().await;
}

#[tokio::test]
async fn an_exception_is_a_bad_point_not_a_failure() {
    let p = start_server();
    p.state.refuse.lock().unwrap().push(1);
    let points = vec![
        spec("a", "hr:0", DataType::UInt16),
        spec("b", "hr:1", DataType::UInt16),
    ];
    let mut c = ModbusConnector::new(options(&p.slave_path), &points).unwrap();
    c.connect().await.unwrap();
    let r = c.read(&points).await.unwrap();
    assert_eq!(r[0].value, Some(Value::U16(0)));
    assert_eq!(
        (r[1].quality, r[1].reason),
        (Quality::Bad, Some(QualityReason::SourceReported))
    );
}

#[tokio::test]
async fn silence_and_bad_crc_fail_the_call() {
    let p = start_server();
    let points = vec![spec("a", "hr:0", DataType::UInt16)];
    let mut c = ModbusConnector::new(options(&p.slave_path), &points).unwrap();
    c.connect().await.unwrap();
    *p.state.silent.lock().unwrap() = true;
    assert!(matches!(
        c.read(&points).await,
        Err(ConnectorError::Timeout(_))
    ));
    *p.state.silent.lock().unwrap() = false;
    c.connect().await.unwrap();
    *p.state.bad_crc.lock().unwrap() = true;
    assert!(matches!(
        c.read(&points).await,
        Err(ConnectorError::Protocol(_))
    ));
}

#[tokio::test]
async fn a_missing_device_is_a_connect_error() {
    let mut c = ModbusConnector::new(options("/dev/heptgon-no-such-tty"), &[]).unwrap();
    assert!(matches!(c.connect().await, Err(ConnectorError::Connect(_))));
}

#[tokio::test]
async fn conformance_basic_over_rtu() {
    let p = start_server();
    let points = vec![
        spec("a", "hr:0", DataType::UInt16),
        spec("b", "hr:1", DataType::UInt16),
    ];
    let c = ModbusConnector::new(options(&p.slave_path), &points).unwrap();
    check_basic(c, points).await.unwrap();
}
