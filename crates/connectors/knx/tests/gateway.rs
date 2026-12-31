//! The connector against a KNXnet/IP interface made of a UDP socket.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::time::Duration;

use heptgon_connector_knx::{KnxConnector, KnxOptions};
use heptgon_connector_sdk::push::{Subscription, Update};
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec, Reading};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::QualityReason;
use heptgon_core::value::{DataType, Value};
use tokio::net::UdpSocket;
use tokio::time::timeout;

const CHANNEL: u8 = 7;
const WAIT: Duration = Duration::from_secs(5);

fn packet(service: u16, body: &[u8]) -> Vec<u8> {
    let mut p = vec![0x06, 0x10];
    p.extend(service.to_be_bytes());
    p.extend((6 + body.len() as u16).to_be_bytes());
    p.extend(body);
    p
}

/// A group telegram as the interface reports it. `data` empty means the value is in the APCI.
fn telegram(group: u16, apci: u16, short: u8, data: &[u8]) -> Vec<u8> {
    let mut c = vec![0x29, 0x00, 0xBC, 0xE0, 0x11, 0x05];
    c.extend(group.to_be_bytes());
    c.push(1 + data.len() as u8);
    c.push((apci >> 8) as u8);
    c.push(apci as u8 | short);
    c.extend(data);
    c
}

struct Interface {
    socket: UdpSocket,
    client: std::net::SocketAddr,
    seq: u8,
}

impl Interface {
    async fn recv(&mut self) -> (u16, Vec<u8>) {
        let mut b = [0u8; 512];
        let (n, from) = timeout(WAIT, self.socket.recv_from(&mut b))
            .await
            .unwrap()
            .unwrap();
        self.client = from;
        (u16::from_be_bytes([b[2], b[3]]), b[6..n].to_vec())
    }

    async fn send(&self, service: u16, body: &[u8]) {
        self.socket
            .send_to(&packet(service, body), self.client)
            .await
            .unwrap();
    }

    async fn accept(&mut self) {
        let (service, body) = self.recv().await;
        assert_eq!(service, 0x0205);
        // Route back addresses, tunnel connection, link layer.
        assert_eq!(&body[..8], &[8, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&body[16..], &[4, 4, 2, 0]);
        self.send(
            0x0206,
            &[CHANNEL, 0, 8, 1, 0, 0, 0, 0, 0, 0, 4, 4, 0x11, 0xFF],
        )
        .await;
    }

    /// Sends one telegram and waits for its acknowledgement.
    async fn report(&mut self, cemi: &[u8]) {
        let seq = self.seq;
        self.tunnel(seq, cemi).await;
        loop {
            let (service, body) = self.recv().await;
            if service == 0x0421 {
                assert_eq!(body, [4, CHANNEL, seq, 0]);
                break;
            }
        }
        self.seq += 1;
    }

    async fn tunnel(&self, seq: u8, cemi: &[u8]) {
        let mut body = vec![4, CHANNEL, seq, 0];
        body.extend(cemi);
        self.send(0x0420, &body).await;
    }
}

async fn interface() -> (Interface, u16) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = socket.local_addr().unwrap().port();
    let client = "127.0.0.1:1".parse().unwrap();
    (
        Interface {
            socket,
            client,
            seq: 0,
        },
        port,
    )
}

fn options(port: u16, read_at_start: bool) -> KnxOptions {
    KnxOptions {
        host: "127.0.0.1".into(),
        port,
        read_at_start,
        timeout: Duration::from_secs(2),
    }
}

fn point(name: &str, address: &str, data_type: DataType) -> PointSpec {
    PointSpec {
        id: PointId::new(
            AssetPath::parse(&Hierarchy::new(&[Level::Asset]).unwrap(), "knx").unwrap(),
            PointPath::parse(name).unwrap(),
        ),
        address: address.into(),
        data_type,
        interval: Duration::from_secs(1),
    }
}

async fn change(s: &mut Subscription) -> (usize, Reading) {
    match timeout(WAIT, s.recv()).await.unwrap() {
        Update::Change { index, reading } => (index, reading),
        other => panic!("{other:?}"),
    }
}

async fn connected(
    points: &[PointSpec],
    read_at_start: bool,
) -> (KnxConnector, Interface, Subscription) {
    let (mut gateway, port) = interface().await;
    let mut connector = KnxConnector::new(options(port, read_at_start), points).unwrap();
    let (result, ()) = tokio::join!(connector.connect(), gateway.accept());
    result.unwrap();
    let subscription = connector.subscribe(points).await.unwrap();
    (connector, gateway, subscription)
}

#[tokio::test]
async fn telegrams_become_values() {
    let points = [
        point("on", "1/2/3", DataType::Bool),
        point("temp", "3/515", DataType::Float32),
        point("energy", "4000", DataType::Int32),
        point("level", "1/2/4", DataType::UInt8),
        point("label", "1/2/5", DataType::String),
    ];
    let (connector, mut gateway, mut s) = connected(&points, false).await;
    let none = connector.read(&points[..1]).await.unwrap();
    assert_eq!(none[0].reason, Some(QualityReason::Stale));

    gateway.report(&telegram(0x0A03, 0x0080, 1, &[])).await;
    assert_eq!(
        change(&mut s).await,
        (0, Reading::good(Value::Bool(true), None))
    );
    gateway.report(&telegram(0x0A03, 0x0040, 0, &[])).await;
    assert_eq!(
        change(&mut s).await,
        (0, Reading::good(Value::Bool(false), None))
    );
    gateway
        .report(&telegram(0x0A03, 0x0080, 0, &[0x0C, 0x33]))
        .await;
    assert_eq!(
        change(&mut s).await.1.reason,
        Some(QualityReason::TypeMismatch)
    );
    // A read request from somebody else is not a value; the next telegram is what arrives.
    gateway.report(&telegram(0x0A03, 0x0000, 0, &[])).await;
    // DPT 9.001, 21.5 degrees: 2150 hundredths as mantissa 1075 and exponent 1.
    gateway
        .report(&telegram(0x1A03, 0x0080, 0, &[0x0C, 0x33]))
        .await;
    assert_eq!(
        change(&mut s).await,
        (1, Reading::good(Value::F32(21.5), None))
    );
    gateway
        .report(&telegram(4000, 0x0080, 0, &(-5_i32).to_be_bytes()))
        .await;
    assert_eq!(
        change(&mut s).await,
        (2, Reading::good(Value::I32(-5), None))
    );
    gateway.report(&telegram(0x0A04, 0x0080, 0, &[200])).await;
    assert_eq!(
        change(&mut s).await,
        (3, Reading::good(Value::U8(200), None))
    );
    let mut text = [0u8; 14];
    text[..4].copy_from_slice(b"Run\xE9");
    gateway.report(&telegram(0x0A05, 0x0080, 0, &text)).await;
    assert_eq!(
        change(&mut s).await,
        (4, Reading::good(Value::String("Runé".into()), None))
    );
    assert_eq!(
        connector.read(&points[3..4]).await.unwrap()[0].value,
        Some(Value::U8(200))
    );
}

#[tokio::test]
async fn a_repeated_telegram_is_acknowledged_once_more_and_not_reported_again() {
    let points = [point("n", "1/0/1", DataType::UInt8)];
    let (_connector, mut gateway, mut s) = connected(&points, false).await;
    gateway.report(&telegram(0x0801, 0x0080, 0, &[1])).await;
    assert_eq!(change(&mut s).await.1.value, Some(Value::U8(1)));
    // The same sequence number again, as after a lost acknowledgement.
    gateway.tunnel(0, &telegram(0x0801, 0x0080, 0, &[9])).await;
    let (service, body) = gateway.recv().await;
    assert_eq!((service, body), (0x0421, vec![4, CHANNEL, 0, 0]));
    gateway.report(&telegram(0x0801, 0x0080, 0, &[2])).await;
    assert_eq!(change(&mut s).await.1.value, Some(Value::U8(2)));
}

#[tokio::test]
async fn at_start_it_asks_for_each_group_once_and_sends_nothing_else() {
    let points = [
        point("a", "1/0/1", DataType::Bool),
        point("b", "1/0/1", DataType::Bool),
        point("c", "1/0/2", DataType::Bool),
    ];
    let (_connector, mut gateway, mut s) = connected(&points, true).await;
    for (seq, group) in [(0u8, 0x0801u16), (1, 0x0802)] {
        let (service, body) = gateway.recv().await;
        assert_eq!(service, 0x0420);
        let [hi, lo] = group.to_be_bytes();
        // GroupValueRead and nothing more.
        assert_eq!(
            body,
            [
                4, CHANNEL, seq, 0, 0x11, 0, 0xBC, 0xE0, 0, 0, hi, lo, 1, 0, 0
            ]
        );
        gateway.send(0x0421, &[4, CHANNEL, seq, 0]).await;
    }
    gateway.report(&telegram(0x0802, 0x0040, 1, &[])).await;
    assert_eq!(
        change(&mut s).await,
        (2, Reading::good(Value::Bool(true), None))
    );
}

#[tokio::test]
async fn a_disconnect_by_the_interface_ends_the_subscription() {
    let points = [point("n", "1/0/1", DataType::Bool)];
    let (connector, mut gateway, mut s) = connected(&points, false).await;
    gateway
        .send(0x0209, &[CHANNEL, 0, 8, 1, 0, 0, 0, 0, 0, 0])
        .await;
    let (service, _) = gateway.recv().await;
    assert_eq!(service, 0x020A);
    assert!(matches!(
        timeout(WAIT, s.recv()).await.unwrap(),
        Update::Closed(ConnectorError::Connect(_))
    ));
    assert!(connector.read(&points).await.is_err());
}

#[tokio::test]
async fn closing_tells_the_interface() {
    let points = [point("n", "1/0/1", DataType::Bool)];
    let (mut connector, mut gateway, _s) = connected(&points, false).await;
    connector.disconnect().await;
    let (service, body) = gateway.recv().await;
    assert_eq!((service, body[0]), (0x0209, CHANNEL));
}

#[tokio::test(start_paused = true)]
async fn an_interface_that_stops_answering_is_noticed() {
    let points = [point("n", "1/0/1", DataType::Bool)];
    let (mut gateway, port) = interface().await;
    let mut connector = KnxConnector::new(options(port, false), &points).unwrap();
    let (result, ()) = tokio::join!(connector.connect(), gateway.accept());
    result.unwrap();
    let mut s = connector.subscribe(&points).await.unwrap();
    // The clock runs by itself: state requests go unanswered until the connector gives up.
    assert!(matches!(
        s.recv().await,
        Update::Closed(ConnectorError::Timeout(_))
    ));
}

#[tokio::test]
async fn a_refused_tunnel_is_an_error() {
    let (mut gateway, port) = interface().await;
    let points = [point("n", "1/0/1", DataType::Bool)];
    let mut connector = KnxConnector::new(options(port, false), &points).unwrap();
    let refuse = async {
        gateway.recv().await;
        // No free tunnel.
        gateway.send(0x0206, &[0, 0x24]).await;
    };
    let (result, ()) = tokio::join!(connector.connect(), refuse);
    assert!(
        matches!(result, Err(ConnectorError::Connect(m)) if m.contains("free")),
        "refused"
    );
}

#[tokio::test]
async fn the_interface_says_what_it_is() {
    let (mut gateway, port) = interface().await;
    let mut connector = KnxConnector::new(options(port, false), &[]).unwrap();
    let answer = async {
        let (service, _) = gateway.recv().await;
        assert_eq!(service, 0x0203);
        let mut dib = vec![54u8, 0x01, 0x02, 0x00, 0x11, 0x00, 0x00, 0x00];
        dib.extend([0x00, 0xC5, 0x01, 0x02, 0x03, 0x04]);
        dib.extend([224, 0, 23, 12]);
        dib.extend([0; 6]);
        let mut name = [0u8; 30];
        name[..9].copy_from_slice(b"Cellar IF");
        dib.extend(name);
        gateway.send(0x0204, &dib).await;
    };
    let (identity, ()) = tokio::join!(connector.identify(), answer);
    let identity = identity.unwrap();
    assert_eq!(identity.name.as_deref(), Some("Cellar IF"));
    assert_eq!(identity.serial.as_deref(), Some("00C501020304"));
}

#[test]
fn addresses_and_types_are_checked() {
    let new = |address: &str, ty: DataType| {
        KnxConnector::new(options(3671, false), &[point("n", address, ty)])
    };
    for good in ["0/0/1", "31/7/255", "31/2047", "65535"] {
        assert!(new(good, DataType::Bool).is_ok(), "{good}");
    }
    for bad in [
        "0", "0/0/0", "32/0/1", "1/8/1", "1/2048", "65536", "1//2", "a", "1/2/3/4",
    ] {
        assert!(new(bad, DataType::Bool).is_err(), "{bad}");
    }
    assert!(new("1/1/1", DataType::Float64).is_err());
}
