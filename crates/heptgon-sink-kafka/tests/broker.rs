//! Against a real Apache Kafka broker. Set `HEPTGON_TEST_KAFKA_HOST`; the broker needs the topic
//! `heptgon-test` (3 partitions), a plain listener on 9092 and a SASL/PLAIN listener on 9094 with
//! the user `heptgon` / `test`.
#![allow(clippy::unwrap_used, clippy::print_stderr, clippy::panic)]

use std::time::Duration;

use heptgon_mqtt::client::{Events, LinkEvent, Password, Publisher};
use heptgon_mqtt::message::Message;
use heptgon_sink_kafka::{KafkaEvents, Login, Mechanism, Options, connect};
use tokio::time::timeout;

fn options(host: &str, port: u16) -> Options {
    Options {
        brokers: vec![format!("{host}:{port}")],
        topic: "heptgon-test".into(),
        tls: None,
        login: None,
        batch_max: 10,
        timeout: Duration::from_secs(10),
    }
}

fn host() -> Option<String> {
    let host = std::env::var("HEPTGON_TEST_KAFKA_HOST").ok();
    if host.is_none() {
        eprintln!("skipped: HEPTGON_TEST_KAFKA_HOST is not set");
    }
    host
}

async fn next(events: &mut KafkaEvents) -> LinkEvent {
    timeout(Duration::from_secs(30), events.next())
        .await
        .unwrap()
}

fn message(topic: &str, payload: Vec<u8>) -> Message {
    Message {
        topic: topic.into(),
        payload,
        ..Message::default()
    }
}

fn login(password: &str) -> Login {
    Login {
        mechanism: Mechanism::Plain,
        username: "heptgon".into(),
        password: Password::new(password.into()),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn records_are_acknowledged_and_a_too_large_one_is_rejected_alone() {
    let Some(host) = host() else { return };
    let (publisher, mut events) = connect(options(&host, 9092)).unwrap();
    assert!(matches!(
        next(&mut events).await,
        LinkEvent::Connected { .. }
    ));
    for token in 0..25u64 {
        let key = format!("uns/a/point{}", token % 5);
        // One record above the broker's default limit of about 1 MB.
        let size = if token == 7 { 2_000_000 } else { 20 };
        publisher
            .publish_tracked(&message(&key, vec![b'x'; size]), token)
            .await
            .unwrap();
    }
    let (mut delivered, mut rejected) = (Vec::new(), Vec::new());
    while delivered.len() + rejected.len() < 25 {
        match next(&mut events).await {
            LinkEvent::Delivered { token } => delivered.push(token),
            LinkEvent::Rejected { token } => rejected.push(token),
            other => panic!("{other:?}"),
        }
    }
    delivered.sort_unstable();
    assert_eq!(rejected, [7]);
    assert_eq!(delivered, (0..25).filter(|t| *t != 7).collect::<Vec<_>>());
    publisher.disconnect().await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        LinkEvent::Disconnected { .. }
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_login_is_accepted_and_a_wrong_password_is_not_named() {
    let Some(host) = host() else { return };
    let mut good = options(&host, 9094);
    good.login = Some(login("test"));
    let (_publisher, mut events) = connect(good).unwrap();
    assert!(matches!(
        next(&mut events).await,
        LinkEvent::Connected { .. }
    ));

    let mut bad = options(&host, 9094);
    bad.login = Some(login("wrong-secret"));
    bad.timeout = Duration::from_secs(5);
    let (_publisher, mut events) = connect(bad).unwrap();
    let LinkEvent::Disconnected { reason } = next(&mut events).await else {
        panic!("connected with a wrong password");
    };
    assert!(!reason.contains("wrong-secret"), "{reason}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_topic_is_reported_and_not_created() {
    let Some(host) = host() else { return };
    let mut o = options(&host, 9092);
    o.topic = "heptgon-absent".into();
    for _ in 0..2 {
        let (_publisher, mut events) = connect(o.clone()).unwrap();
        let LinkEvent::Disconnected { reason } = next(&mut events).await else {
            panic!("connected to a topic that does not exist");
        };
        assert!(reason.contains("topic does not exist"), "{reason}");
    }
}
