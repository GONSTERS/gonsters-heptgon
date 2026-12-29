//! What a client of the broker must not be able to do to the sink: fill its queues with births,
//! push the host state out with commands, or block the state with a time far ahead.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use common::*;
use heptgon_mqtt::client::LinkEvent;
use heptgon_sink_sparkplug::proto::Payload;

const NCMD: &str = "spBv1.0/acme-duisburg/NCMD/edge-01";
const STATE: &str = "spBv1.0/STATE/scada";

fn message(r: &Rig, topic: &str, payload: Vec<u8>) {
    r.link
        .send(LinkEvent::Message {
            topic: topic.into(),
            payload,
        })
        .unwrap();
}

async fn state(r: &Rig, online: bool, timestamp: u64) {
    let json = format!(r#"{{"online":{online},"timestamp":{timestamp}}}"#);
    message(r, STATE, json.into_bytes());
    r.settle().await;
}

fn rebirth() -> Vec<u8> {
    use heptgon_sink_sparkplug::proto::{Metric, metric};
    Payload {
        metrics: vec![Metric {
            name: Some("Node Control/Rebirth".into()),
            value: Some(metric::Value::BooleanValue(true)),
            ..Metric::default()
        }],
        ..Payload::default()
    }
    .to_bytes()
}

#[tokio::test(start_paused = true)]
async fn after_the_ndeath_no_birth_is_queued_until_the_next_connection() {
    let r = rig_host(Some("scada"), Duration::from_secs(5));
    r.connect().await;
    state(&r, true, 10).await;
    r.take();
    for n in 0..5 {
        state(&r, false, 11 + 2 * n).await;
        state(&r, true, 12 + 2 * n).await;
    }
    assert_eq!(kinds(&r.take()), ["NDEATH"]);
}

#[tokio::test(start_paused = true)]
async fn a_state_far_ahead_of_the_clock_does_not_block_later_states() {
    let r = rig_host(Some("scada"), Duration::from_secs(5));
    r.connect().await;
    state(&r, true, u64::MAX).await;
    r.take();
    state(&r, false, 1_000).await;
    assert_eq!(kinds(&r.take()), ["NDEATH"]);
}

#[tokio::test(start_paused = true)]
async fn a_flood_of_commands_does_not_push_out_the_host_state() {
    let r = rig_host(Some("scada"), Duration::from_secs(5));
    r.connect().await;
    state(&r, true, 10).await;
    r.take();
    for _ in 0..1_000 {
        message(&r, NCMD, vec![0xff]);
    }
    state(&r, false, 11).await;
    assert_eq!(kinds(&r.take()), ["NDEATH"]);
}

#[tokio::test(start_paused = true)]
async fn commands_are_handled_at_a_limited_rate() {
    let r = rig_host(None, Duration::from_secs(5));
    r.connect().await;
    for _ in 0..50 {
        message(&r, NCMD, vec![0xff]);
    }
    r.settle().await;
    let soon = r.status().ignored_commands;
    assert!(soon < 50, "{soon} handled at once");
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(r.status().ignored_commands, 50, "none is lost");
}

#[tokio::test(start_paused = true)]
async fn a_rebirth_is_not_repeated_while_its_births_still_wait() {
    let r = rig_host(None, Duration::ZERO);
    r.connect().await;
    r.take();
    *r.stuck.lock().unwrap() = true;
    for _ in 0..5 {
        message(&r, NCMD, rebirth());
    }
    r.settle().await;
    assert_eq!(r.status().rebirths_accepted, 1);
}
