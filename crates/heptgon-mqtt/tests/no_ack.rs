//! A broker that keeps the connection but never acknowledges a publish, as AWS IoT Core does
//! for a retained message over its rate. Without a limit the queue of an output stands still.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use heptgon_mqtt::client::{
    Events as _, LinkEvent, LinkSettings, PayloadKind, Publisher as _, Version, connect,
};
use heptgon_mqtt::message::Message;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

/// Acknowledges every publish except those to `lost/...`, and answers pings.
async fn serve(mut socket: TcpStream, v5: bool) {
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
            1 if v5 => vec![0x20, 3, 0, 0, 0],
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
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            tokio::spawn(serve(socket, v5));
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

async fn a_missing_acknowledgement_ends_the_connection(version: Version) {
    let settings = LinkSettings {
        host: "127.0.0.1".into(),
        port: broker(version == Version::V5).await,
        client_id: "no-ack".into(),
        version,
        username: None,
        password: None,
        tls: None,
        keep_alive: Duration::from_secs(30),
        will: message(""),
        payload_kind: PayloadKind::Json,
        queue: 16,
    };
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
