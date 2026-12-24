//! Answers of the daemon for the tests of the web pages, written from the real types so that
//! a renamed field fails there too.

#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use heptgon_api::{
    ConnectionReport, ConnectionValues, EventPage, EventRecord, PointValue, PointsNow, QueueReport,
    Report, SampleCounts, SinkReport, SparkplugReport,
};
use serde_json::Value;

const EPOCH: &str = "01942f0c5a7e";
const STARTED: &str = "2026-12-24T01:00:00.000Z";
const NOW: &str = "2026-12-24T07:30:00.000Z";
const MIB: u64 = 1 << 20;

fn connection(id: &str, points: usize, good: u64) -> ConnectionReport {
    ConnectionReport {
        id: id.into(),
        state: "online".into(),
        since: "2026-12-24T01:00:02.114Z".into(),
        error_code: None,
        points,
        down_since: None,
        reads: good / points as u64,
        read_errors: BTreeMap::new(),
        samples: SampleCounts {
            good,
            uncertain: 0,
            bad: 0,
        },
        points_now: Some(PointsNow {
            good: points,
            ..PointsNow::default()
        }),
    }
}

/// The last reading of every point failed.
fn all_bad(connection: &mut ConnectionReport) {
    connection.points_now = Some(PointsNow {
        bad: connection.points,
        ..PointsNow::default()
    });
}

fn sink(id: &str, kind: &str) -> SinkReport {
    let reasons = ["size", "age", "full", "io_error", "memory_full"];
    SinkReport {
        id: id.into(),
        kind: kind.into(),
        connected: true,
        connects: 1,
        published: 1_170_012,
        acked: 1_170_000,
        rejected: 0,
        last_error: None,
        down_since: None,
        queue: QueueReport {
            depth: 3,
            bytes: 690,
            oldest_age_ms: Some(12),
            dropped: reasons.map(|reason| (reason.to_owned(), 0)).into(),
            corrupt_records: 0,
            replaying: false,
            max_bytes: 256 * MIB,
            max_age_s: 86_400,
        },
        sparkplug: (kind == "mqtt-sparkplug").then_some(SparkplugReport {
            bd_seq: 0,
            births: 1,
            rebirths_accepted: 0,
            rebirths_rate_limited: 0,
            rebirths_not_ready: 0,
            ignored_commands: 0,
            unmapped: 0,
            host_online: Some(true),
            awaiting_host: false,
        }),
    }
}

/// Everything works, then `change` breaks something.
fn status(change: impl FnOnce(&mut Report)) -> Value {
    let mut report = Report {
        status: String::new(),
        node: "edge-01".into(),
        version: "1.0.0".into(),
        epoch: EPOCH.into(),
        started: STARTED.into(),
        now: NOW.into(),
        connections: vec![
            connection("filler-01", 15, 351_000),
            connection("oven-02", 12, 280_800),
            connection("press-01", 20, 468_000),
        ],
        sinks: vec![
            sink("json-uns", "mqtt-json"),
            sink("scada-spb", "mqtt-sparkplug"),
        ],
    };
    change(&mut report);
    report.status = Report::verdict(&report.connections, &report.sinks);
    serde_json::to_value(report).unwrap()
}

/// The broker of `json-uns` is away for 3 hours and 10 minutes.
fn broker_down(report: &mut Report) {
    let sink = &mut report.sinks[0];
    sink.connected = false;
    sink.last_error = Some("I/O: Connection refused (os error 111)".into());
    sink.down_since = Some("2026-12-24T04:20:00.000Z".into());
    sink.queue.depth = 570_000;
    sink.queue.bytes = 98 * MIB;
    sink.queue.oldest_age_ms = Some(11_400_000);
}

/// `press-01` does not answer for 6 minutes.
fn device_down(report: &mut Report) {
    let connection = &mut report.connections[2];
    connection.state = "retrying".into();
    connection.since = "2026-12-24T07:29:41.500Z".into();
    connection.error_code = Some("connect_failed".into());
    connection.down_since = Some("2026-12-24T07:24:00.000Z".into());
    connection.read_errors = [("connect_failed".into(), 1), ("timeout".into(), 2)].into();
    connection.samples.bad = 60;
    all_bad(connection);
}

fn dropping(report: &mut Report) {
    broker_down(report);
    let queue = &mut report.sinks[0].queue;
    queue.depth = 1_490_000;
    queue.bytes = 256 * MIB - 100;
    queue.dropped.insert("size".into(), 4_200);
}

fn awaiting_host(report: &mut Report) {
    let sink = &mut report.sinks[1];
    sink.queue.depth = 14_100;
    sink.queue.bytes = 3_200_000;
    sink.queue.oldest_age_ms = Some(282_000);
    let sparkplug = sink.sparkplug.as_mut().unwrap();
    sparkplug.births = 0;
    sparkplug.host_online = Some(false);
    sparkplug.awaiting_host = true;
}

fn degraded(report: &mut Report) {
    let connection = &mut report.connections[1];
    connection.state = "degraded".into();
    connection.since = "2026-12-24T07:29:48.000Z".into();
    connection.error_code = Some("timeout".into());
    connection.read_errors = [("timeout".into(), 37)].into();
    connection.samples.bad = 444;
    all_bad(connection);
}

fn point(name: &str, data_type: &str, value: Option<&str>) -> PointValue {
    let time = |text: &str| value.map(|_| text.to_owned());
    PointValue {
        point: name.into(),
        topic: format!("example/demo/line1/press01/data/{name}"),
        address: "hr:100".into(),
        data_type: data_type.into(),
        unit: None,
        value: value.map(Into::into),
        truncated: false,
        value_ts: time("2026-12-24T07:29:59.600Z"),
        source_ts: None,
        quality: time("good"),
        reason: None,
        read_ts: time("2026-12-24T07:29:59.600Z"),
    }
}

fn values() -> Value {
    let values = vec![
        PointValue {
            unit: Some("rpm".into()),
            source_ts: Some("2026-12-24T07:29:59.587Z".into()),
            ..point("spindle/speed", "float32", Some("1482.5"))
        },
        point("counter/total", "uint64", Some("18446744073709551615")),
        point("leak/rate", "float64", Some("-0.000012")),
        point("test/huge", "float64", Some("1e300")),
        point("test/not-a-number", "float64", Some("NaN")),
        point("guard/door", "bool", Some("true")),
        point(
            "recipe/name",
            "string",
            Some("<img src=x onerror=alert(1)>"),
        ),
        point(
            "recipe/note",
            "string",
            Some("lot \u{202e}4321\u{202c}\nשלום\tend"),
        ),
        PointValue {
            truncated: true,
            ..point("recipe/text", "string", Some(&"é".repeat(256)))
        },
        point("recipe/raw", "bytes", Some("SGVwdGdvbg==")),
        point("recipe/start", "datetime", Some("2026-12-24T05:00:00.000Z")),
        point("axis/positions", "array<int32>", Some("[1,-2,3]")),
        point("recipe/data", "json", Some(r#"{"a":[1,"é"]}"#)),
        // The last value is kept when the point turns bad.
        PointValue {
            quality: Some("bad".into()),
            reason: Some("timeout".into()),
            value_ts: Some("2026-12-24T07:24:00.000Z".into()),
            ..point("oil/temperature", "float32", Some("54.2"))
        },
        point("never/read", "int16", None),
    ];
    let page = ConnectionValues {
        connection: "press-01".into(),
        now: NOW.into(),
        total: values.len(),
        values,
    };
    serde_json::to_value(page).unwrap()
}

fn events() -> Value {
    let event =
        |id, ts: &str, kind: &str, target: &str, state: Option<&str>, code: Option<&str>| {
            EventRecord {
                id,
                ts: ts.into(),
                kind: kind.into(),
                target: target.into(),
                state: state.map(Into::into),
                code: code.map(Into::into),
            }
        };
    let events = vec![
        event(1, STARTED, "started", "edge-01", None, None),
        event(
            2,
            "2026-12-24T03:12:08.250Z",
            "reload",
            "edge-01",
            Some("failed"),
            Some("reload_invalid"),
        ),
        event(
            3,
            "2026-12-24T04:20:00.000Z",
            "sink",
            "json-uns",
            Some("disconnected"),
            None,
        ),
        event(
            4,
            "2026-12-24T07:24:00.000Z",
            "connection",
            "press-01",
            Some("down"),
            Some("connect_failed"),
        ),
    ];
    let page = EventPage {
        epoch: EPOCH.into(),
        now: NOW.into(),
        oldest: 1,
        events,
    };
    serde_json::to_value(page).unwrap()
}

#[test]
fn the_fixtures_of_the_web_pages_are_up_to_date() {
    let fixtures = [
        ("all_fine.json", status(|_| {})),
        ("awaiting_host.json", status(awaiting_host)),
        (
            "both_down.json",
            status(|report| {
                broker_down(report);
                device_down(report);
            }),
        ),
        ("broker_down.json", status(broker_down)),
        ("degraded.json", status(degraded)),
        ("device_down.json", status(device_down)),
        ("dropping.json", status(dropping)),
        ("events.json", events()),
        ("values.json", values()),
    ];
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("web/src/fixtures");
    let update = std::env::var_os("UPDATE_FIXTURES").is_some();
    if update {
        std::fs::create_dir_all(&dir).unwrap();
    }
    for (name, content) in &fixtures {
        let text = format!("{}\n", serde_json::to_string_pretty(content).unwrap());
        let file = dir.join(name);
        if update {
            std::fs::write(&file, &text).unwrap();
        }
        assert!(
            std::fs::read_to_string(&file).unwrap_or_default() == text,
            "{name} is stale; run: UPDATE_FIXTURES=1 cargo test -p heptgon-ui --test fixtures"
        );
    }
    let kept: BTreeSet<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".json"))
        .collect();
    let known: BTreeSet<String> = fixtures
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();
    assert_eq!(kept, known, "a fixture that no test writes");
}
