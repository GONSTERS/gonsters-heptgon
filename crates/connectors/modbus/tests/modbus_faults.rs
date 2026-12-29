//! Fault injection and malformed input (FR-C05, plan section 6.2): a scripted server answers with
//! truncated, oversized, mismatched or random frames, closes the socket mid-answer, or answers
//! late. The connector must fail the call with the right error, never panic, and never turn
//! garbage into a good value.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use heptgon_connector_modbus::{Endian, ModbusConnector, ModbusOptions, Transport};
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::Quality;
use heptgon_core::value::DataType;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

enum Action {
    Reply(Vec<u8>),
    ReplyAfter(Duration, Vec<u8>),
    Close,
}

/// Serves one connection: for each request the script decides what to do.
async fn scripted(script: impl Fn(&[u8]) -> Action + Send + Sync + 'static) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let mut req = [0u8; 12];
            while sock.read_exact(&mut req).await.is_ok() {
                match script(&req) {
                    Action::Reply(b) => {
                        let _ = sock.write_all(&b).await;
                    }
                    Action::ReplyAfter(d, b) => {
                        tokio::time::sleep(d).await;
                        let _ = sock.write_all(&b).await;
                    }
                    Action::Close => break,
                }
            }
        }
    });
    port
}

fn spec() -> PointSpec {
    let h = Hierarchy::new(&[Level::Asset]).unwrap();
    PointSpec {
        id: PointId::new(
            AssetPath::parse(&h, "plc1").unwrap(),
            PointPath::parse("a").unwrap(),
        ),
        address: "hr:0".into(),
        data_type: DataType::UInt16,
        interval: Duration::from_millis(100),
    }
}

async fn connect(port: u16, timeout_ms: u64) -> (ModbusConnector, Vec<PointSpec>) {
    let points = vec![spec()];
    let mut c = ModbusConnector::new(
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
            timeout: Duration::from_millis(timeout_ms),
        },
        &points,
    )
    .unwrap();
    c.connect().await.unwrap();
    (c, points)
}

/// A reply to `req` with the right transaction id and unit, and `pdu` as the PDU.
fn reply(req: &[u8], pdu: &[u8]) -> Vec<u8> {
    let mut v = vec![req[0], req[1], 0, 0];
    v.extend(u16::try_from(pdu.len() + 1).unwrap().to_be_bytes());
    v.push(req[6]);
    v.extend(pdu);
    v
}

#[tokio::test]
async fn malformed_answers_fail_the_call_as_protocol_errors() {
    type Make = fn(&[u8]) -> Vec<u8>;
    let cases: Vec<(&str, Make)> = vec![
        ("wrong transaction id", |r| {
            let mut v = reply(r, &[3, 2, 0, 1]);
            v[1] ^= 0xFF;
            v
        }),
        ("wrong unit id", |r| {
            let mut v = reply(r, &[3, 2, 0, 1]);
            v[6] = 9;
            v
        }),
        ("protocol id not 0", |r| {
            let mut v = reply(r, &[3, 2, 0, 1]);
            v[3] = 1;
            v
        }),
        ("length field zero", |r| {
            let mut v = reply(r, &[3, 2, 0, 1]);
            v[5] = 0;
            v
        }),
        ("length field too large", |r| {
            let mut v = reply(r, &[3, 2, 0, 1]);
            v[4] = 1;
            v
        }),
        ("byte count too small", |r| reply(r, &[3, 1, 0, 1])),
        ("byte count too large", |r| reply(r, &[3, 4, 0, 1])),
        ("wrong function code", |r| reply(r, &[4, 2, 0, 1])),
        ("empty pdu", |r| reply(r, &[])),
        ("exception with extra bytes", |r| reply(r, &[0x83, 2, 9])),
    ];
    for (name, make) in cases {
        let port = scripted(move |r| Action::Reply(make(r))).await;
        let (c, points) = connect(port, 300).await;
        let e = c.read(&points).await.expect_err(name);
        assert!(
            matches!(e, ConnectorError::Protocol(_) | ConnectorError::Timeout(_)),
            "{name}: {e}"
        );
        // after a bad frame the link is dropped, never reused
        assert!(
            matches!(c.read(&points).await, Err(ConnectorError::Connect(_))),
            "{name}"
        );
    }
}

#[tokio::test]
async fn closing_the_socket_mid_answer_is_a_connection_failure() {
    let port = scripted(|_| Action::Close).await;
    let (c, points) = connect(port, 300).await;
    assert!(matches!(
        c.read(&points).await,
        Err(ConnectorError::Connect(_))
    ));
    let port = scripted(|r| Action::Reply(reply(r, &[3, 2, 0, 1])[..9].to_vec())).await;
    let (c, points) = connect(port, 100).await;
    assert!(matches!(
        c.read(&points).await,
        Err(ConnectorError::Timeout(_))
    ));
}

#[tokio::test]
async fn a_slow_server_times_out_and_a_reconnect_works() {
    let port =
        scripted(|r| Action::ReplyAfter(Duration::from_millis(400), reply(r, &[3, 2, 0, 7]))).await;
    let (mut c, points) = connect(port, 100).await;
    assert!(matches!(
        c.read(&points).await,
        Err(ConnectorError::Timeout(_))
    ));
    c.disconnect().await;
    let port = scripted(|r| Action::Reply(reply(r, &[3, 2, 0, 7]))).await;
    let (c, points) = connect(port, 300).await;
    let r = c.read(&points).await.unwrap();
    assert_eq!(r[0].quality, Quality::Good);
}

#[tokio::test]
async fn random_bytes_never_panic_and_never_give_a_good_value_by_accident() {
    // A deterministic xorshift stream, 150 random answers of random length.
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for _ in 0..150 {
        let len = usize::try_from(next() % 40).unwrap();
        let bytes: Vec<u8> = (0..len)
            .map(|_| u8::try_from(next() & 0xFF).unwrap())
            .collect();
        let port = scripted(move |_| Action::Reply(bytes.clone())).await;
        let (c, points) = connect(port, 30).await;
        // The result is an error or readings; reaching this line without a panic is the check,
        // and a good reading from random bytes would need a valid header: reject it.
        if let Ok(r) = c.read(&points).await {
            panic!("random bytes were accepted as an answer: {r:?}");
        }
    }
}

#[tokio::test]
async fn a_read_that_is_given_up_does_not_keep_its_link() {
    // The late answer would otherwise be read as the answer to the next request.
    let port =
        scripted(|req| Action::ReplyAfter(Duration::from_millis(300), reply(req, &[3, 2, 0, 7])))
            .await;
    let (c, points) = connect(port, 5000).await;
    let given_up = tokio::time::timeout(Duration::from_millis(50), c.read(&points)).await;
    assert!(given_up.is_err());
    let next = c.read(&points).await;
    assert!(matches!(next, Err(ConnectorError::Connect(_))), "{next:?}");
}
