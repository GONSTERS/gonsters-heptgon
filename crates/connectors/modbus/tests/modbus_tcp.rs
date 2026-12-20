//! The Modbus TCP connector against an in-process server (FR-C06, FR-C05, FR-M07).
//!
//! The server logs every request. Tests assert on that log, so "only read function codes were
//! sent" is checked against what actually reached the wire.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_modbus::{Endian, ModbusConnector, ModbusOptions, Transport};
use heptgon_connector_sdk::Settings;
use heptgon_connector_sdk::conformance::{check_basic, check_outage_cycle};
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    Silent,
    Garbage,
}

struct State {
    regs: Mutex<HashMap<(u8, u16), u16>>, // (function code, address)
    refuse: Mutex<HashSet<u16>>,
    log: Mutex<Vec<(u8, u16, u16)>>,
    mode: Mutex<Mode>,
}

struct Server {
    port: u16,
    state: Arc<State>,
    task: Option<JoinHandle<()>>,
}

impl Server {
    async fn start(port: u16) -> Self {
        let state = Arc::new(State {
            regs: Mutex::default(),
            refuse: Mutex::default(),
            log: Mutex::default(),
            mode: Mutex::new(Mode::Normal),
        });
        let mut s = Self {
            port,
            state,
            task: None,
        };
        s.listen();
        s
    }

    fn listen(&mut self) {
        let std_listener = std::net::TcpListener::bind(("127.0.0.1", self.port)).unwrap();
        std_listener.set_nonblocking(true).unwrap();
        self.port = std_listener.local_addr().unwrap().port();
        let listener = TcpListener::from_std(std_listener).unwrap();
        let state = self.state.clone();
        self.task = Some(tokio::spawn(async move {
            let mut conns = tokio::task::JoinSet::new();
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    return;
                };
                conns.spawn(serve(sock, state.clone()));
            }
        }));
    }

    fn stop(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }

    fn set(&self, fc: u8, addr: u16, words: &[u16]) {
        let mut r = self.state.regs.lock().unwrap();
        for (i, w) in words.iter().enumerate() {
            r.insert((fc, addr + u16::try_from(i).unwrap()), *w);
        }
    }

    fn log(&self) -> Vec<(u8, u16, u16)> {
        self.state.log.lock().unwrap().clone()
    }

    fn mode(&self, m: Mode) {
        *self.state.mode.lock().unwrap() = m;
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn serve(mut sock: tokio::net::TcpStream, st: Arc<State>) {
    loop {
        let mut h = [0u8; 7];
        if sock.read_exact(&mut h).await.is_err() {
            return;
        }
        let mut pdu = vec![0u8; usize::from(u16::from_be_bytes([h[4], h[5]])) - 1];
        if sock.read_exact(&mut pdu).await.is_err() {
            return;
        }
        let (fc, addr, count) = (
            pdu[0],
            u16::from_be_bytes([pdu[1], pdu[2]]),
            u16::from_be_bytes([pdu[3], pdu[4]]),
        );
        st.log.lock().unwrap().push((fc, addr, count));
        let mode = *st.mode.lock().unwrap();
        let body: Vec<u8> = match mode {
            Mode::Silent => continue,
            Mode::Garbage => vec![fc, 200, 1],
            Mode::Normal if !(1..=4).contains(&fc) => vec![fc | 0x80, 1],
            Mode::Normal => {
                let refused = {
                    let r = st.refuse.lock().unwrap();
                    (addr..addr.saturating_add(count)).any(|a| r.contains(&a))
                };
                if refused {
                    vec![fc | 0x80, 2]
                } else {
                    let regs = st.regs.lock().unwrap();
                    let get = |a: u16| regs.get(&(fc, a)).copied().unwrap_or(0);
                    if fc <= 2 {
                        let mut bytes = vec![0u8; usize::from(count).div_ceil(8)];
                        for i in 0..count {
                            if get(addr + i) != 0 {
                                bytes[usize::from(i / 8)] |= 1 << (i % 8);
                            }
                        }
                        let mut v = vec![fc, u8::try_from(bytes.len()).unwrap()];
                        v.extend(bytes);
                        v
                    } else {
                        let mut v = vec![fc, u8::try_from(count * 2).unwrap()];
                        for i in 0..count {
                            v.extend(get(addr + i).to_be_bytes());
                        }
                        v
                    }
                }
            }
        };
        let mut out = vec![h[0], h[1], 0, 0];
        out.extend(u16::try_from(body.len() + 1).unwrap().to_be_bytes());
        out.push(h[6]);
        out.extend(body);
        if sock.write_all(&out).await.is_err() {
            return;
        }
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

fn options(port: u16) -> ModbusOptions {
    ModbusOptions {
        transport: Transport::Tcp {
            host: "127.0.0.1".into(),
            port,
        },
        unit_id: 1,
        byte_order: Endian::Big,
        word_order: Endian::Big,
        address_base: 0,
        max_registers_per_read: 125,
        max_coils_per_read: 2000,
        max_gap: 0,
        timeout: Duration::from_millis(400),
    }
}

async fn connected(
    server: &Server,
    points: &[PointSpec],
    tweak: impl FnOnce(&mut ModbusOptions),
) -> ModbusConnector {
    let mut o = options(server.port);
    tweak(&mut o);
    let mut c = ModbusConnector::new(o, points).unwrap();
    c.connect().await.unwrap();
    c
}

fn assert_read_only(server: &Server) {
    let log = server.log();
    assert!(!log.is_empty());
    assert!(
        log.iter().all(|(fc, _, _)| (1..=4).contains(fc)),
        "non-read function code on the wire: {log:?}"
    );
}

#[tokio::test]
async fn every_type_round_trips_and_neighbours_share_one_request() {
    let s = Server::start(0).await;
    s.set(3, 100, &[0x41C0, 0x0000]); // float32 24.0
    s.set(3, 102, &[0xFFFF, 0xFFFE]); // int32 -2
    s.set(3, 104, &[0xFFFF]); // int16 -1
    s.set(3, 105, &[0b100]); // bool bit 2
    s.set(3, 106, &[0x4869, 0x0000]); // string "Hi"
    s.set(4, 0, &[7, 8, 9, 10]); // uint64 via input registers
    s.set(1, 3, &[1]); // coil 3
    s.set(2, 0, &[1, 0]);
    let points = vec![
        spec("f", "hr:100", DataType::Float32),
        spec("i32", "hr:102", DataType::Int32),
        spec("i16", "hr:104", DataType::Int16),
        spec("b", "hr:105.2", DataType::Bool),
        spec("s", "hr:106/2", DataType::String),
        spec("u64", "ir:0", DataType::UInt64),
        spec("coil", "co:3", DataType::Bool),
        spec("di0", "di:0", DataType::Bool),
        spec("di1", "di:1", DataType::Bool),
    ];
    let c = connected(&s, &points, |_| {}).await;
    let r = c.read(&points).await.unwrap();
    let v: Vec<_> = r.iter().map(|r| r.value.clone().unwrap()).collect();
    assert_eq!(
        v,
        vec![
            Value::F32(24.0),
            Value::I32(-2),
            Value::I16(-1),
            Value::Bool(true),
            Value::String("Hi".into()),
            Value::U64(0x0007_0008_0009_000A),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(false),
        ]
    );
    assert!(r.iter().all(|r| r.quality == Quality::Good));
    // hr:100..108 is one block, ir:0..4 one, co:3 one, di:0..2 one
    let mut log = s.log();
    log.sort_unstable();
    assert_eq!(log, vec![(1, 3, 1), (2, 0, 2), (3, 100, 8), (4, 0, 4)]);
    assert_read_only(&s);
}

#[tokio::test]
async fn byte_word_order_and_address_base_are_applied() {
    let s = Server::start(0).await;
    s.set(3, 9, &[0x0000, 0x41C0]); // protocol address 9 = manual address 10 with base 1
    let points = vec![spec("f", "hr:10", DataType::Float32)];
    let c = connected(&s, &points, |o| {
        o.word_order = Endian::Little;
        o.address_base = 1;
    })
    .await;
    assert_eq!(
        c.read(&points).await.unwrap()[0].value,
        Some(Value::F32(24.0))
    );
    assert_eq!(s.log()[0].1, 9);
}

#[tokio::test]
async fn a_refused_point_is_bad_and_its_neighbours_stay_good() {
    let s = Server::start(0).await;
    s.set(3, 0, &[11, 22, 33]);
    s.state.refuse.lock().unwrap().insert(1);
    let points = vec![
        spec("a", "hr:0", DataType::UInt16),
        spec("b", "hr:1", DataType::UInt16),
        spec("c", "hr:2", DataType::UInt16),
    ];
    let c = connected(&s, &points, |_| {}).await;
    let r = c.read(&points).await.unwrap();
    assert_eq!(r[0].value, Some(Value::U16(11)));
    assert_eq!(r[2].value, Some(Value::U16(33)));
    assert_eq!(
        (r[1].quality, r[1].reason, r[1].value.clone()),
        (Quality::Bad, Some(QualityReason::SourceReported), None)
    );
    // the link stays usable after an exception answer
    assert!(c.read(&points[..1]).await.is_ok());
    assert_read_only(&s);
}

#[tokio::test]
async fn silence_is_a_timeout_and_drops_the_link() {
    let s = Server::start(0).await;
    let points = vec![spec("a", "hr:0", DataType::UInt16)];
    let c = connected(&s, &points, |_| {}).await;
    s.mode(Mode::Silent);
    assert!(matches!(
        c.read(&points).await,
        Err(ConnectorError::Timeout(_))
    ));
    assert!(matches!(
        c.read(&points).await,
        Err(ConnectorError::Connect(_))
    ));
}

#[tokio::test]
async fn a_broken_frame_is_a_protocol_error_not_a_value() {
    let s = Server::start(0).await;
    let points = vec![spec("a", "hr:0", DataType::UInt16)];
    let c = connected(&s, &points, |_| {}).await;
    s.mode(Mode::Garbage);
    assert!(matches!(
        c.read(&points).await,
        Err(ConnectorError::Protocol(_))
    ));
}

#[tokio::test]
async fn wrong_config_is_permanent_and_names_the_point() {
    let s = Server::start(0).await;
    let e =
        ModbusConnector::new(options(s.port), &[spec("x", "hr:1", DataType::Int8)]).unwrap_err();
    assert!(
        e.is_permanent() && e.to_string().contains("not supported"),
        "{e}"
    );
    let mut o = options(s.port);
    o.max_registers_per_read = 2;
    let e = ModbusConnector::new(o, &[spec("x", "hr:1", DataType::Float64)]).unwrap_err();
    assert!(e.to_string().contains("needs 4 units"), "{e}");
}

#[tokio::test]
async fn connect_to_a_closed_port_fails_as_connect() {
    let s = Server::start(0).await;
    let port = s.port;
    drop(s);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mut c = ModbusConnector::new(options(port), &[]).unwrap();
    assert!(matches!(c.connect().await, Err(ConnectorError::Connect(_))));
}

#[tokio::test]
async fn conformance_basic() {
    let s = Server::start(0).await;
    s.set(3, 0, &[1, 2]);
    let points = vec![
        spec("a", "hr:0", DataType::UInt16),
        spec("b", "hr:1", DataType::UInt16),
    ];
    let c = ModbusConnector::new(options(s.port), &points).unwrap();
    check_basic(c, points).await.unwrap();
    assert_read_only(&s);
}

#[tokio::test]
async fn conformance_outage_cycle() {
    let s = Arc::new(Mutex::new(Server::start(0).await));
    let (port, points) = {
        let g = s.lock().unwrap();
        g.set(3, 0, &[1, 2]);
        (
            g.port,
            vec![
                spec("a", "hr:0", DataType::UInt16),
                spec("b", "hr:1", DataType::UInt16),
            ],
        )
    };
    let c = ModbusConnector::new(options(port), &points).unwrap();
    let settings = Settings {
        connect_timeout: Duration::from_secs(1),
        read_timeout: Duration::from_secs(1),
        initial_backoff: Duration::from_millis(100),
        max_backoff: Duration::from_millis(300),
        degraded_after: 1,
        ..Settings::default()
    };
    let (s1, s2) = (s.clone(), s.clone());
    check_outage_cycle(
        c,
        points,
        settings,
        move || s1.lock().unwrap().stop(),
        move || s2.lock().unwrap().listen(),
    )
    .await
    .unwrap();
}
