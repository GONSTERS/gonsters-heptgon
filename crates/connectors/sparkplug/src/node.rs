//! What is known about one edge node: the names, aliases and types its births declared, and what
//! that makes of each following message.
//!
//! Only metrics that a point asks for are kept, so the memory does not grow with the node.

use std::collections::HashMap;

use heptgon_connector_sdk::Reading;
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::time::UtcTime;
use heptgon_core::value::{DataType, Value};
use heptgon_sparkplug_proto::{Metric, Payload, datatype as dt, metric, property_value};

/// A metric that a point wants: the device (`None` for the node itself) and the metric name.
pub(crate) type Key = (Option<String>, String);

pub(crate) struct Point {
    pub(crate) key: Key,
    pub(crate) ty: DataType,
}

#[derive(Default)]
struct Device {
    /// Alias to metric name, for wanted metrics only.
    aliases: HashMap<u64, String>,
    /// Sparkplug data type of each wanted metric.
    types: HashMap<String, u32>,
}

#[derive(Default)]
pub(crate) struct Node {
    points: Vec<Point>,
    devices: HashMap<Option<String>, Device>,
    /// `bdSeq` of the birth, to tell its death from an older one.
    bd_seq: Option<u64>,
    /// Sequence number of the last message.
    seq: Option<u64>,
    /// The last reading of each point.
    last: Vec<Option<Reading>>,
}

/// What a message means for the points: `(index, reading)`.
pub(crate) type Updates = Vec<(usize, Reading)>;

fn bd_seq(payload: &Payload) -> Option<u64> {
    payload.metrics.iter().find_map(|m| match m.value {
        Some(metric::Value::LongValue(v)) if m.name.as_deref() == Some("bdSeq") => Some(v),
        _ => None,
    })
}

/// The value as Sparkplug encodes it: signed integers are two's complement in unsigned fields.
#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
fn decode(code: u32, value: &metric::Value) -> Option<Value> {
    use metric::Value as V;
    Some(match (code, value) {
        (dt::INT8, V::IntValue(v)) => Value::I8(*v as u8 as i8),
        (dt::INT16, V::IntValue(v)) => Value::I16(*v as u16 as i16),
        (dt::INT32, V::IntValue(v)) => Value::I32(*v as i32),
        (dt::INT64, V::LongValue(v)) => Value::I64(*v as i64),
        (dt::UINT8 | dt::UINT16 | dt::UINT32, V::IntValue(v)) => Value::U32(*v),
        (dt::UINT32, V::LongValue(v)) | (dt::UINT64 | dt::DATETIME, V::LongValue(v)) => {
            Value::U64(*v)
        }
        (dt::FLOAT, V::FloatValue(v)) => Value::F32(*v),
        (dt::DOUBLE, V::DoubleValue(v)) => Value::F64(*v),
        (dt::BOOLEAN, V::BooleanValue(v)) => Value::Bool(*v),
        (dt::STRING, V::StringValue(v)) => Value::String(v.clone()),
        _ => return None,
    })
}

/// The `Quality` property (192 good, 0 bad, anything else not certain).
fn quality(m: &Metric) -> Quality {
    let code = m.properties.as_ref().and_then(|set| {
        let at = set.keys.iter().position(|k| k == "Quality")?;
        match set.values.get(at)?.value {
            Some(property_value::Value::IntValue(v)) => Some(v),
            _ => None,
        }
    });
    match code {
        None | Some(192) => Quality::Good,
        Some(0) => Quality::Bad,
        Some(_) => Quality::Uncertain,
    }
}

fn reading(m: &Metric, code: u32, ty: &DataType, at_ms: Option<u64>) -> Reading {
    let quality = quality(m);
    if quality == Quality::Bad || m.is_null == Some(true) {
        return Reading::bad(QualityReason::SourceReported);
    }
    let value = m
        .value
        .as_ref()
        .and_then(|v| decode(code, v))
        .and_then(|v| v.coerce(ty).ok());
    let Some(value) = value else {
        return Reading::bad(QualityReason::TypeMismatch);
    };
    let source_ts = m
        .timestamp
        .or(at_ms)
        .and_then(|ms| i64::try_from(ms).ok()?.checked_mul(1_000_000))
        .and_then(|ns| UtcTime::from_unix_nanos(ns.into()).ok());
    Reading {
        value: Some(value),
        quality,
        reason: (quality == Quality::Uncertain).then_some(QualityReason::SourceReported),
        source_ts,
    }
}

impl Node {
    pub(crate) fn new(points: Vec<Point>) -> Self {
        let last = points.iter().map(|_| None).collect();
        Self {
            points,
            last,
            ..Self::default()
        }
    }

    fn set(&mut self, index: usize, reading: Reading, out: &mut Updates) {
        if let Some(slot) = self.last.get_mut(index) {
            *slot = Some(reading.clone());
            out.push((index, reading));
        }
    }

    /// Marks the points of `device`, or all points, bad.
    fn lost(&mut self, device: Option<&str>, out: &mut Updates) {
        for index in 0..self.points.len() {
            let hit = device.is_none_or(|d| self.points[index].key.0.as_deref() == Some(d));
            if hit && self.last[index].is_some() {
                self.set(index, Reading::bad(QualityReason::CommFailure), out);
            }
        }
    }

    /// A message went missing: what was last heard may be outdated until it is heard again.
    fn gap(&mut self, out: &mut Updates) {
        for index in 0..self.points.len() {
            if let Some(mut r) = self.last[index].clone()
                && r.quality == Quality::Good
            {
                r.quality = Quality::Uncertain;
                r.reason = Some(QualityReason::Stale);
                self.set(index, r, out);
            }
        }
    }

    /// Takes one message of this node. `kind` is the message type of the topic.
    pub(crate) fn take(&mut self, kind: &str, device: Option<&str>, payload: &Payload) -> Updates {
        let mut out = Updates::new();
        if kind == "NDEATH" {
            // The will of an older session may arrive after the birth of the new one.
            if self.bd_seq.is_none() || bd_seq(payload) == self.bd_seq {
                self.lost(None, &mut out);
                self.devices.clear();
                self.seq = None;
            }
            return out;
        }
        if !matches!(kind, "NBIRTH" | "DBIRTH" | "NDATA" | "DDATA" | "DDEATH") {
            return out;
        }
        if kind == "NBIRTH" {
            self.devices.clear();
            self.bd_seq = bd_seq(payload);
        } else if let (Some(last), Some(seq)) = (self.seq, payload.seq)
            && seq != last.wrapping_add(1) % 256
        {
            self.gap(&mut out);
        }
        self.seq = payload.seq;
        let device = device.map(str::to_owned);
        if kind == "DDEATH" {
            if let Some(d) = &device {
                self.lost(Some(d), &mut out);
                self.devices.remove(&device);
            }
            return out;
        }
        // By name: a message can hold very many metrics that nobody asked for.
        let mut wanted: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, p) in self.points.iter().enumerate() {
            if p.key.0 == device {
                wanted.entry(p.key.1.clone()).or_default().push(index);
            }
        }
        let birth = kind.ends_with("BIRTH");
        if birth {
            let mut known = Device::default();
            for m in &payload.metrics {
                let Some(name) = &m.name else { continue };
                if let (true, Some(code)) = (wanted.contains_key(name), m.datatype) {
                    known.types.insert(name.clone(), code);
                    if let Some(alias) = m.alias {
                        known.aliases.insert(alias, name.clone());
                    }
                }
            }
            // Only devices that a point names: anyone who may publish can name any device.
            if !wanted.is_empty() {
                self.devices.insert(device.clone(), known);
            }
        }
        for m in &payload.metrics {
            // A replayed value must not overwrite what is newer.
            if m.is_historical == Some(true) {
                continue;
            }
            let known = self.devices.get(&device);
            // Data names its metrics by alias; a metric that no birth declared is unknown.
            let Some(name) = m
                .name
                .clone()
                .or_else(|| known?.aliases.get(&m.alias?).cloned())
            else {
                continue;
            };
            let Some(code) = m.datatype.or_else(|| known?.types.get(&name).copied()) else {
                continue;
            };
            for index in wanted.get(&name).into_iter().flatten() {
                let r = reading(m, code, &self.points[*index].ty, payload.timestamp);
                self.set(*index, r, &mut out);
            }
        }
        out
    }

    pub(crate) fn last(&self, key: &Key, ty: &DataType) -> Option<Reading> {
        self.points
            .iter()
            .position(|p| p.key == *key && p.ty == *ty)
            .and_then(|i| self.last[i].clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn point(device: Option<&str>, name: &str, ty: DataType) -> Point {
        Point {
            key: (device.map(str::to_owned), name.into()),
            ty,
        }
    }

    fn node() -> Node {
        Node::new(vec![
            point(None, "temp", DataType::Float64),
            point(Some("pump"), "count", DataType::Int16),
        ])
    }

    fn named(name: &str, alias: u64, code: u32, value: metric::Value) -> Metric {
        Metric {
            name: Some(name.into()),
            alias: Some(alias),
            datatype: Some(code),
            value: Some(value),
            ..Metric::default()
        }
    }

    fn data(alias: u64, value: metric::Value) -> Metric {
        Metric {
            alias: Some(alias),
            value: Some(value),
            ..Metric::default()
        }
    }

    fn payload(seq: u64, metrics: Vec<Metric>) -> Payload {
        Payload {
            timestamp: Some(1_700_000_000_000),
            seq: Some(seq),
            metrics,
            ..Payload::default()
        }
    }

    fn bd(n: u64) -> Metric {
        named("bdSeq", 0, dt::INT64, metric::Value::LongValue(n))
    }

    #[test]
    fn devices_that_no_point_names_are_not_remembered() {
        let mut n = born();
        for i in 0..100 {
            let name = format!("other-{i}");
            n.take("DBIRTH", Some(&name), &payload(2 + i, vec![]));
        }
        assert_eq!(n.devices.len(), 2);
    }

    fn born() -> Node {
        let mut n = node();
        let temp = named("temp", 1, dt::DOUBLE, metric::Value::DoubleValue(20.0));
        let out = n.take("NBIRTH", None, &payload(0, vec![bd(3), temp]));
        assert_eq!(out[0].1.value, Some(Value::F64(20.0)));
        // Int16 -5 as two's complement in a uint32.
        let count = named("count", 2, dt::INT16, metric::Value::IntValue(0xFFFF_FFFB));
        let out = n.take("DBIRTH", Some("pump"), &payload(1, vec![count]));
        assert_eq!(out[0].1.value, Some(Value::I16(-5)));
        n
    }

    #[test]
    fn data_is_read_by_the_aliases_of_the_birth() {
        let mut n = born();
        let out = n.take(
            "DDATA",
            Some("pump"),
            &payload(
                2,
                vec![
                    data(2, metric::Value::IntValue(7)),
                    data(9, metric::Value::IntValue(1)),
                ],
            ),
        );
        assert_eq!(out.len(), 1, "an unknown alias is left out");
        assert_eq!((out[0].0, out[0].1.value.clone()), (1, Some(Value::I16(7))));
        assert!(out[0].1.source_ts.is_some());
        let mut old = data(1, metric::Value::DoubleValue(1.0));
        old.is_historical = Some(true);
        assert!(n.take("NDATA", None, &payload(3, vec![old])).is_empty());
    }

    #[test]
    fn data_before_a_birth_is_ignored() {
        let mut n = node();
        let out = n.take(
            "NDATA",
            None,
            &payload(5, vec![data(1, metric::Value::DoubleValue(1.0))]),
        );
        assert!(out.is_empty());
    }

    #[test]
    fn a_gap_makes_values_uncertain_and_deaths_make_them_bad() {
        let mut n = born();
        let out = n.take("NDATA", None, &payload(9, vec![]));
        assert!(out.iter().all(|u| u.1.quality == Quality::Uncertain));
        assert_eq!(out.len(), 2);

        let out = n.take("DDEATH", Some("pump"), &payload(10, vec![]));
        assert_eq!(
            (out.len(), out[0].0, out[0].1.quality),
            (1, 1, Quality::Bad)
        );
        assert!(
            n.take("NDEATH", None, &payload(0, vec![bd(2)])).is_empty(),
            "an older will"
        );
        let out = n.take("NDEATH", None, &payload(0, vec![bd(3)]));
        assert!(out.iter().all(|u| u.1.value.is_none()));
    }

    #[test]
    fn what_does_not_fit_is_bad() {
        let mut n = born();
        let mut null = data(1, metric::Value::DoubleValue(0.0));
        null.is_null = Some(true);
        let out = n.take("NDATA", None, &payload(2, vec![null]));
        assert_eq!(out[0].1.reason, Some(QualityReason::SourceReported));
        let text = data(1, metric::Value::StringValue("x".into()));
        let out = n.take("NDATA", None, &payload(3, vec![text]));
        assert_eq!(out[0].1.reason, Some(QualityReason::TypeMismatch));
    }

    proptest! {
        #[test]
        fn random_payloads_never_panic(
            bytes in proptest::collection::vec(any::<u8>(), 0..200),
            kind in 0..6usize,
        ) {
            if let Ok(p) = Payload::from_bytes(&bytes) {
                let kinds = ["NBIRTH", "DBIRTH", "NDATA", "DDATA", "DDEATH", "NDEATH"];
                let _ = born().take(kinds[kind], Some("pump"), &p);
            }
        }
    }
}
