//! The transport against a small HTTP server that answers from a script.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_buffer::{MemQueue, Overflow, QueueConfig};
use heptgon_core::epoch::{Epoch, Seq};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::names::Segment;
use heptgon_core::quality::Quality;
use heptgon_core::sample::{Sample, SampleParts, SourceRef};
use heptgon_core::time::UtcTime;
use heptgon_core::topic::Namespace;
use heptgon_core::value::Value;
use heptgon_mqtt::client::{Events, LinkEvent, Password, Publisher, TlsSettings};
use heptgon_mqtt::message::Message;
use heptgon_sink_http::{Format, Options, connect};
use heptgon_sink_json::encode::{NodeInfo, Options as JsonOptions};
use heptgon_sink_json::sink::{DeliverySettings, Input, Setup, SinkStatus, run};
use serde_json::Value as Json;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};

/// What the server got: the request head and the parsed body, and what it answered.
type Seen = Arc<Mutex<Vec<(String, Json, u16)>>>;

async fn read_request(stream: &mut TcpStream) -> (String, Vec<u8>) {
    let mut data = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let n = stream.read(&mut chunk).await.unwrap();
        assert!(n > 0, "the request ended early");
        data.extend_from_slice(&chunk[..n]);
        let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8(data[..end].to_vec()).unwrap();
        let length: usize = head
            .lines()
            .find_map(|l| {
                l.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(str::to_owned)
            })
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        if data.len() >= end + 4 + length {
            return (head, data[end + 4..end + 4 + length].to_vec());
        }
    }
}

/// Answers each request with the status `answer` gives for its body.
async fn server(answer: impl Fn(usize, &Json) -> u16 + Send + 'static) -> (u16, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Seen::default();
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        for n in 0..1000 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (head, body) = read_request(&mut stream).await;
            let body: Json = serde_json::from_slice(&body)
                .unwrap_or_else(|_| Json::String(String::from_utf8(body).unwrap()));
            let status = answer(n, &body);
            log.lock().unwrap().push((head, body, status));
            let reply =
                format!("HTTP/1.1 {status} x\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
            stream.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    (port, seen)
}

fn options(port: u16) -> Options {
    Options {
        host: "127.0.0.1".into(),
        port,
        path: "/ingest?site=a".into(),
        tls: None,
        username: None,
        password: None,
        batch_max: 10,
        timeout: Duration::from_secs(5),
        format: Format::Messages,
    }
}

fn message(topic: &str, payload: &str) -> Message {
    Message {
        topic: topic.into(),
        payload: payload.as_bytes().to_vec(),
        retain: false,
        qos: 1,
    }
}

async fn next(events: &mut impl Events) -> LinkEvent {
    tokio::time::timeout(Duration::from_secs(10), events.next())
        .await
        .expect("an event")
}

fn connected(event: &LinkEvent) -> bool {
    matches!(event, LinkEvent::Connected { .. })
}

#[tokio::test]
async fn a_batch_is_one_post_and_its_messages_are_acknowledged() {
    let (port, seen) = server(|_, _| 204).await;
    let (publisher, mut events) = connect(options(port)).unwrap();
    assert!(connected(&next(&mut events).await));
    publisher
        .publish(&message("a/meta", r#"{"n":1}"#))
        .await
        .unwrap();
    publisher
        .publish_tracked(&message("a/data", "2"), 7)
        .await
        .unwrap();
    assert_eq!(next(&mut events).await, LinkEvent::Delivered { token: 7 });
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let (head, body, _) = &seen[0];
    assert!(head.starts_with("POST /ingest?site=a HTTP/1.1"), "{head}");
    assert!(!head.to_ascii_lowercase().contains("authorization"));
    assert_eq!(
        *body,
        serde_json::json!([
            { "topic": "a/meta", "payload": { "n": 1 } },
            { "topic": "a/data", "payload": 2 },
        ])
    );
}

#[tokio::test]
async fn an_error_answer_is_a_lost_link_and_what_waited_is_not_sent_twice() {
    let (port, seen) = server(|n, _| if n == 0 { 503 } else { 200 }).await;
    let (publisher, mut events) = connect(options(port)).unwrap();
    assert!(connected(&next(&mut events).await));
    publisher
        .publish_tracked(&message("t", "1"), 1)
        .await
        .unwrap();
    assert_eq!(
        next(&mut events).await,
        LinkEvent::Disconnected {
            reason: "HTTP status 503".into()
        }
    );
    // Queued after the failure and before the retry: the sink will send it again itself.
    publisher
        .publish_tracked(&message("t", "2"), 2)
        .await
        .unwrap();
    assert!(connected(&next(&mut events).await));
    publisher
        .publish_tracked(&message("t", "3"), 3)
        .await
        .unwrap();
    assert_eq!(next(&mut events).await, LinkEvent::Delivered { token: 3 });
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn one_bad_message_does_not_take_its_batch_with_it() {
    let (port, _) = server(|_, body| {
        let bad = body
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["payload"] == "bad");
        if bad { 400 } else { 200 }
    })
    .await;
    let (publisher, mut events) = connect(options(port)).unwrap();
    assert!(connected(&next(&mut events).await));
    for (token, payload) in ["1", "2", "\"bad\"", "4"].into_iter().enumerate() {
        publisher
            .publish_tracked(&message("t", payload), token as u64)
            .await
            .unwrap();
    }
    let mut got = VecDeque::new();
    for _ in 0..4 {
        got.push_back(next(&mut events).await);
    }
    assert_eq!(
        got,
        [
            LinkEvent::Delivered { token: 0 },
            LinkEvent::Delivered { token: 1 },
            LinkEvent::Rejected { token: 2 },
            LinkEvent::Delivered { token: 3 },
        ]
    );
}

#[tokio::test]
async fn credentials_need_https_and_are_not_in_the_error() {
    let mut o = options(1);
    o.password = Some(Password::new("s3cret".into()));
    let error = connect(o.clone()).err().unwrap().to_string();
    assert_eq!(error, "credentials are only sent over https");
    o.tls = Some(TlsSettings {
        ca_pem: Some(b"not a certificate".to_vec()),
        identity: None,
    });
    assert!(!connect(o).err().unwrap().to_string().contains("s3cret"));
}

#[tokio::test]
async fn the_sink_keeps_its_records_until_the_endpoint_takes_them() {
    // The endpoint is down for the first two requests.
    let (port, seen) = server(|n, _| if n < 2 { 500 } else { 200 }).await;
    let (publisher, events) = connect(options(port)).unwrap();
    let hierarchy = Hierarchy::new(&[Level::Line, Level::Asset]).unwrap();
    let point = PointId::new(
        AssetPath::parse(&hierarchy, "line1/cnc01").unwrap(),
        PointPath::parse("a").unwrap(),
    );
    let setup = Setup {
        ns: Namespace::new(
            Segment::new("example").unwrap(),
            Segment::new("duisburg").unwrap(),
            hierarchy,
        ),
        node: NodeInfo {
            node: Segment::new("edge-01").unwrap(),
            version: "0.1.0".into(),
            epoch: Epoch::from_u64(5),
            started: UtcTime::now(),
            heartbeat_s: 30,
            standby_of: None,
            shared: None,
        },
        options: JsonOptions {
            qos: 1,
            retain_data: true,
            include_source: false,
        },
        points: Vec::new(),
        connections: Vec::new(),
        shutdown_grace: Duration::from_secs(1),
        delivery: DeliverySettings {
            window: 8,
            replay_max_msgs_per_s: 0,
            expire_every: Duration::from_secs(1),
            sync_every: None,
            republish_state: false,
        },
        publish_latency: None,
    };
    let queue = MemQueue::new(QueueConfig {
        max_bytes: 1 << 20,
        max_age: Duration::from_secs(3600),
        overflow: Overflow::DropOldest,
    });
    let (input, input_rx) = mpsc::channel(16);
    let (stop, stop_rx) = watch::channel(false);
    let (status_tx, status) = watch::channel(SinkStatus::default());
    let sink = tokio::spawn(run(
        setup, publisher, events, queue, input_rx, stop_rx, status_tx,
    ));
    let sample = Sample::new(SampleParts {
        point,
        value: Some(Value::F64(21.5)),
        quality: Quality::Good,
        quality_reason: None,
        source_ts: None,
        edge_ts: UtcTime::now(),
        seq: Seq::new(1).unwrap(),
        epoch: Epoch::from_u64(5),
        source: SourceRef {
            connection: Segment::new("cnc01").unwrap(),
            address: "a".into(),
        },
    })
    .unwrap();
    input.send(Input::Sample(sample)).await.unwrap();
    let delivered = async {
        while status.borrow().acked < 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), delivered)
        .await
        .expect("the sample arrives");
    stop.send(true).unwrap();
    sink.await.unwrap().unwrap();
    let seen = seen.lock().unwrap();
    let values: Vec<_> = seen
        .iter()
        .filter(|(_, _, status)| *status == 200)
        .flat_map(|(_, body, _)| body.as_array().unwrap().clone())
        .filter(|m| m["topic"] == "example/duisburg/line1/cnc01/data/a")
        .collect();
    assert_eq!(values.len(), 1, "{values:?}");
    assert_eq!(values[0]["payload"]["v"], 21.5);
}

#[tokio::test]
async fn influx_gets_one_line_for_each_sample_and_nothing_else() {
    let (port, seen) = server(|_, _| 204).await;
    let mut o = options(port);
    o.format = Format::InfluxLines;
    let (publisher, mut events) = connect(o).unwrap();
    assert!(connected(&next(&mut events).await));
    let data = |v: &str| {
        format!(r#"{{"v":{v},"q":"good","ts":"2025-12-12T08:00:00.000Z","seq":2,"ep":"ab"}}"#)
    };
    // Metadata is no sample: acknowledged without a request.
    publisher
        .publish_tracked(&message("e/s/l/meta/x", "{}"), 1)
        .await
        .unwrap();
    assert_eq!(next(&mut events).await, LinkEvent::Delivered { token: 1 });
    assert!(seen.lock().unwrap().is_empty());
    publisher
        .publish(&message("e/s/l 1/data/x=y", &data("2.5")))
        .await
        .unwrap();
    publisher
        .publish_tracked(&message("e/s/l/data/t", &data(r#""say \"hi\"""#)), 2)
        .await
        .unwrap();
    assert_eq!(next(&mut events).await, LinkEvent::Delivered { token: 2 });
    let seen = seen.lock().unwrap();
    let text: Vec<_> = seen
        .iter()
        .flat_map(|(_, body, _)| body.as_str().unwrap().lines())
        .collect();
    assert_eq!(
        text,
        [
            r#"heptgon,asset=e/s/l\ 1,point=x\=y value=2.5,quality="good",seq=2i,ep="ab" 1765526400000"#,
            r#"heptgon,asset=e/s/l,point=t value_text="say \"hi\"",quality="good",seq=2i,ep="ab" 1765526400000"#,
        ]
    );
}
