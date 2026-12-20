//! Device lifecycle after a hot reload or a stopped connection (ADR-0011, ADR-0014): DDEATH and
//! DBIRTH for the affected device only, never a node rebirth, never data behind a DDEATH.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use heptgon_sink_sparkplug::session::DeviceDef;
use heptgon_sink_sparkplug::sink::Input;

fn press(metrics: &[&str]) -> DeviceDef {
    DeviceDef {
        id: "line1.press".into(),
        metrics: metrics.iter().map(|m| def(m)).collect(),
    }
}

fn cnc(metrics: &[&str]) -> DeviceDef {
    DeviceDef {
        id: "line1.cnc".into(),
        metrics: metrics.iter().map(|m| def(m)).collect(),
    }
}

impl Rig {
    async fn input_of(&self, i: Input) {
        self.input.send(i).await.unwrap();
        self.settle().await;
    }
    async fn devices(&self, list: Vec<DeviceDef>) {
        self.input_of(Input::Devices(list)).await;
    }
}

fn topics(got: &[Got]) -> Vec<String> {
    got.iter()
        .map(|g| format!("{} {}", g.kind, g.device.as_deref().unwrap_or("-")))
        .collect()
}

/// A rig that is connected and has both devices born.
async fn two_devices() -> Rig {
    let r = rig(1, true);
    r.connect().await;
    r.devices(vec![press(&["speed", "temp"]), cnc(&["rpm"])])
        .await;
    let got = r.take();
    assert_eq!(
        topics(&got),
        ["NBIRTH -", "DBIRTH line1.press", "DBIRTH line1.cnc"]
    );
    r
}

#[tokio::test(start_paused = true)]
async fn a_new_device_is_born_without_a_node_rebirth() {
    let r = rig(1, true);
    r.connect().await;
    r.take();
    r.devices(vec![press(&["speed", "temp"]), cnc(&["rpm"])])
        .await;
    let got = r.take();
    assert_eq!(topics(&got), ["DBIRTH line1.cnc"]);
    assert_eq!(got[0].seq(), Some(2), "the sequence goes on");
    assert_eq!(r.status().births, 1);
    r.feed(sample_at("line1/cnc", "rpm", 5.0, 1, EP)).await;
    let data = r.take();
    assert_eq!(topics(&data), ["DDATA line1.cnc"]);
    assert_eq!(data[0].doubles(), [(1, 5.0, false)]);
}

#[tokio::test(start_paused = true)]
async fn an_unchanged_list_sends_nothing() {
    let r = rig(1, true);
    r.connect().await;
    r.take();
    r.devices(vec![press(&["speed", "temp"])]).await;
    assert!(r.take().is_empty());
}

#[tokio::test(start_paused = true)]
async fn changed_metrics_kill_and_birth_that_device_only() {
    let r = two_devices().await;
    r.devices(vec![press(&["torque", "speed"]), cnc(&["rpm"])])
        .await;
    let got = r.take();
    assert_eq!(topics(&got), ["DDEATH line1.press", "DBIRTH line1.press"]);
    let names: Vec<_> = got[1]
        .payload
        .metrics
        .iter()
        .map(|m| (m.name.clone().unwrap(), m.alias.unwrap()))
        .collect();
    assert_eq!(names, [("torque".to_owned(), 1), ("speed".to_owned(), 2)]);
    // The other device keeps its aliases.
    r.feed(sample_at("line1/cnc", "rpm", 5.0, 1, EP)).await;
    assert_eq!(r.take()[0].doubles(), [(1, 5.0, false)]);
    // And the metric that is gone is dropped and counted.
    r.feed(sample("temp", 1.0, 2)).await;
    assert_eq!(r.status().unmapped, 1);
}

#[tokio::test(start_paused = true)]
async fn a_removed_device_dies_after_its_queued_data() {
    let r = rig(1, true);
    r.connect_then_lose().await;
    r.feed(sample("speed", 1.0, 1)).await;
    r.feed(sample("speed", 2.0, 2)).await;
    r.devices(vec![]).await;
    assert!(r.take().is_empty(), "offline: nothing yet");
    r.connect().await;
    let got = r.take();
    assert_eq!(
        topics(&got),
        [
            "NBIRTH -",
            "DBIRTH line1.press",
            "DDATA line1.press",
            "DDATA line1.press",
            "DDEATH line1.press"
        ],
        "the DDEATH never overtakes the data queued before it"
    );
    // The device is gone: new samples for it are not queued.
    r.feed(sample("speed", 3.0, 3)).await;
    assert_eq!(r.status().unmapped, 1);
}

#[tokio::test(start_paused = true)]
async fn a_retirement_is_cancelled_if_the_device_comes_back() {
    let r = rig(1, false); // no acks: the queue keeps the data
    r.connect().await;
    r.take();
    r.feed(sample("speed", 1.0, 1)).await;
    r.take();
    // Offline, so the death cannot run before the device is back.
    r.lose().await;
    r.devices(vec![]).await;
    r.devices(vec![press(&["speed", "temp"])]).await;
    r.connect().await;
    let got = r.take();
    assert!(got.iter().all(|g| g.kind != "DDEATH"), "{:?}", topics(&got));
}

#[tokio::test(start_paused = true)]
async fn a_stopped_connection_kills_its_device_and_a_running_one_births_it_again() {
    let r = two_devices().await;
    r.input_of(Input::DeviceStopped("line1.press".into())).await;
    let got = r.take();
    assert_eq!(topics(&got), ["DDEATH line1.press"]);

    // The other device is not affected, and a rebirth leaves the dead one out.
    r.feed(sample_at("line1/cnc", "rpm", 1.0, 1, EP)).await;
    assert_eq!(topics(&r.take()), ["DDATA line1.cnc"]);

    r.input_of(Input::DeviceRunning("line1.press".into())).await;
    let got = r.take();
    assert_eq!(topics(&got), ["DBIRTH line1.press"]);
    r.feed(sample("speed", 2.0, 1)).await;
    assert_eq!(topics(&r.take()), ["DDATA line1.press"]);
}

#[tokio::test(start_paused = true)]
async fn a_dead_device_stays_out_of_later_births() {
    let r = two_devices().await;
    r.input_of(Input::DeviceStopped("line1.press".into())).await;
    r.take();
    r.lose().await;
    r.connect().await;
    assert_eq!(topics(&r.take()), ["NBIRTH -", "DBIRTH line1.cnc"]);
}

#[tokio::test(start_paused = true)]
async fn data_queued_before_a_stop_is_sent_before_the_ddeath() {
    let r = rig(1, true);
    r.connect_then_lose().await;
    r.feed(sample("speed", 1.0, 1)).await;
    r.input_of(Input::DeviceStopped("line1.press".into())).await;
    r.connect().await;
    assert_eq!(
        topics(&r.take()),
        [
            "NBIRTH -",
            "DBIRTH line1.press",
            "DDATA line1.press",
            "DDEATH line1.press"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn running_again_before_the_death_ran_cancels_it() {
    let r = rig(1, true);
    r.connect_then_lose().await;
    r.feed(sample("speed", 1.0, 1)).await;
    r.input_of(Input::DeviceStopped("line1.press".into())).await;
    r.input_of(Input::DeviceRunning("line1.press".into())).await;
    r.connect().await;
    let got = topics(&r.take());
    assert_eq!(got, ["NBIRTH -", "DBIRTH line1.press", "DDATA line1.press"]);
}

#[tokio::test(start_paused = true)]
async fn offline_changes_are_applied_by_the_next_births() {
    let r = rig(1, true);
    r.devices(vec![press(&["torque"]), cnc(&["rpm"])]).await;
    r.connect().await;
    let got = r.take();
    // Devices are born in device id order.
    assert_eq!(
        topics(&got),
        ["NBIRTH -", "DBIRTH line1.cnc", "DBIRTH line1.press"]
    );
    assert_eq!(got[2].payload.metrics[0].name.as_deref(), Some("torque"));
}
