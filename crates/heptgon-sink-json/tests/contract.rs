//! Contract tests: every payload the encoder can produce validates against
//! `schemas/json-uns/v1`, and golden examples pin the exact bytes (ADR-0005, FR-J01..J06).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use heptgon_connector_sdk::{AlarmReport, ConnectionState};
use heptgon_core::alarm::Alarm;
use heptgon_core::epoch::{Epoch, Seq};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::names::Segment;
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::sample::{Sample, SampleParts, SourceRef};
use heptgon_core::time::UtcTime;
use heptgon_core::topic::Namespace;
use heptgon_core::value::{ArrayValue, DataType, Value};
use heptgon_sink_json::encode::*;
use serde_json::Value as Json;

fn schema(name: &str) -> jsonschema::Validator {
    let path = format!(
        "{}/../../schemas/json-uns/v1/{name}.schema.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let doc: Json = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    jsonschema::validator_for(&doc).unwrap()
}

fn assert_valid(schema_name: &str, payload: &str) {
    let doc: Json = serde_json::from_str(payload).expect("payload must be JSON");
    let validator = schema(schema_name);
    let errors: Vec<String> = validator.iter_errors(&doc).map(|e| e.to_string()).collect();
    assert!(errors.is_empty(), "{schema_name}: {errors:?}\n{payload}");
}

fn assert_invalid(schema_name: &str, payload: &str) {
    let doc: Json = serde_json::from_str(payload).unwrap();
    assert!(
        !schema(schema_name).is_valid(&doc),
        "{schema_name} should reject {payload}"
    );
}

fn ns() -> Namespace {
    Namespace::new(
        Segment::new("example").unwrap(),
        Segment::new("duisburg").unwrap(),
        Hierarchy::new(&[Level::Line, Level::Asset]).unwrap(),
    )
}

fn point(path: &str) -> PointId {
    let h = Hierarchy::new(&[Level::Line, Level::Asset]).unwrap();
    PointId::new(
        AssetPath::parse(&h, "line1/cnc01").unwrap(),
        PointPath::parse(path).unwrap(),
    )
}

fn t(ms: i128) -> UtcTime {
    UtcTime::from_unix_nanos(1_765_526_401_123_000_000 + ms * 1_000_000).unwrap()
}

const EP: u64 = 0x9f3c_2a1b_4d5e_6f70;

fn sample(
    value: Option<Value>,
    quality: Quality,
    reason: Option<QualityReason>,
    source_ts: Option<UtcTime>,
) -> Sample {
    Sample::new(SampleParts {
        point: point("spindle/speed"),
        value,
        quality,
        quality_reason: reason,
        source_ts,
        edge_ts: t(17),
        seq: Seq::new(48213).unwrap(),
        epoch: Epoch::from_u64(EP),
        source: SourceRef {
            connection: Segment::new("cnc01").unwrap(),
            address: "ns=2;s=Speed".into(),
        },
    })
    .unwrap()
}

fn good(v: Value) -> Sample {
    sample(Some(v), Quality::Good, None, Some(t(0)))
}

fn v_of(s: &Sample) -> String {
    let payload = data_payload(s, false);
    assert_valid("data", &payload);
    let doc: Json = serde_json::from_str(&payload).unwrap();
    doc["v"].to_string()
}

#[test]
fn golden_data_payload() {
    assert_eq!(
        data_payload(&good(Value::F64(12000.0)), false),
        r#"{"v":12000.0,"q":"good","ts":"2025-12-12T08:00:01.123Z","tsrc":"source","ets":"2025-12-12T08:00:01.140Z","seq":48213,"ep":"9f3c2a1b4d5e6f70","replay":false}"#
    );
    assert_eq!(
        data_payload(
            &sample(Some(Value::I32(5)), Quality::Good, None, None),
            true
        ),
        r#"{"v":5,"q":"good","ts":"2025-12-12T08:00:01.140Z","tsrc":"edge","ets":"2025-12-12T08:00:01.140Z","seq":48213,"ep":"9f3c2a1b4d5e6f70","replay":true}"#
    );
}

#[test]
fn every_value_type_encodes_as_specified_and_validates() {
    let cases: Vec<(Value, &str)> = vec![
        (Value::Bool(true), "true"),
        (Value::I8(-8), "-8"),
        (Value::I16(-16), "-16"),
        (Value::I32(-32), "-32"),
        (Value::I64(i64::MIN), "-9223372036854775808"),
        (Value::U8(8), "8"),
        (Value::U16(16), "16"),
        (Value::U32(32), "32"),
        (Value::U64(u64::MAX), "18446744073709551615"),
        (Value::F32(0.1), "0.1"),
        (Value::F64(0.1), "0.1"),
        (Value::F64(12000.0), "12000.0"),
        (Value::F64(-0.0), "-0.0"),
        (Value::F64(1e21), "1e+21"),
        (Value::String("a\"b\n\u{e9}".into()), r#""a\"b\né""#),
        (Value::Bytes(vec![0, 1, 2, 255]), r#""AAEC/w==""#),
        (Value::DateTime(t(0)), r#""2025-12-12T08:00:01.123Z""#),
        (
            Value::Json(serde_json::json!({"a":[1,2]})),
            r#"{"a":[1,2]}"#,
        ),
        (
            Value::Array(
                ArrayValue::new(DataType::Float64, vec![Value::F64(1.0), Value::F64(2.5)]).unwrap(),
            ),
            "[1.0,2.5]",
        ),
    ];
    for (value, expected) in cases {
        assert_eq!(encode_value(&value), expected, "{value:?}");
        let s = good(value.clone());
        v_of(&s);
    }
    // f32 keeps its own width: 0.1_f32 is 0.1, not 0.10000000149011612.
    assert_eq!(encode_value(&Value::F32(0.1)), "0.1");
}

#[test]
fn non_finite_floats_are_strings_with_uncertain_quality() {
    for (x, text) in [
        (f64::NAN, "NaN"),
        (f64::INFINITY, "Infinity"),
        (f64::NEG_INFINITY, "-Infinity"),
    ] {
        let s = sample(
            Some(Value::F64(x)),
            Quality::Uncertain,
            Some(QualityReason::NonFinite),
            Some(t(0)),
        );
        assert_eq!(v_of(&s), format!("\"{text}\""));
        assert!(data_payload(&s, false).contains(r#""q":"uncertain","qr":"non_finite""#));
    }
    assert_eq!(encode_value(&Value::F32(f32::NAN)), "\"NaN\"");
}

#[test]
fn bad_quality_has_null_value_and_a_reason() {
    let s = sample(None, Quality::Bad, Some(QualityReason::CommFailure), None);
    let payload = data_payload(&s, false);
    assert_valid("data", &payload);
    assert_eq!(
        payload,
        r#"{"v":null,"q":"bad","qr":"comm_failure","ts":"2025-12-12T08:00:01.140Z","tsrc":"edge","ets":"2025-12-12T08:00:01.140Z","seq":48213,"ep":"9f3c2a1b4d5e6f70","replay":false}"#
    );
    // Schema rules that guard consumers.
    assert_invalid("data", &payload.replace("\"v\":null", "\"v\":1"));
    assert_invalid("data", &payload.replace(r#""qr":"comm_failure","#, ""));
    let good = data_payload(&good(Value::I32(1)), false);
    assert_invalid(
        "data",
        &good.replace(r#""q":"good""#, r#""q":"good","qr":"timeout""#),
    );
    assert_invalid("data", &good.replace("\"seq\":48213", "\"seq\":0"));
    assert_invalid("data", &good.replace("9f3c2a1b4d5e6f70", "9F3C"));
}

#[test]
fn timestamps_are_truncated_to_milliseconds_and_edge_equals_ts() {
    let odd = UtcTime::from_unix_nanos(1_765_526_401_123_999_999).unwrap();
    let s = sample(Some(Value::I32(1)), Quality::Good, None, Some(odd));
    assert!(data_payload(&s, false).contains(r#""ts":"2025-12-12T08:00:01.123Z""#));
    let s = sample(Some(Value::I32(1)), Quality::Good, None, None);
    let doc: Json = serde_json::from_str(&data_payload(&s, false)).unwrap();
    assert_eq!(doc["tsrc"], "edge");
    assert_eq!(doc["ts"], doc["ets"]);
}

#[test]
fn replayed_samples_are_never_retained_whatever_the_options() {
    for retain_data in [true, false] {
        for qos in [0, 1] {
            let o = Options {
                qos,
                retain_data,
                include_source: false,
            };
            let s = good(Value::I32(1));
            let live = data_message(&ns(), &s, false, &o).unwrap();
            let replay = data_message(&ns(), &s, true, &o).unwrap();
            assert_eq!(live.retain, retain_data);
            assert!(!replay.retain, "a replay must never be retained (ADR-0006)");
            assert_eq!(live.topic, replay.topic);
            assert_eq!(replay.qos, qos);
            assert!(
                String::from_utf8(replay.payload)
                    .unwrap()
                    .ends_with(r#""replay":true}"#)
            );
        }
    }
}

#[test]
fn data_topic_follows_the_hierarchy() {
    let o = Options {
        qos: 1,
        retain_data: true,
        include_source: false,
    };
    let m = data_message(&ns(), &good(Value::I32(1)), false, &o).unwrap();
    assert_eq!(m.topic, "example/duisburg/line1/cnc01/data/spindle/speed");
}

fn meta(data_type: DataType) -> PointMeta {
    PointMeta {
        id: point("spindle/speed"),
        data_type,
        unit: Some("rpm".into()),
        description: Some("Spindle speed".into()),
        range: Some((Some(0.0), Some(24000.0))),
        connector: "sim".into(),
        address: "sine".into(),
    }
}

#[test]
fn golden_meta_payloads() {
    let node = Segment::new("edge-01").unwrap();
    let full = meta_payload(&node, &meta(DataType::Float64), false);
    assert_eq!(
        full,
        r#"{"contract":"uns-json/1","node":"edge-01","name":"spindle/speed","type":"float64","unit":"rpm","description":"Spindle speed","range":{"min":0.0,"max":24000.0}}"#
    );
    assert_valid("meta", &full);

    let with_source = meta_payload(&node, &meta(DataType::Float64), true);
    assert!(with_source.ends_with(r#","source":{"connector":"sim","address":"sine"}}"#));
    assert_valid("meta", &with_source);
    assert!(!full.contains("source"), "source is off by default");

    let array = meta_payload(
        &node,
        &meta(DataType::array_of(DataType::Int16).unwrap()),
        false,
    );
    assert!(array.contains(r#""type":"array","items":"int16""#));
    assert_valid("meta", &array);

    let minimal = PointMeta {
        unit: None,
        description: None,
        range: None,
        ..meta(DataType::Bool)
    };
    let text = meta_payload(&node, &minimal, false);
    assert_eq!(
        text,
        r#"{"contract":"uns-json/1","node":"edge-01","name":"spindle/speed","type":"bool"}"#
    );
    assert_valid("meta", &text);
    assert_invalid("meta", &text.replace("\"bool\"", "\"array\""));

    let half = PointMeta {
        range: Some((None, Some(5.0))),
        ..minimal
    };
    assert!(meta_payload(&node, &half, false).contains(r#""range":{"max":5.0}"#));
}

#[test]
fn meta_message_is_retained_and_on_the_meta_branch() {
    let node = Segment::new("edge-01").unwrap();
    let o = Options {
        qos: 1,
        retain_data: false,
        include_source: false,
    };
    let m = meta_message(&ns(), &node, &meta(DataType::Float64), &o).unwrap();
    assert_eq!(m.topic, "example/duisburg/line1/cnc01/meta/spindle/speed");
    assert!(m.retain);
}

fn info() -> NodeInfo {
    NodeInfo {
        node: Segment::new("edge-01").unwrap(),
        version: "0.1.0".into(),
        epoch: Epoch::from_u64(EP),
        started: t(-60_000),
        heartbeat_s: 30,
        standby_of: None,
        shared: None,
    }
}

#[test]
fn a_status_with_the_shared_config_matches_the_schema() {
    let mut node = info();
    node.standby_of = Some(Segment::new("edge-00").unwrap());
    node.shared = Some(SharedConfig {
        hierarchy: "0".repeat(16),
        sinks: "1".repeat(16),
        connections: "a".repeat(16),
    });
    let payload = node_online_payload(&node, t(0));
    assert!(payload.contains(r#""standby_of":"edge-00","config":{"hierarchy":"0000"#));
    assert_valid("node-status", &payload);
}

#[test]
fn golden_node_status_payloads() {
    let online = node_online_payload(&info(), t(0));
    assert_eq!(
        online,
        r#"{"online":true,"node":"edge-01","version":"0.1.0","contract":"uns-json/1","ep":"9f3c2a1b4d5e6f70","started":"2025-12-12T07:59:01.123Z","ts":"2025-12-12T08:00:01.123Z","heartbeat_s":30}"#
    );
    assert_valid("node-status", &online);

    let will = node_offline_payload(&info(), OfflineReason::ConnectionLost, None);
    assert_eq!(
        will,
        r#"{"online":false,"node":"edge-01","ep":"9f3c2a1b4d5e6f70","reason":"connection_lost"}"#
    );
    assert!(!will.contains("\"ts\""), "the will has no ts (ADR-0005)");
    assert_valid("node-status", &will);

    let stop = node_offline_payload(&info(), OfflineReason::Shutdown, Some(t(5)));
    assert_eq!(
        stop,
        r#"{"online":false,"node":"edge-01","ep":"9f3c2a1b4d5e6f70","ts":"2025-12-12T08:00:01.128Z","reason":"shutdown"}"#
    );
    assert_valid("node-status", &stop);

    assert_invalid(
        "node-status",
        &will.replace("\"reason\":\"connection_lost\"", "\"reason\":\"nope\""),
    );
    assert_invalid(
        "node-status",
        r#"{"online":false,"node":"n","ep":"9f3c2a1b4d5e6f70"}"#,
    );
    assert_invalid(
        "node-status",
        &online.replace(",\"ts\":\"2025-12-12T08:00:01.123Z\"", ""),
    );
}

#[test]
fn node_status_message_is_retained_with_at_least_qos_1() {
    let o = Options {
        qos: 0,
        retain_data: true,
        include_source: false,
    };
    let m = node_status_message(&ns(), &info(), node_online_payload(&info(), t(0)), &o).unwrap();
    assert_eq!(m.topic, "example/duisburg/_heptgon/edge-01/status");
    assert!(m.retain);
    assert_eq!(m.qos, 1, "status is never sent at QoS 0");
}

#[test]
fn connection_status_and_event() {
    let conn = Segment::new("cnc01").unwrap();
    let ok = connection_status_payload(&conn, ConnectionState::Online, t(0), t(1), None);
    assert_eq!(
        ok,
        r#"{"connection":"cnc01","state":"online","since":"2025-12-12T08:00:01.123Z","ts":"2025-12-12T08:00:01.124Z","error_code":null}"#
    );
    assert_valid("connection-status", &ok);
    for (state, code) in [
        (ConnectionState::Retrying, "connect_failed"),
        (ConnectionState::Degraded, "timeout"),
        (ConnectionState::Retrying, "protocol"),
        (ConnectionState::Stopped, "config"),
    ] {
        let p = connection_status_payload(&conn, state, t(0), t(1), Some(code));
        assert_valid("connection-status", &p);
    }
    assert_invalid(
        "connection-status",
        &connection_status_payload(
            &conn,
            ConnectionState::Retrying,
            t(0),
            t(1),
            Some("Connection refused by 10.0.0.5"),
        ),
    );

    let o = Options {
        qos: 1,
        retain_data: true,
        include_source: false,
    };
    let m = connection_status_message(&ns(), &info().node, &conn, ok, &o).unwrap();
    assert_eq!(
        m.topic,
        "example/duisburg/_heptgon/edge-01/connections/cnc01/status"
    );
    assert!(m.retain);

    let ev = connection_event_payload(
        &conn,
        ConnectionState::Online,
        ConnectionState::Retrying,
        t(2),
        Some("timeout"),
    );
    assert_eq!(
        ev,
        r#"{"type":"connection_state","connection":"cnc01","from":"online","to":"retrying","ts":"2025-12-12T08:00:01.125Z","error_code":"timeout"}"#
    );
    assert_valid("event", &ev);
    let asset = point("x").asset().clone();
    let m = connection_event_message(&ns(), &asset, ev, &o).unwrap();
    assert_eq!(
        m.topic,
        "example/duisburg/line1/cnc01/event/connection_state"
    );
    assert!(!m.retain, "events are never retained");
}

#[test]
fn payload_sizes_stay_small() {
    let p = data_payload(&good(Value::F64(12000.0)), false);
    assert!(p.len() < 200, "{} bytes", p.len());
}

mod model_broker {
    //! ADR-0006 / C6: a model broker that keeps one retained message per topic. For any mix
    //! of live and replayed samples, the retained state equals the last *live* sample.
    use std::collections::HashMap;

    use proptest::prelude::*;

    use super::*;

    proptest! {
        #[test]
        fn replay_never_changes_retained_state(
            steps in proptest::collection::vec((any::<bool>(), 1_u64..1000, any::<bool>()), 1..40),
            retain_data in any::<bool>(),
        ) {
            let o = Options { qos: 1, retain_data, include_source: false };
            let mut retained: HashMap<String, Vec<u8>> = HashMap::new();
            let mut last_live: Option<Vec<u8>> = None;
            for (replay, seq, as_good) in steps {
                let s = if as_good {
                    sample(Some(Value::I32(1)), Quality::Good, None, None)
                } else {
                    sample(None, Quality::Bad, Some(QualityReason::CommFailure), None)
                };
                let s = Sample::new(SampleParts {
                    point: s.point().clone(),
                    value: s.value().cloned(),
                    quality: s.quality(),
                    quality_reason: s.quality_reason(),
                    source_ts: None,
                    edge_ts: s.edge_ts(),
                    seq: Seq::new(seq).unwrap(),
                    epoch: s.epoch(),
                    source: s.source().clone(),
                }).unwrap();
                let m = data_message(&ns(), &s, replay, &o).unwrap();
                if m.retain {
                    retained.insert(m.topic.clone(), m.payload.clone());
                }
                if !replay && retain_data {
                    last_live = Some(m.payload.clone());
                }
                if replay {
                    prop_assert!(!m.retain);
                }
            }
            let topic = "example/duisburg/line1/cnc01/data/spindle/speed";
            prop_assert_eq!(retained.get(topic).cloned(), last_live);
        }
    }
}

#[test]
fn an_alarm_is_an_event_that_is_never_retained() {
    let o = Options {
        qos: 1,
        retain_data: true,
        include_source: false,
    };
    let asset = point("x").asset().clone();
    let mut report = AlarmReport {
        connection: Segment::new("cnc01").unwrap(),
        alarm: Alarm {
            id: "ab01".into(),
            source: "Press1".into(),
            condition: Some("OilTemp".into()),
            message: "Oil \"hot\"".into(),
            severity: 600,
            active: Some(true),
            acked: None,
            ts: Some(t(1)),
        },
        edge_ts: t(2),
    };
    let m = alarm_message(&ns(), &asset, &report, &o).unwrap();
    assert_eq!(m.topic, "example/duisburg/line1/cnc01/event/alarm");
    assert!(!m.retain, "events are never retained");
    let text = std::str::from_utf8(&m.payload).unwrap();
    assert_eq!(
        text,
        r#"{"type":"alarm","connection":"cnc01","id":"ab01","source":"Press1","condition":"OilTemp","message":"Oil \"hot\"","severity":600,"active":true,"acked":null,"ts":"2025-12-12T08:00:01.124Z","ets":"2025-12-12T08:00:01.125Z","replay":false}"#
    );
    assert_valid("alarm-event", text);
    report.alarm.condition = None;
    report.alarm.ts = None;
    report.alarm.message = "x".repeat(5000);
    let m = alarm_message(&ns(), &asset, &report, &o).unwrap();
    assert!(m.payload.len() < 2000, "long texts are cut");
    assert_valid("alarm-event", std::str::from_utf8(&m.payload).unwrap());
}
