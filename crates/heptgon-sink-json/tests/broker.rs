//! Tests against a real broker: the testenv Mosquitto (plain 11883, TLS 18883).
//!
//! An independent C client (`mosquitto_sub`) reads what our client published. Without a
//! reachable broker the tests are skipped, unless `HEPTGON_REQUIRE_BROKER` is set (CI sets it).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]

use std::process::Command;
use std::time::Duration;

use heptgon_sink_json::client::{
    Events, LinkEvent, LinkSettings, Password, Publisher, TlsSettings, Version, connect,
};
use heptgon_sink_json::message::Message;

const PLAIN: u16 = 11883;
const TLS: u16 = 18883;

fn host() -> String {
    std::env::var("HEPTGON_TEST_MQTT_HOST").unwrap_or_else(|_| "127.0.0.1".into())
}

fn ca_path() -> String {
    format!(
        "{}/../../testenv/compose/certs/ca.crt",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn broker_up() -> bool {
    use std::net::ToSocketAddrs;
    // Docker Desktop sometimes takes longer than one timeout to forward a new connection.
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
        eprintln!(
            "SKIPPED: no broker on {}:{PLAIN} (run: just testenv-up)",
            host()
        );
    }
    up
}

fn unique(name: &str) -> String {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("heptgon-test/{}-{n}/{name}", std::process::id())
}

fn settings(version: Version, tls: bool, will: Message) -> LinkSettings {
    LinkSettings {
        host: host(),
        port: if tls { TLS } else { PLAIN },
        client_id: unique("c").replace('/', "-"),
        version,
        username: None,
        password: None,
        tls: tls.then(|| TlsSettings {
            identity: None,
            ca_pem: Some(std::fs::read(ca_path()).unwrap()),
        }),
        keep_alive: Duration::from_secs(5),
        will,
        payload_kind: heptgon_sink_json::client::PayloadKind::Json,
        queue: 16,
    }
}

fn msg(topic: &str, payload: &str, retain: bool) -> Message {
    Message {
        topic: topic.into(),
        payload: payload.as_bytes().to_vec(),
        retain,
        qos: 1,
    }
}

/// Reads one message from `topic` with an independent client (`mosquitto_sub`).
///
/// A failed attempt is reported with its stderr and retried: the reader is a separate process
/// that has to connect first, and a transient failure there says nothing about our client.
fn read_one(topic: &str, version: Version, tls: bool) -> String {
    let mut last = String::new();
    for attempt in 1..=3 {
        let mut cmd = Command::new("mosquitto_sub");
        cmd.args([
            "-h",
            &host(),
            "-p",
            &(if tls { TLS } else { PLAIN }).to_string(),
        ])
        .args(["-t", topic, "-C", "1", "-W", "5", "-q", "1"])
        .args([
            "-V",
            if version == Version::V5 {
                "mqttv5"
            } else {
                "mqttv311"
            },
        ]);
        if tls {
            cmd.args(["--cafile", &ca_path()]);
        }
        let out = cmd.output().unwrap();
        if out.status.success() {
            return String::from_utf8(out.stdout).unwrap().trim().to_owned();
        }
        last = format!(
            "attempt {attempt}: {:?}, stderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        eprintln!("mosquitto_sub failed: {last}");
    }
    unreachable!("no message on {topic} after 3 attempts; last: {last}")
}

async fn wait_connected(events: &mut impl Events) {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            match events.next().await {
                LinkEvent::Connected { .. } => return,
                // The client reconnects by itself. A first attempt can time out when Docker Desktop
                // forwards the port slowly; the sink handles that the same way.
                LinkEvent::Disconnected { reason } => eprintln!("connect attempt failed: {reason}"),
                LinkEvent::Other
                | LinkEvent::Message { .. }
                | LinkEvent::Delivered { .. }
                | LinkEvent::Rejected { .. } => {}
            }
        }
    })
    .await
    .expect("no CONNACK within 15 s");
}

async fn round_trip(version: Version, tls: bool) {
    if !broker_up() {
        return;
    }
    let topic = unique("data");
    let (publisher, mut events) =
        connect(&settings(version, tls, msg(&unique("will"), "x", false))).unwrap();
    wait_connected(&mut events).await;
    let message = msg(&topic, r#"{"v":1}"#, true);
    publisher.publish(&message).await.unwrap();
    // Like the sink, republish after every reconnect: a QoS 1 message queued when the link
    // dropped is not guaranteed to be redelivered (clean session).
    let again = publisher.clone();
    let pump = tokio::spawn(async move {
        loop {
            match events.next().await {
                LinkEvent::Connected { .. } => {
                    let _ = again.publish(&message).await;
                }
                LinkEvent::Disconnected { reason } => {
                    eprintln!("link dropped during test: {reason}");
                }
                LinkEvent::Other
                | LinkEvent::Message { .. }
                | LinkEvent::Delivered { .. }
                | LinkEvent::Rejected { .. } => {}
            }
        }
    });

    // Give the broker time to store it, then read it with a different client.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let t = topic.clone();
    let got = tokio::task::spawn_blocking(move || read_one(&t, version, tls))
        .await
        .unwrap();
    assert_eq!(got, r#"{"v":1}"#);

    // Clear the retained message and leave cleanly.
    publisher.publish(&msg(&topic, "", true)).await.unwrap();
    publisher.disconnect().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    pump.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn mqtt311_plain() {
    round_trip(Version::V311, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mqtt311_tls() {
    round_trip(Version::V311, true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mqtt5_plain() {
    round_trip(Version::V5, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mqtt5_tls() {
    round_trip(Version::V5, true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tls_rejects_an_untrusted_broker() {
    if !broker_up() {
        return;
    }
    let mut s = settings(Version::V311, true, msg(&unique("will"), "x", false));
    // System roots do not include the throwaway test CA.
    s.tls = Some(TlsSettings::default());
    let (_p, mut events) = connect(&s).unwrap();
    let verdict = tokio::time::timeout(Duration::from_secs(40), async {
        loop {
            if let LinkEvent::Disconnected { reason } = events.next().await {
                // A slow first attempt can end in a plain timeout; keep going until the
                // certificate check itself fails.
                if reason.contains("Network timeout") {
                    continue;
                }
                return reason;
            }
        }
    })
    .await
    .expect("no TLS verdict within 40 s");
    assert!(
        verdict.to_lowercase().contains("certificate") || verdict.contains("Tls"),
        "{verdict}"
    );
}

async fn will_is_published(version: Version, tls: bool) {
    if !broker_up() {
        return;
    }
    let will_topic = unique("status");
    let (publisher, mut events) = connect(&settings(
        version,
        tls,
        msg(&will_topic, r#"{"online":false}"#, true),
    ))
    .unwrap();
    wait_connected(&mut events).await;
    // An abrupt drop (no DISCONNECT) makes the broker publish the will.
    drop(publisher);
    drop(events);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let t = will_topic.clone();
    let got = tokio::task::spawn_blocking(move || read_one(&t, version, tls))
        .await
        .unwrap();
    assert_eq!(got, r#"{"online":false}"#);

    // Clear the retained will.
    let (p2, mut e2) = connect(&settings(version, tls, msg(&unique("will"), "x", false))).unwrap();
    wait_connected(&mut e2).await;
    let pump = tokio::spawn(async move {
        loop {
            e2.next().await;
        }
    });
    p2.publish(&msg(&will_topic, "", true)).await.unwrap();
    p2.disconnect().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    pump.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn will_311() {
    will_is_published(Version::V311, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn will_5_over_tls() {
    will_is_published(Version::V5, true).await;
}

#[test]
fn password_is_redacted_in_settings_debug() {
    let mut s = settings(Version::V311, false, msg("t", "x", false));
    s.password = Some(Password::new("hunter2".into()));
    s.username = Some("u".into());
    assert!(!format!("{s:?}").contains("hunter2"));
}

/// Publishes `items` and waits until every token was reported. Like the sink, it republishes
/// what is still missing after every reconnect: a drop loses requests that were in flight.
async fn deliver_all(
    publisher: &impl Publisher,
    events: &mut impl Events,
    items: &[(Message, u64)],
) -> Vec<u64> {
    let mut missing: Vec<u64> = items.iter().map(|(_, t)| *t).collect();
    for (m, t) in items {
        publisher.publish_tracked(m, *t).await.unwrap();
    }
    let mut got = Vec::new();
    tokio::time::timeout(Duration::from_secs(40), async {
        while !missing.is_empty() {
            match events.next().await {
                LinkEvent::Delivered { token } => {
                    missing.retain(|t| *t != token);
                    got.push(token);
                }
                LinkEvent::Rejected { token } => unreachable!("token {token} was rejected"),
                LinkEvent::Connected { .. } => {
                    for (m, t) in items {
                        if missing.contains(t) {
                            publisher.publish_tracked(m, *t).await.unwrap();
                        }
                    }
                }
                LinkEvent::Disconnected { reason } => eprintln!("link dropped: {reason}"),
                LinkEvent::Other | LinkEvent::Message { .. } => {}
            }
        }
    })
    .await
    .expect("acknowledgements did not arrive in 40 s");
    got
}

async fn delivery_is_reported(version: Version) {
    if !broker_up() {
        return;
    }
    let (publisher, mut events) =
        connect(&settings(version, false, msg(&unique("will"), "x", false))).unwrap();
    wait_connected(&mut events).await;
    let topic = unique("tracked");
    let mut qos0 = msg(&topic, "zero", false);
    qos0.qos = 0;
    let items = [
        (msg(&topic, "one", false), 41),
        (qos0, 42),
        (msg(&topic, "two", false), 43),
    ];
    let mut got = deliver_all(&publisher, &mut events, &items).await;
    got.sort_unstable();
    got.dedup();
    assert_eq!(got, vec![41, 42, 43]);
    // A message nobody tracks produces no report.
    publisher
        .publish(&msg(&topic, "untracked", false))
        .await
        .unwrap();
    let extra = tokio::time::timeout(Duration::from_millis(800), async {
        loop {
            if let LinkEvent::Delivered { token } = events.next().await {
                return token;
            }
        }
    })
    .await;
    assert!(extra.is_err(), "unexpected report {extra:?}");
    publisher.disconnect().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_is_reported_mqtt311() {
    delivery_is_reported(Version::V311).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_is_reported_mqtt5() {
    delivery_is_reported(Version::V5).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disconnect_is_reported_before_the_retry_delay() {
    // Nothing listens on port 1: the connection is refused at once.
    let mut s = settings(Version::V311, false, msg(&unique("will"), "x", false));
    s.host = "127.0.0.1".into();
    s.port = 1;
    let (_p, mut events) = connect(&s).unwrap();
    let t0 = std::time::Instant::now();
    assert!(matches!(
        events.next().await,
        LinkEvent::Disconnected { .. }
    ));
    let first = t0.elapsed();
    assert!(
        first < Duration::from_millis(500),
        "reported after {first:?}"
    );
    // The back-off is paid before the next attempt.
    let t1 = std::time::Instant::now();
    assert!(matches!(
        events.next().await,
        LinkEvent::Disconnected { .. }
    ));
    assert!(
        t1.elapsed() >= Duration::from_millis(900),
        "{:?}",
        t1.elapsed()
    );
}
