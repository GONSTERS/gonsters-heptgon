//! Subscribe, incoming messages and the replaceable will, against the testenv Mosquitto.
//!
//! Skipped without a broker unless `HEPTGON_REQUIRE_BROKER` is set (CI sets it).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]

use std::process::{Command, Stdio};
use std::time::Duration;

use heptgon_mqtt::client::{
    Events, LinkEvent, LinkSettings, PayloadKind, Publisher, Version, connect,
};
use heptgon_mqtt::message::Message;

const PLAIN: u16 = 11883;

fn host() -> String {
    std::env::var("HEPTGON_TEST_MQTT_HOST").unwrap_or_else(|_| "127.0.0.1".into())
}

fn broker_up() -> bool {
    use std::net::ToSocketAddrs;
    let up = (0..3).any(|_| {
        (host().as_str(), PLAIN)
            .to_socket_addrs()
            .ok()
            .and_then(|mut a| a.next())
            .is_some_and(|a| {
                std::net::TcpStream::connect_timeout(&a, Duration::from_secs(3)).is_ok()
            })
    });
    if !up {
        assert!(
            std::env::var_os("HEPTGON_REQUIRE_BROKER").is_none(),
            "broker not reachable on {}:{PLAIN} and HEPTGON_REQUIRE_BROKER is set",
            host()
        );
        eprintln!("SKIPPED: no broker on {}:{PLAIN}", host());
    }
    up
}

fn unique(name: &str) -> String {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("heptgon-mqtt-test/{}-{n}/{name}", std::process::id())
}

fn settings(version: Version, will: Message) -> LinkSettings {
    LinkSettings {
        host: host(),
        port: PLAIN,
        client_id: unique("c").replace('/', "-"),
        version,
        username: None,
        password: None,
        tls: None,
        keep_alive: Duration::from_secs(5),
        will,
        payload_kind: PayloadKind::Binary,
        queue: 16,
    }
}

fn will(topic: &str, payload: &[u8]) -> Message {
    Message {
        topic: topic.into(),
        payload: payload.to_vec(),
        retain: false,
        qos: 1,
    }
}

async fn wait_connected(events: &mut impl Events) {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let LinkEvent::Connected { .. } = events.next().await {
                return;
            }
        }
    })
    .await
    .expect("connected within 15 s");
}

async fn subscribe_and_receive(version: Version) {
    let topic = unique("binary");
    let (sub, mut sub_events) = connect(&settings(version, will(&unique("w"), b"x"))).unwrap();
    let (publisher, mut pub_events) =
        connect(&settings(version, will(&unique("w"), b"x"))).unwrap();
    wait_connected(&mut sub_events).await;
    wait_connected(&mut pub_events).await;
    sub.subscribe(&topic, 1).await.unwrap();
    // Not valid UTF-8 on purpose: Sparkplug payloads are protobuf.
    let payload = vec![0xff, 0x00, 0xfe, 0x80, 0x01];
    let pump = tokio::spawn(async move {
        loop {
            pub_events.next().await;
        }
    });
    // The SUBACK races with the publish; publish until the subscriber sees it.
    let got = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            publisher
                .publish(&Message {
                    topic: topic.clone(),
                    payload: payload.clone(),
                    retain: false,
                    qos: 1,
                })
                .await
                .unwrap();
            let next = tokio::time::timeout(Duration::from_millis(500), sub_events.next()).await;
            if let Ok(LinkEvent::Message { topic, payload }) = next {
                return (topic, payload);
            }
        }
    })
    .await
    .expect("a message within 15 s");
    pump.abort();
    assert!(got.0.ends_with("/binary"));
    assert_eq!(got.1, payload, "binary payload arrives unchanged");
}

#[tokio::test(flavor = "multi_thread")]
async fn subscribe_delivers_binary_messages_v311() {
    if broker_up() {
        subscribe_and_receive(Version::V311).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn subscribe_delivers_binary_messages_v5() {
    if broker_up() {
        subscribe_and_receive(Version::V5).await;
    }
}

/// `set_will` before the first connection replaces the will: an abrupt drop publishes the new one.
async fn replaced_will_is_published(version: Version) {
    let topic = unique("will");
    let reader = Command::new("mosquitto_sub")
        .args(["-h", &host(), "-p", &PLAIN.to_string()])
        .args(["-t", &topic, "-C", "1", "-W", "15", "-q", "1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;

    let (publisher, mut events) = connect(&settings(version, will(&topic, b"old"))).unwrap();
    events.set_will(&will(&topic, b"new"));
    wait_connected(&mut events).await;
    // Drop without DISCONNECT: the broker publishes the will.
    drop(publisher);
    drop(events);

    let out = tokio::task::spawn_blocking(move || reader.wait_with_output().unwrap())
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "new");
}

#[tokio::test(flavor = "multi_thread")]
async fn replaced_will_is_published_v311() {
    if broker_up() {
        replaced_will_is_published(Version::V311).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn replaced_will_is_published_v5() {
    if broker_up() {
        replaced_will_is_published(Version::V5).await;
    }
}
