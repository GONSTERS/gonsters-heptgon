//! Commands and the primary host against a scripted MQTT client: rebirth, rate limit, ignored
//! commands, wait-for-host (FR-S05, FR-S07).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use common::*;
use heptgon_mqtt::client::LinkEvent;
use heptgon_sink_sparkplug::proto::{Metric, Payload, datatype, metric};

fn command(name: &str, value: bool) -> Vec<u8> {
    Payload {
        metrics: vec![Metric {
            name: Some(name.into()),
            datatype: Some(datatype::BOOLEAN),
            value: Some(metric::Value::BooleanValue(value)),
            ..Metric::default()
        }],
        ..Payload::default()
    }
    .to_bytes()
}

fn rebirth() -> Vec<u8> {
    command("Node Control/Rebirth", true)
}

const NCMD: &str = "spBv1.0/acme-duisburg/NCMD/edge-01";
const STATE: &str = "spBv1.0/STATE/scada";

impl Rig {
    async fn message(&self, topic: &str, payload: Vec<u8>) {
        self.link
            .send(LinkEvent::Message {
                topic: topic.into(),
                payload,
            })
            .unwrap();
        self.settle().await;
    }
    async fn state(&self, json: &str) {
        self.message(STATE, json.as_bytes().to_vec()).await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_node_subscribes_to_its_commands_and_only_to_a_configured_host() {
    let r = rig_host(None, Duration::from_secs(5));
    r.connect().await;
    let subs = r.subscriptions.lock().unwrap().clone();
    assert_eq!(
        subs,
        [
            (NCMD.to_owned(), 1),
            ("spBv1.0/acme-duisburg/DCMD/edge-01/#".to_owned(), 1)
        ]
    );

    let r = rig_host(Some("scada"), Duration::from_secs(5));
    r.connect().await;
    let subs = r.subscriptions.lock().unwrap().clone();
    assert_eq!(subs.len(), 3);
    assert_eq!(subs[2], (STATE.to_owned(), 1));
}

#[tokio::test(start_paused = true)]
async fn a_rebirth_command_sends_new_births_with_the_same_bdseq_and_a_fresh_seq() {
    let r = rig_host(None, Duration::from_secs(5));
    r.connect().await;
    r.take();
    r.feed(sample("speed", 1.0, 1)).await;
    r.feed(sample("speed", 2.0, 2)).await;
    r.take();

    r.message(NCMD, rebirth()).await;
    let got = r.take();
    assert_eq!(kinds(&got), ["NBIRTH", "DBIRTH"]);
    assert_eq!(
        (got[0].bd_seq(), got[0].seq(), got[1].seq()),
        (Some(BD), Some(0), Some(1))
    );
    assert_eq!(
        got[1].doubles(),
        [(1, 2.0, false)],
        "the birth carries the newest value"
    );

    r.feed(sample("speed", 3.0, 3)).await;
    assert_eq!(
        r.take()[0].seq(),
        Some(2),
        "data continues the new sequence"
    );
    let s = r.status();
    assert_eq!(
        (s.rebirths_accepted, s.births, s.ignored_commands),
        (1, 2, 0)
    );
}

#[tokio::test(start_paused = true)]
async fn rebirth_requests_are_rate_limited() {
    let r = rig_host(None, Duration::from_secs(5));
    r.connect().await;
    r.take();
    for _ in 0..10 {
        r.message(NCMD, rebirth()).await;
    }
    assert_eq!(
        kinds(&r.take()),
        ["NBIRTH", "DBIRTH"],
        "one rebirth, not ten"
    );
    let s = r.status();
    assert_eq!((s.rebirths_accepted, s.rebirths_rate_limited), (1, 9));

    tokio::time::sleep(Duration::from_secs(6)).await;
    r.message(NCMD, rebirth()).await;
    assert_eq!(kinds(&r.take()), ["NBIRTH", "DBIRTH"]);
    assert_eq!(r.status().rebirths_accepted, 2);
}

#[tokio::test(start_paused = true)]
async fn other_commands_are_ignored_and_counted_and_never_answered() {
    let r = rig_host(None, Duration::from_secs(5));
    r.connect().await;
    r.take();
    r.message(NCMD, command("Node Control/Next Server", true))
        .await;
    r.message(NCMD, command("Node Control/Reboot", true)).await;
    r.message(NCMD, command("Node Control/Rebirth", false))
        .await;
    r.message(NCMD, command("line1.press/speed", true)).await;
    r.message(NCMD, vec![0xff, 0xff, 0xff]).await;
    r.message(
        "spBv1.0/acme-duisburg/DCMD/edge-01/line1.press",
        command("speed", true),
    )
    .await;
    assert!(r.take().is_empty(), "no answer, no side effect");
    let s = r.status();
    assert_eq!((s.ignored_commands, s.rebirths_accepted), (6, 0));
}

#[tokio::test(start_paused = true)]
async fn a_rebirth_mixed_with_other_metrics_does_the_rebirth_and_counts_the_rest() {
    let r = rig_host(None, Duration::from_secs(5));
    r.connect().await;
    r.take();
    let both = Payload {
        metrics: vec![
            Metric {
                name: Some("Node Control/Rebirth".into()),
                value: Some(metric::Value::BooleanValue(true)),
                ..Metric::default()
            },
            Metric {
                name: Some("Node Control/Reboot".into()),
                value: Some(metric::Value::BooleanValue(true)),
                ..Metric::default()
            },
        ],
        ..Payload::default()
    };
    r.message(NCMD, both.to_bytes()).await;
    assert_eq!(kinds(&r.take()), ["NBIRTH", "DBIRTH"]);
    let s = r.status();
    assert_eq!((s.rebirths_accepted, s.ignored_commands), (1, 1));
}

#[tokio::test(start_paused = true)]
async fn a_rebirth_before_the_births_is_not_carried_out() {
    let r = rig_host(Some("scada"), Duration::from_secs(5));
    r.connect().await;
    r.message(NCMD, rebirth()).await;
    assert!(r.take().is_empty());
    assert_eq!(r.status().rebirths_not_ready, 1);
}

#[tokio::test(start_paused = true)]
async fn with_a_host_nothing_is_published_until_it_is_online() {
    let r = rig_host(Some("scada"), Duration::from_secs(5));
    r.feed(sample("speed", 1.0, 1)).await;
    r.connect_then_lose().await;
    r.feed(sample("speed", 2.0, 2)).await;
    r.connect().await;
    assert!(r.take().is_empty(), "no births while the host is unknown");
    assert!(r.status().awaiting_host);

    r.state(r#"{"online":false,"timestamp":10}"#).await;
    assert!(r.take().is_empty());
    assert_eq!(
        (r.status().host_online, r.status().awaiting_host),
        (Some(false), true)
    );

    r.state(r#"{"online":true,"timestamp":20}"#).await;
    let got = r.take();
    assert_eq!(kinds(&got), ["NBIRTH", "DBIRTH", "DDATA", "DDATA"]);
    assert!(got[2..].iter().flat_map(Got::doubles).all(|(_, _, h)| h));
    let s = r.status();
    assert_eq!(
        (s.host_online, s.awaiting_host, s.queue.depth),
        (Some(true), false, 0)
    );
}

#[tokio::test(start_paused = true)]
async fn the_older_text_format_and_late_announcements_are_handled() {
    let r = rig_host(Some("scada"), Duration::from_secs(5));
    r.connect().await;
    r.message(STATE, b"ONLINE".to_vec()).await;
    assert_eq!(kinds(&r.take()), ["NBIRTH", "DBIRTH"]);

    // A delayed OFFLINE that is older than the ONLINE already seen must not take the node down.
    r.state(r#"{"online":true,"timestamp":100}"#).await;
    r.state(r#"{"online":false,"timestamp":50}"#).await;
    assert!(r.take().is_empty());
    assert_eq!(r.status().host_online, Some(true));
    assert!(!*r.disconnected.lock().unwrap());
}

#[tokio::test(start_paused = true)]
async fn when_the_host_goes_offline_the_node_says_ndeath_leaves_and_comes_back_with_a_new_bdseq() {
    let r = rig_host(Some("scada"), Duration::from_secs(5));
    r.connect().await;
    r.state(r#"{"online":true,"timestamp":1}"#).await;
    r.take();
    r.feed(sample("speed", 1.0, 1)).await;
    r.take();

    r.state(r#"{"online":false,"timestamp":2}"#).await;
    let got = r.take();
    assert_eq!(kinds(&got), ["NDEATH"]);
    assert_eq!((got[0].bd_seq(), got[0].seq()), (Some(BD), None));
    assert!(*r.disconnected.lock().unwrap());

    // Data produced now stays in the queue: nothing may follow the NDEATH.
    r.feed(sample("speed", 2.0, 2)).await;
    assert!(r.take().is_empty());
    assert_eq!(r.status().queue.depth, 1);

    // The client reconnects; the host is still offline, so no births.
    r.lose().await;
    r.connect().await;
    assert!(r.take().is_empty());
    assert!(r.status().awaiting_host);

    r.state(r#"{"online":true,"timestamp":3}"#).await;
    let got = r.take();
    assert_eq!(kinds(&got), ["NBIRTH", "DBIRTH", "DDATA"]);
    assert_eq!(got[0].bd_seq(), Some(BD + 1));
    assert_eq!(got[2].doubles(), [(1, 2.0, true)]);
}

#[tokio::test(start_paused = true)]
async fn without_a_configured_host_state_messages_change_nothing() {
    let r = rig_host(None, Duration::from_secs(5));
    r.connect().await;
    r.take();
    r.state(r#"{"online":false,"timestamp":2}"#).await;
    assert!(r.take().is_empty());
    assert_eq!(r.status().host_online, None);
    assert!(!*r.disconnected.lock().unwrap());
}

/// An empty metric is two bytes, so a large command would be half a million of them.
#[tokio::test(start_paused = true)]
async fn a_command_that_is_too_large_is_not_read() {
    let r = rig_host(None, Duration::ZERO);
    r.connect().await;
    r.take();
    r.message(NCMD, [0x12, 0x00].repeat(100_000)).await;
    assert_eq!(r.status().ignored_commands, 1);
    r.message(NCMD, rebirth()).await;
    assert_eq!(r.status().rebirths_accepted, 1);
}
