//! Lifecycle against a scripted MQTT client: `bdSeq` wrap, refused records, queue overflow and
//! the end of the input (FR-S02, FR-R01, FR-R02).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use common::*;
use heptgon_buffer::{MemQueue, Overflow, QueueConfig};
use heptgon_mqtt::client::LinkEvent;
use heptgon_sink_sparkplug::sink::Input;

fn kinds(got: &[Got]) -> Vec<&str> {
    got.iter().map(|g| g.kind.as_str()).collect()
}

#[tokio::test(start_paused = true)]
async fn bdseq_wraps_from_255_to_0_and_the_will_follows() {
    let r = rig(1, true);
    r.connect().await;
    // BD is 40, so 216 more connections end at 256, which is 0 again.
    for _ in 0..216 {
        r.lose().await;
        r.connect().await;
    }
    assert_eq!(r.status().bd_seq, 0);
    let wills = r.wills.lock().unwrap();
    let last = decode(wills.last().unwrap());
    assert_eq!(
        last.bd_seq(),
        Some(0),
        "the will holds the number of the connection it belongs to"
    );
    let max = wills.iter().filter_map(|w| decode(w).bd_seq()).max();
    assert_eq!(max, Some(255), "never above 255");
}

#[tokio::test(start_paused = true)]
async fn a_refused_record_is_counted_and_removed() {
    let r = rig(1, false);
    r.connect().await;
    r.take();
    r.feed(sample("speed", 1.0, 1)).await;
    assert_eq!(r.status().queue.depth, 1);
    // The record id is the token. Tokens of records that are not in flight change nothing.
    for token in 0..8 {
        r.link.send(LinkEvent::Rejected { token }).unwrap();
    }
    r.settle().await;
    assert_eq!(r.status().rejected, 1);
    assert_eq!(r.status().queue.depth, 0);
}

#[tokio::test(start_paused = true)]
async fn a_full_queue_drops_the_oldest_and_never_blocks_the_input() {
    let tiny = MemQueue::new(QueueConfig {
        max_bytes: 64 * 1024,
        max_age: Duration::from_secs(3600),
        overflow: Overflow::DropOldest,
    });
    let r = rig_with(tiny, 1, true, delivery());
    // 256 is the input channel size: a sink that stops reading would block here.
    for i in 0..2000_u64 {
        r.input
            .send(Input::Sample(sample("speed", i as f64, i + 1)))
            .await
            .unwrap();
    }
    r.settle().await;
    let st = r.status();
    assert!(
        st.queue.dropped.iter().sum::<u64>() > 0,
        "the queue was too small for 2000 records"
    );
    let depth = st.queue.depth;
    r.connect().await;
    let got = r.take();
    assert_eq!(kinds(&got)[..2], ["NBIRTH", "DBIRTH"]);
    let sent: usize = got
        .iter()
        .filter(|g| g.kind == "DDATA")
        .map(|g| g.doubles().len())
        .sum();
    assert_eq!(sent as u64, depth, "what is left goes out, nothing else");
    let last = got
        .iter()
        .filter(|g| g.kind == "DDATA")
        .flat_map(Got::doubles)
        .last()
        .unwrap();
    assert_eq!(last.1, 1999.0, "the newest value survived");
}

#[tokio::test(start_paused = true)]
async fn closing_the_input_ends_the_sink_cleanly() {
    let r = rig(1, true);
    r.connect().await;
    r.take();
    let (sent, disconnected) = (r.sent.clone(), r.disconnected.clone());
    drop(r.input);
    r.task.await.unwrap();
    assert!(*disconnected.lock().unwrap());
    let got: Vec<Got> = sent.lock().unwrap().iter().map(decode).collect();
    assert_eq!(kinds(&got), ["NDEATH"]);
}
