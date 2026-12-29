//! A broker that keeps the connection but never acknowledges a publish, as AWS IoT Core does
//! for a retained message over its rate. Without a limit the queue of an output stands still.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use heptgon_mqtt::client::{
    Events as _, LinkError, LinkEvent, LinkSettings, PayloadKind, Publisher as _, Version, connect,
};
use heptgon_mqtt::message::Message;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

/// A CONNACK of MQTT 5 with these properties.
fn connack5(properties: &[u8]) -> Vec<u8> {
    let length = u8::try_from(properties.len()).unwrap();
    let mut all = vec![0x20, 3 + length, 0, 0, length];
    all.extend_from_slice(properties);
    all
}

/// Acknowledges every publish except those to `lost/...`, and answers pings.
async fn serve(mut socket: TcpStream, v5: bool, properties: &[u8]) {
    loop {
        let Ok(kind) = socket.read_u8().await else {
            return;
        };
        let (mut length, mut shift) = (0_usize, 0);
        loop {
            let byte = socket.read_u8().await.unwrap();
            length |= usize::from(byte & 0x7f) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                break;
            }
        }
        let mut body = vec![0; length];
        socket.read_exact(&mut body).await.unwrap();
        let answer: Vec<u8> = match kind >> 4 {
            1 if v5 => connack5(properties),
            1 => vec![0x20, 2, 0, 0],
            3 => {
                let topic = usize::from(u16::from_be_bytes([body[0], body[1]]));
                if body[2..2 + topic].starts_with(b"lost/") {
                    continue;
                }
                vec![0x40, 2, body[2 + topic], body[3 + topic]]
            }
            12 => vec![0xd0, 0],
            _ => continue,
        };
        socket.write_all(&answer).await.unwrap();
    }
}

async fn broker(v5: bool) -> u16 {
    broker_with(v5, &[]).await
}

/// `first` are the CONNACK properties of the first connection. The others have none.
async fn broker_with(v5: bool, first: &'static [u8]) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut properties = first;
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            tokio::spawn(serve(socket, v5, properties));
            properties = &[];
        }
    });
    port
}

fn message(topic: &str) -> Message {
    Message {
        topic: topic.into(),
        payload: b"1".to_vec(),
        qos: 1,
        retain: false,
    }
}

fn settings(version: Version, port: u16) -> LinkSettings {
    LinkSettings {
        host: "127.0.0.1".into(),
        port,
        client_id: "no-ack".into(),
        version,
        username: None,
        password: None,
        tls: None,
        keep_alive: Duration::from_secs(30),
        will: message(""),
        payload_kind: PayloadKind::Json,
        queue: 16,
    }
}

async fn a_missing_acknowledgement_ends_the_connection(version: Version) {
    let settings = settings(version, broker(version == Version::V5).await);
    let (publisher, mut events) = connect(&settings).unwrap();
    events.set_ack_timeout(Duration::from_millis(500));
    let seen = async {
        while !matches!(events.next().await, LinkEvent::Connected { .. }) {}
        publisher
            .publish_tracked(&message("lost/a"), 1)
            .await
            .unwrap();
        publisher
            .publish_tracked(&message("kept/b"), 2)
            .await
            .unwrap();
        let mut delivered = Vec::new();
        let reason = loop {
            match events.next().await {
                LinkEvent::Delivered { token } => delivered.push(token),
                LinkEvent::Disconnected { reason } => break reason,
                _ => {}
            }
        };
        assert_eq!(delivered, [2]);
        assert!(reason.contains("acknowledg"), "{reason}");
        // It connects again, and the new session works.
        while !matches!(events.next().await, LinkEvent::Connected { .. }) {}
        publisher
            .publish_tracked(&message("kept/c"), 3)
            .await
            .unwrap();
        while events.next().await != (LinkEvent::Delivered { token: 3 }) {}
    };
    tokio::time::timeout(Duration::from_secs(10), seen)
        .await
        .expect("the connection stayed up without the acknowledgement");
}

#[tokio::test]
async fn a_missing_acknowledgement_ends_a_311_connection() {
    a_missing_acknowledgement_ends_the_connection(Version::V311).await;
}

#[tokio::test]
async fn a_missing_acknowledgement_ends_a_5_connection() {
    a_missing_acknowledgement_ends_the_connection(Version::V5).await;
}

/// The packet ids come round again while one of them still waits: the client then holds the
/// message back. That must end with the connection.
async fn packet_ids_that_wrap_do_not_stop_the_next_connection(
    version: Version,
    first: &'static [u8],
) {
    let port = broker_with(version == Version::V5, first).await;
    let (publisher, mut events) = connect(&settings(version, port)).unwrap();
    events.set_ack_timeout(Duration::from_millis(500));
    let feeder = publisher.clone();
    let seen = async {
        while !matches!(events.next().await, LinkEvent::Connected { .. }) {}
        let feeding = tokio::spawn(async move {
            feeder.publish(&message("lost/a")).await.unwrap();
            for _ in 0..150 {
                feeder.publish(&message("kept/b")).await.unwrap();
            }
        });
        while !matches!(events.next().await, LinkEvent::Disconnected { .. }) {}
        while !matches!(events.next().await, LinkEvent::Connected { .. }) {}
        feeding.abort();
        publisher
            .publish_tracked(&message("kept/c"), 3)
            .await
            .unwrap();
        while events.next().await != (LinkEvent::Delivered { token: 3 }) {}
    };
    tokio::time::timeout(Duration::from_secs(10), seen)
        .await
        .expect("nothing is delivered after the reconnect");
}

#[tokio::test]
async fn packet_ids_that_wrap_do_not_stop_a_311_connection() {
    packet_ids_that_wrap_do_not_stop_the_next_connection(Version::V311, &[]).await;
}

#[tokio::test]
async fn packet_ids_that_wrap_do_not_stop_a_5_connection() {
    // Receive maximum 10.
    packet_ids_that_wrap_do_not_stop_the_next_connection(Version::V5, &[0x21, 0, 10]).await;
}

/// Receive maximum 0 and server keep-alive 0, which one forged answer can hold: the next session
/// starts from the settings again.
#[tokio::test]
async fn what_one_connack_says_does_not_outlive_its_session() {
    let port = broker_with(true, &[0x21, 0, 0, 0x13, 0, 0]).await;
    let (publisher, mut events) = connect(&settings(Version::V5, port)).unwrap();
    events.set_ack_timeout(Duration::from_millis(500));
    let seen = async {
        let mut token = 0;
        loop {
            match events.next().await {
                LinkEvent::Connected { .. } => {
                    token += 1;
                    publisher
                        .publish_tracked(&message("kept/c"), token)
                        .await
                        .unwrap();
                }
                LinkEvent::Delivered { .. } => return,
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), seen)
        .await
        .expect("nothing is ever delivered");
}

/// A packet over the limit is an error of that message. As an error of the connection it would
/// come back with every reconnect.
#[tokio::test]
async fn a_message_over_the_limit_is_refused_and_the_connection_stays() {
    // MQTT 5: the broker takes packets of at most 1000 bytes.
    for (version, first, size) in [
        (Version::V311, &[][..], 1024 * 1024),
        (Version::V5, &[0x27, 0, 0, 3, 0xe8][..], 1000),
    ] {
        let port = broker_with(version == Version::V5, first).await;
        let (publisher, mut events) = connect(&settings(version, port)).unwrap();
        while !matches!(events.next().await, LinkEvent::Connected { .. }) {}
        let large = Message {
            payload: vec![b'1'; size],
            ..message("kept/large")
        };
        assert_eq!(
            publisher.publish_tracked(&large, 1).await,
            Err(LinkError::TooLarge)
        );
        publisher
            .publish_tracked(&message("kept/c"), 2)
            .await
            .unwrap();
        let next = async {
            loop {
                match events.next().await {
                    LinkEvent::Other => {}
                    event => return event,
                }
            }
        };
        let event = tokio::time::timeout(Duration::from_secs(5), next).await;
        assert_eq!(event.unwrap(), LinkEvent::Delivered { token: 2 });
    }
}

/// Sends one PUBLISH of `size` payload bytes and then a small one, after the CONNACK.
async fn sender(v5: bool, size: usize) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = socket.read(&mut [0; 1024]).await;
            let mut all = if v5 {
                connack5(&[])
            } else {
                vec![0x20, 2, 0, 0]
            };
            for size in [size, 1] {
                let mut body = vec![0, 1, b't'];
                body.extend(v5.then_some(0));
                body.resize(body.len() + size, b'x');
                all.push(0x30);
                let mut left = body.len();
                loop {
                    let more = if left > 127 { 0x80 } else { 0 };
                    all.push(u8::try_from(left % 128).unwrap() | more);
                    left /= 128;
                    if left == 0 {
                        break;
                    }
                }
                all.extend_from_slice(&body);
            }
            let _ = socket.write_all(&all).await;
            // Stays open until the client leaves.
            let _ = socket.read_to_end(&mut Vec::new()).await;
        }
    });
    port
}

/// The payload sizes that arrive on the first connection.
async fn sizes(version: Version, size: usize) -> Vec<usize> {
    let port = sender(version == Version::V5, size).await;
    let (_publisher, mut events) = connect(&settings(version, port)).unwrap();
    let mut seen = Vec::new();
    let all = async {
        while seen.len() < 2 {
            match events.next().await {
                LinkEvent::Message { payload, .. } => seen.push(payload.len()),
                LinkEvent::Disconnected { reason } => panic!("{reason}"),
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), all)
        .await
        .unwrap();
    seen
}

#[tokio::test]
async fn a_payload_of_100_kib_arrives_with_both_versions() {
    for version in [Version::V311, Version::V5] {
        assert_eq!(sizes(version, 100 * 1024).await, [100 * 1024, 1]);
    }
}

/// 3.1.1 cannot tell the broker a limit. The message is cut to one byte over it, so that the
/// receiver sees that it is too large, and the connection goes on.
#[tokio::test]
async fn a_huge_message_does_not_end_a_311_connection() {
    let limit = 1024 * 1024;
    let seen = sizes(Version::V311, 3 * limit).await;
    assert!(seen[0] > limit && seen[0] < limit + 70_000, "{seen:?}");
    assert_eq!(seen[1], 1);
}
