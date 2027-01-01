//! Against a real broker: runs when `HEPTGON_TEST_AMQP_HOST` names one (RabbitMQ, user and
//! password `heptgon`, port 5672). With `HEPTGON_TEST_AMQP_CA` the output uses TLS on port 5671.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use futures_util::StreamExt as _;
use heptgon_mqtt::client::{Events, LinkEvent, Password, Publisher, TlsSettings};
use heptgon_mqtt::message::Message;
use heptgon_sink_amqp::{Options, connect};
use lapin::options::{BasicConsumeOptions, QueueBindOptions, QueueDeclareOptions};
use lapin::types::FieldTable;
use lapin::{Connection, ConnectionProperties};

async fn next(events: &mut impl Events) -> LinkEvent {
    tokio::time::timeout(Duration::from_secs(20), events.next())
        .await
        .expect("an event")
}

fn options(host: &str, ca: Option<Vec<u8>>, exchange: &str) -> Options {
    Options {
        host: host.into(),
        port: if ca.is_some() { 5671 } else { 5672 },
        vhost: "/".into(),
        exchange: exchange.into(),
        username: Some("heptgon".into()),
        password: Some(Password::new("heptgon".into())),
        tls: ca.map(|ca_pem| TlsSettings {
            ca_pem: Some(ca_pem),
            identity: None,
        }),
        batch_max: 100,
        timeout: Duration::from_secs(10),
    }
}

#[tokio::test]
async fn messages_reach_a_bound_queue_and_a_missing_exchange_is_reported() {
    let Ok(host) = std::env::var("HEPTGON_TEST_AMQP_HOST") else {
        return;
    };
    let ca = std::env::var("HEPTGON_TEST_AMQP_CA")
        .ok()
        .map(|path| std::fs::read(path).unwrap());
    let admin = Connection::connect(
        &format!("amqp://heptgon:heptgon@{host}:5672/%2f"),
        ConnectionProperties::default(),
    )
    .await
    .unwrap();
    let channel = admin.create_channel().await.unwrap();
    let queue = channel
        .queue_declare(
            "".into(),
            QueueDeclareOptions {
                exclusive: true,
                ..Default::default()
            },
            FieldTable::default(),
        )
        .await
        .unwrap();
    channel
        .queue_bind(
            queue.name().clone(),
            "amq.topic".into(),
            "e.#".into(),
            QueueBindOptions::default(),
            FieldTable::default(),
        )
        .await
        .unwrap();
    let mut consumer = channel
        .basic_consume(
            queue.name().clone(),
            "test".into(),
            BasicConsumeOptions {
                no_ack: true,
                ..Default::default()
            },
            FieldTable::default(),
        )
        .await
        .unwrap();

    let message = Message {
        topic: "e/s/a/data/p".into(),
        payload: br#"{"v":1}"#.to_vec(),
        retain: false,
        qos: 1,
    };
    let (publisher, mut events) = connect(options(&host, ca.clone(), "amq.topic")).unwrap();
    assert!(matches!(
        next(&mut events).await,
        LinkEvent::Connected { .. }
    ));
    publisher.publish_tracked(&message, 7).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        LinkEvent::Delivered { token: 7 }
    ));
    let got = tokio::time::timeout(Duration::from_secs(10), consumer.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(got.routing_key.as_str(), "e.s.a.data.p");
    assert_eq!(got.data, br#"{"v":1}"#);
    assert_eq!(got.properties.delivery_mode(), &Some(2));

    let (publisher, mut events) = connect(options(&host, ca, "nothing-here")).unwrap();
    assert!(matches!(
        next(&mut events).await,
        LinkEvent::Connected { .. }
    ));
    publisher.publish_tracked(&message, 8).await.unwrap();
    match next(&mut events).await {
        LinkEvent::Disconnected { reason } => assert!(reason.contains("404"), "{reason}"),
        other => panic!("{other:?}"),
    }
}
