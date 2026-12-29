//! Delivery against a scripted MQTT client: births before data, `bdSeq`, `seq`, historical replay,
//! the acknowledgement rule and shutdown (FR-S02, FR-S03, FR-S05, FR-R01, FR-R02).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use common::*;
use heptgon_buffer::Queue;
use heptgon_core::epoch::{Epoch, Seq};
use heptgon_core::hierarchy::{AssetPath, PointId, PointPath};
use heptgon_core::names::Segment;
use heptgon_core::quality::Quality;
use heptgon_core::sample::{Sample, SampleParts, SourceRef};
use heptgon_core::time::UtcTime;
use heptgon_core::value::{DataType, Value};
use heptgon_sink_sparkplug::mapping::Reading;
use heptgon_sink_sparkplug::record;
use heptgon_sink_sparkplug::session::DeviceDef;
use heptgon_sink_sparkplug::sink::{DeliverySettings, Input};

#[tokio::test(start_paused = true)]
async fn will_for_the_first_connection_carries_the_start_bdseq() {
    let r = rig(1, true);
    drop(r.link.clone());
    let setup_will = setup(1, delivery(), None, Duration::from_secs(5)).will();
    let g = decode(&setup_will);
    assert_eq!(
        (g.kind.as_str(), g.bd_seq(), g.seq()),
        ("NDEATH", Some(BD), None)
    );
    assert_eq!(setup_will.qos, 1);
}

#[tokio::test(start_paused = true)]
async fn births_come_before_data_and_live_data_is_not_historical() {
    let r = rig(1, true);
    r.connect().await;
    let births = r.take();
    assert_eq!(kinds(&births), ["NBIRTH", "DBIRTH"]);
    assert_eq!(births[0].bd_seq(), Some(BD));
    assert_eq!((births[0].seq(), births[1].seq()), (Some(0), Some(1)));
    assert_eq!(births[1].device.as_deref(), Some("line1.press"));
    let names: Vec<_> = births[1]
        .payload
        .metrics
        .iter()
        .map(|m| m.name.clone().unwrap())
        .collect();
    assert_eq!(names, ["speed", "temp"]);

    r.feed(sample("speed", 3.5, 1)).await;
    let data = r.take();
    assert_eq!(kinds(&data), ["DDATA"]);
    assert_eq!(data[0].seq(), Some(2));
    assert_eq!(data[0].doubles(), [(1, 3.5, false)]);
    assert_eq!(
        r.status().queue.depth,
        0,
        "acknowledged records leave the queue"
    );
    assert_eq!(r.status().acked, 1);
}

#[tokio::test(start_paused = true)]
async fn the_backlog_follows_the_births_as_historical_data_in_order() {
    let r = rig(1, true);
    r.connect_then_lose().await;
    for (i, v) in [1.0, 2.0, 3.0].into_iter().enumerate() {
        r.feed(sample("speed", v, i as u64 + 1)).await;
    }
    assert!(
        r.take().is_empty(),
        "nothing is sent while the broker is away"
    );
    assert_eq!(r.status().queue.depth, 3);

    r.connect().await;
    let got = r.take();
    assert_eq!(kinds(&got), ["NBIRTH", "DBIRTH", "DDATA", "DDATA", "DDATA"]);
    // The birth carries the newest value, not a historical one.
    assert_eq!(got[1].doubles(), [(1, 3.0, false)]);
    let hist: Vec<_> = got[2..].iter().flat_map(Got::doubles).collect();
    assert_eq!(hist, [(1, 1.0, true), (1, 2.0, true), (1, 3.0, true)]);
    let seqs: Vec<_> = got.iter().map(|g| g.seq().unwrap()).collect();
    assert_eq!(seqs, [0, 1, 2, 3, 4]);
    assert_eq!(r.status().queue.depth, 0);

    r.feed(sample("speed", 4.0, 4)).await;
    assert_eq!(
        r.take()[0].doubles(),
        [(1, 4.0, false)],
        "a record created while up is live"
    );
}

#[tokio::test(start_paused = true)]
async fn records_of_an_earlier_run_are_historical_even_on_the_first_connect() {
    let mut q = mem();
    let old = Reading {
        value: Some(Value::F64(9.0)),
        quality: Quality::Good,
        ts_ms: 1_600_000_000_000,
    };
    q.append(
        now_ms(),
        &record::encode(0xdead, 1, "line1.press", "speed", &old),
    )
    .unwrap();
    let r = rig_with(q, 1, true, delivery());
    r.connect().await;
    let got = r.take();
    assert_eq!(kinds(&got), ["NBIRTH", "DBIRTH", "DDATA"]);
    let m = &got[2].payload.metrics[0];
    assert_eq!(m.is_historical, Some(true));
    assert_eq!(
        m.timestamp,
        Some(1_600_000_000_000),
        "the original time is kept"
    );
}

#[tokio::test(start_paused = true)]
async fn a_reconnect_takes_a_new_bdseq_and_resends_unacknowledged_records_after_the_births() {
    let r = rig(1, false); // the broker never acknowledges
    r.connect().await;
    r.take();
    r.feed(sample("speed", 1.0, 1)).await;
    r.feed(sample("speed", 2.0, 2)).await;
    assert_eq!(kinds(&r.take()), ["DDATA", "DDATA"]);
    assert_eq!(r.status().queue.depth, 2, "no PUBACK, no removal");

    r.lose().await;
    {
        let wills = r.wills.lock().unwrap();
        assert_eq!(wills.len(), 1);
        let w = decode(&wills[0]);
        assert_eq!((w.kind.as_str(), w.bd_seq()), ("NDEATH", Some(BD + 1)));
        assert_eq!(wills[0].qos, 1);
    }
    r.connect().await;
    let got = r.take();
    assert_eq!(kinds(&got), ["NBIRTH", "DBIRTH", "DDATA", "DDATA"]);
    assert_eq!(got[0].bd_seq(), Some(BD + 1), "the NBIRTH matches the will");
    assert_eq!(got[0].seq(), Some(0));
    let again: Vec<_> = got[2..].iter().flat_map(Got::doubles).collect();
    assert_eq!(
        again,
        [(1, 1.0, true), (1, 2.0, true)],
        "resent inside the new session as history"
    );
    assert_eq!(r.status().bd_seq, BD + 1);
    assert_eq!(r.status().connects, 2);
}

#[tokio::test(start_paused = true)]
async fn qos_setting_applies_to_births_and_data() {
    for qos in [0u8, 1] {
        let r = rig(qos, true);
        r.connect().await;
        r.feed(sample("speed", 1.0, 1)).await;
        assert!(r.raw().iter().all(|m| m.qos == qos), "qos {qos}");
    }
}

#[tokio::test(start_paused = true)]
async fn historical_records_are_rate_limited_and_live_ones_are_not() {
    let r = rig_with(
        mem(),
        1,
        true,
        DeliverySettings {
            replay_max_msgs_per_s: 2,
            ..delivery()
        },
    );
    r.connect_then_lose().await;
    for i in 1..=6 {
        r.feed(sample("speed", f64::from(i as u32), i)).await;
    }
    r.connect().await;
    let first = r.take();
    let historical = first.iter().filter(|g| g.kind == "DDATA").count();
    assert_eq!(historical, 2, "the burst is the rate");
    tokio::time::sleep(Duration::from_secs(3)).await;
    r.settle().await;
    let rest = r.take();
    assert_eq!(rest.iter().filter(|g| g.kind == "DDATA").count(), 4);
    r.feed(sample("speed", 7.0, 7)).await;
    assert_eq!(r.take().len(), 1, "live data goes at once");
}

#[tokio::test(start_paused = true)]
async fn unknown_devices_metrics_and_types_are_counted_not_queued() {
    let r = rig(1, true);
    r.feed(sample("ghost", 1.0, 1)).await;
    r.feed(sample_at("line1/other", "speed", 1.0, 2, EP)).await;
    let s = Sample::new(SampleParts {
        point: PointId::new(
            AssetPath::parse(&hierarchy(), "line1/press").unwrap(),
            PointPath::parse("speed").unwrap(),
        ),
        value: Some(Value::I32(1)),
        quality: Quality::Good,
        quality_reason: None,
        source_ts: None,
        edge_ts: UtcTime::now(),
        seq: Seq::new(3).unwrap(),
        epoch: Epoch::from_u64(EP),
        source: SourceRef {
            connection: Segment::new("c").unwrap(),
            address: "a".into(),
        },
    })
    .unwrap();
    r.feed(s).await;
    assert_eq!(r.status().unmapped, 3);
    assert_eq!(r.status().queue.depth, 0);
}

#[tokio::test(start_paused = true)]
async fn a_bad_sample_is_sent_as_a_null_metric_with_quality_bad() {
    let r = rig(1, true);
    r.connect().await;
    r.take();
    let s = Sample::new(SampleParts {
        point: PointId::new(
            AssetPath::parse(&hierarchy(), "line1/press").unwrap(),
            PointPath::parse("speed").unwrap(),
        ),
        value: None,
        quality: Quality::Bad,
        quality_reason: Some(heptgon_core::quality::QualityReason::CommFailure),
        source_ts: None,
        edge_ts: UtcTime::now(),
        seq: Seq::new(1).unwrap(),
        epoch: Epoch::from_u64(EP),
        source: SourceRef {
            connection: Segment::new("c").unwrap(),
            address: "a".into(),
        },
    })
    .unwrap();
    r.feed(s).await;
    let got = r.take();
    let m = &got[0].payload.metrics[0];
    assert_eq!((m.is_null, m.value.is_none()), (Some(true), true));
    assert_eq!(m.datatype, Some(10));
}

#[tokio::test(start_paused = true)]
async fn clean_shutdown_sends_ndeath_with_the_same_bdseq_then_disconnects() {
    let r = rig(1, true);
    r.connect().await;
    r.take();
    r.feed(sample("speed", 1.0, 1)).await;
    r.take();
    let (got, disconnected) = r.shutdown().await;
    assert_eq!(kinds(&got), ["NDEATH"]);
    assert_eq!((got[0].bd_seq(), got[0].seq()), (Some(BD), None));
    assert!(disconnected);
}

#[tokio::test(start_paused = true)]
async fn shutdown_while_offline_keeps_the_queue_and_sends_nothing() {
    let r = rig(1, true);
    r.feed(sample("speed", 1.0, 1)).await;
    let (got, disconnected) = r.shutdown().await;
    assert!(got.is_empty());
    assert!(!disconnected);
}

/// Another output, and the watchdog, wait for a sink that takes no input.
#[tokio::test(start_paused = true)]
async fn a_client_that_takes_nothing_does_not_hold_up_the_input_or_the_stop() {
    let r = rig(1, true);
    *r.stuck.lock().unwrap() = true;
    r.connect().await;
    for i in 1..=600_u32 {
        let next = r
            .input
            .send(Input::Sample(sample("speed", f64::from(i), u64::from(i))));
        tokio::time::timeout(Duration::from_secs(1), next)
            .await
            .expect("the sink does not read its input")
            .unwrap();
    }
    r.settle().await;
    assert_eq!(r.status().queue.depth, 600);
    r.stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), r.task)
        .await
        .expect("the sink does not stop")
        .unwrap();
}

/// A device can send a value that no broker takes. It is left out of the data and of the birth,
/// and leaves no gap in `seq`.
#[tokio::test(start_paused = true)]
async fn a_value_that_is_too_large_is_dropped_and_the_next_one_goes_out() {
    let r = rig(1, true);
    *r.limit.lock().unwrap() = Some(2_000);
    let mut text = def("text");
    text.data_type = DataType::String;
    r.input
        .send(Input::Devices(vec![DeviceDef {
            id: "line1.press".into(),
            metrics: vec![def("speed"), text],
        }]))
        .await
        .unwrap();
    r.connect().await;
    let born = r.take();
    let good = sample("speed", 1.0, 1);
    let large = Sample::new(SampleParts {
        point: PointId::new(
            good.point().asset().clone(),
            PointPath::parse("text").unwrap(),
        ),
        value: Some(Value::String("x".repeat(3_000))),
        quality: Quality::Good,
        quality_reason: None,
        source_ts: None,
        edge_ts: UtcTime::now(),
        seq: Seq::new(1).unwrap(),
        epoch: Epoch::from_u64(EP),
        source: good.source().clone(),
    })
    .unwrap();
    r.feed(large).await;
    r.feed(good).await;
    let got = r.take();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].doubles().len(), 1);
    assert_eq!(got[0].seq(), Some(born.last().unwrap().seq().unwrap() + 1));
    let status = r.status();
    assert_eq!((status.rejected, status.queue.depth), (1, 0));
    r.lose().await;
    r.connect().await;
    let kinds: Vec<String> = r.take().into_iter().map(|g| g.kind).collect();
    assert_eq!(kinds, ["NBIRTH", "DBIRTH"]);
}
