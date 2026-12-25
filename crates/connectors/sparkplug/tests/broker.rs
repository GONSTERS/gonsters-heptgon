//! Against the test broker (`just testenv-up`), with an edge node played by this test. Skipped
//! without a broker unless `HEPTGON_REQUIRE_BROKER` is set.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use heptgon_connector_sdk::{Connector, PointSpec};
use heptgon_connector_sparkplug::{SparkplugIngestConnector, SparkplugIngestOptions, Version};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::Quality;
use heptgon_core::value::DataType;
use heptgon_mqtt::client::{self, Events, LinkEvent, LinkSettings, PayloadKind, Publisher};
use heptgon_mqtt::message::Message;
use heptgon_sparkplug_proto::{Metric, Payload, datatype, metric};

#[tokio::test]
async fn births_data_and_death_reach_the_points() {
    let host = std::env::var("HEPTGON_TEST_MQTT_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let group = format!("ingest{}", std::process::id());
    let options = SparkplugIngestOptions {
        host: host.clone(),
        port: 11883,
        version: Version::V311,
        tls: None,
        client_id: format!("{group}-reader"),
        username: None,
        password: None,
        group_id: group.clone(),
        edge_node_id: "n1".into(),
        timeout: Duration::from_secs(5),
    };
    let h = Hierarchy::new(&[Level::Asset]).unwrap();
    let points = [PointSpec {
        id: PointId::new(
            AssetPath::parse(&h, "a").unwrap(),
            PointPath::parse("temp").unwrap(),
        ),
        address: "d1|temp".into(),
        data_type: DataType::Float64,
        interval: Duration::from_millis(100),
    }];
    let mut connector = SparkplugIngestConnector::new(options, &points).unwrap();
    if connector.connect().await.is_err() {
        assert!(
            std::env::var("HEPTGON_REQUIRE_BROKER").is_err(),
            "HEPTGON_REQUIRE_BROKER is set but no broker answers"
        );
        return;
    }
    let mut updates = connector.subscribe(&points).await.unwrap();

    let (publisher, mut events) = client::connect(&LinkSettings {
        host,
        port: 11883,
        client_id: format!("{group}-edge"),
        version: client::Version::V311,
        username: None,
        password: None,
        tls: None,
        keep_alive: Duration::from_secs(30),
        will: Message::default(),
        payload_kind: PayloadKind::Binary,
        queue: 16,
    })
    .unwrap();
    while !matches!(events.next().await, LinkEvent::Connected { .. }) {}
    let drive = tokio::spawn(async move {
        loop {
            events.next().await;
        }
    });
    // The subscriptions of the reader must be in place before anything is published.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let send = async |kind: &str, seq: u64, value: Option<f64>| {
        let metrics = value
            .map(|v| Metric {
                name: Some("temp".into()),
                datatype: Some(datatype::DOUBLE),
                value: Some(metric::Value::DoubleValue(v)),
                ..Metric::default()
            })
            .into_iter()
            .collect();
        let payload = Payload {
            seq: Some(seq),
            metrics,
            ..Payload::default()
        };
        publisher
            .publish(&Message {
                topic: format!("spBv1.0/{group}/{kind}/n1/d1"),
                payload: payload.to_bytes(),
                qos: 1,
                retain: false,
            })
            .await
            .unwrap();
    };
    // Only the newest value of a point is kept, so each step is awaited.
    let mut seen = Vec::new();
    for (kind, seq, value) in [
        ("DBIRTH", 1, Some(20.0)),
        ("DDATA", 2, Some(21.0)),
        ("DDEATH", 3, None),
    ] {
        send(kind, seq, value).await;
        let event = tokio::time::timeout(Duration::from_secs(10), updates.recv())
            .await
            .expect("an update");
        seen.push(format!("{event:?}"));
    }
    let read = connector.read(&points).await.unwrap();
    assert_eq!(read[0].quality, Quality::Bad, "{seen:?}");
    assert!(
        seen[0].contains("20.0") && seen[1].contains("21.0"),
        "{seen:?}"
    );
    connector.disconnect().await;
    drive.abort();
}
