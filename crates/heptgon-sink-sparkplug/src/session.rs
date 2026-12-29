//! Node session state: `bdSeq`, `seq`, aliases, births, deaths and data (FR-S02, FR-S03, ADR-0014).
//!
//! [`NodeSession`] has no I/O and no clock. Every method that builds a message returns it, and the
//! caller publishes it. That keeps the rules checkable in plain tests:
//!
//! * `bdSeq` is fixed for one MQTT connection. The will, the NBIRTH and the NDEATH of a clean
//!   shutdown carry the same value. A new connection ([`NodeSession::begin_connection`]) takes the next one.
//!   A rebirth on the same connection does not change it.
//! * `seq` is 0 in the NBIRTH and goes up by one for every later NBIRTH-session message
//!   (DBIRTH, DDEATH, NDATA, DDATA), 255 wraps to 0. NDEATH has none.
//! * Aliases are per device, 1.. in metric order, and valid until the device is born again.
//! * Nothing but the births may be sent before the NBIRTH, and no data for a device before its DBIRTH.

use std::collections::BTreeMap;

use heptgon_mqtt::message::Message;
use prost::Message as _;
use thiserror::Error;

use crate::mapping::{self, MapError, MetricDef, Reading};
use crate::proto::{Metric, Payload, datatype, metric};
use crate::topic::{MessageType, Topics};

/// The metric that carries the connection counter (Int64, 0 to 255, then back to 0).
pub const BD_SEQ: &str = "bdSeq";
/// `bdSeq` wraps after this many values.
pub const BD_SEQ_MODULUS: u64 = 256;
/// The metric a host writes to ask for a rebirth.
pub const REBIRTH: &str = "Node Control/Rebirth";

/// One device (asset) and the metrics it has.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceDef {
    /// The device id.
    pub id: String,
    /// The metrics, in the order that decides aliases.
    pub metrics: Vec<MetricDef>,
}

/// Why a message could not be built.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum SessionError {
    /// The NBIRTH has not been sent on this connection.
    #[error("the node is not born")]
    NodeNotBorn,
    /// The device has no DBIRTH in this session.
    #[error("device {0:?} is not born")]
    DeviceNotBorn(String),
    /// No such device.
    #[error("unknown device {0:?}")]
    UnknownDevice(String),
    /// The device has no such metric.
    #[error("device {device:?} has no metric {metric:?}")]
    UnknownMetric {
        /// The device.
        device: String,
        /// The metric name.
        metric: String,
    },
    /// A value could not be mapped.
    #[error(transparent)]
    Map(#[from] MapError),
}

#[derive(Debug)]
struct Device {
    defs: Vec<MetricDef>,
    by_name: BTreeMap<String, usize>,
    latest: Vec<Option<Reading>>,
    born: bool,
}

impl Device {
    fn new(def: DeviceDef) -> Self {
        let by_name = def
            .metrics
            .iter()
            .enumerate()
            .map(|(i, m)| (m.name.clone(), i))
            .collect();
        let latest = vec![None; def.metrics.len()];
        Self {
            defs: def.metrics,
            by_name,
            latest,
            born: false,
        }
    }
}

/// The state of one Sparkplug edge node.
#[derive(Debug)]
pub struct NodeSession {
    topics: Topics,
    qos: u8,
    bd_seq: u64,
    seq: u64,
    born: bool,
    devices: BTreeMap<String, Device>,
    /// Room for the metrics of a DBIRTH in bytes.
    max_birth: usize,
}

fn alias_of(index: usize) -> u64 {
    u64::try_from(index).unwrap_or(u64::MAX).saturating_add(1)
}

fn bd_seq_metric(bd_seq: u64, now_ms: u64) -> Metric {
    Metric {
        name: Some(BD_SEQ.to_owned()),
        timestamp: Some(now_ms),
        datatype: Some(datatype::INT64),
        value: Some(metric::Value::LongValue(bd_seq)),
        ..Metric::default()
    }
}

/// The NDEATH message for `bd_seq`: one `bdSeq` metric, no `seq`, not retained.
#[must_use]
pub fn ndeath_message(topics: &Topics, bd_seq: u64, qos: u8) -> Message {
    let payload = Payload {
        metrics: vec![bd_seq_metric(bd_seq, 0)],
        ..Payload::default()
    };
    Message {
        topic: topics.node_topic(MessageType::NDeath),
        payload: payload.encode_to_vec(),
        retain: false,
        qos,
    }
}

/// One value for [`NodeSession::ddata`].
#[derive(Debug, Clone, Copy)]
pub struct Datum<'a> {
    /// The metric name (the point path).
    pub metric: &'a str,
    /// The value.
    pub reading: &'a Reading,
    /// The value is a replay of an older one.
    pub historical: bool,
}

impl NodeSession {
    /// A session for `topics`. `bd_seq` is the value of the first connection. `qos` (0 or 1)
    /// applies to births, data and a clean NDEATH; the will is always QoS 1.
    #[must_use]
    pub fn new(topics: Topics, devices: Vec<DeviceDef>, bd_seq: u64, qos: u8) -> Self {
        Self {
            topics,
            qos: qos.min(1),
            bd_seq,
            seq: 0,
            born: false,
            devices: devices
                .into_iter()
                .map(|d| (d.id.clone(), Device::new(d)))
                .collect(),
            max_birth: usize::MAX,
        }
    }

    /// The topics.
    #[must_use]
    pub fn topics(&self) -> &Topics {
        &self.topics
    }

    /// `bdSeq` of the current connection.
    #[must_use]
    pub fn bd_seq(&self) -> u64 {
        self.bd_seq
    }

    /// Whether the NBIRTH of this connection has been built.
    #[must_use]
    pub fn is_born(&self) -> bool {
        self.born
    }

    /// Whether `device` has been born in this session.
    #[must_use]
    pub fn device_is_born(&self, device: &str) -> bool {
        self.devices.get(device).is_some_and(|d| d.born)
    }

    /// The device ids.
    #[must_use]
    pub fn device_ids(&self) -> Vec<String> {
        self.devices.keys().cloned().collect()
    }

    fn msg(&self, topic: String, payload: &Payload, qos: u8) -> Message {
        Message {
            topic,
            payload: payload.encode_to_vec(),
            retain: false,
            qos,
        }
    }

    /// The NDEATH for the current `bdSeq`: the will, QoS 1, no retain, no `seq`.
    #[must_use]
    pub fn will(&self) -> Message {
        ndeath_message(&self.topics, self.bd_seq, 1)
    }

    /// The NDEATH of a clean shutdown, sent before the DISCONNECT, so a host does not wait for
    /// the will. Same `bdSeq` as the NBIRTH.
    #[must_use]
    pub fn ndeath(&self) -> Message {
        ndeath_message(&self.topics, self.bd_seq, self.qos)
    }

    /// A new MQTT connection begins with `bd_seq` (the value in its will): the node and every
    /// device are unborn and `seq` restarts.
    pub fn begin_connection(&mut self, bd_seq: u64) {
        self.bd_seq = bd_seq;
        self.reset();
    }

    /// The node is offline: nothing may be sent until the births.
    pub fn reset(&mut self) {
        self.seq = 0;
        self.born = false;
        for d in self.devices.values_mut() {
            d.born = false;
        }
    }

    fn next_seq(&mut self) -> u64 {
        let s = self.seq;
        self.seq = (self.seq + 1) % 256;
        s
    }

    /// The NBIRTH: `seq` 0, the `bdSeq` of this connection and `Node Control/Rebirth`.
    /// Calling it again is a rebirth: same `bdSeq`, `seq` starts over, devices are unborn.
    pub fn nbirth(&mut self, now_ms: u64) -> Message {
        self.reset();
        self.born = true;
        let seq = self.next_seq();
        let payload = Payload {
            timestamp: Some(now_ms),
            metrics: vec![
                bd_seq_metric(self.bd_seq, now_ms),
                Metric {
                    name: Some(REBIRTH.to_owned()),
                    timestamp: Some(now_ms),
                    datatype: Some(datatype::BOOLEAN),
                    value: Some(metric::Value::BooleanValue(false)),
                    ..Metric::default()
                },
            ],
            seq: Some(seq),
            ..Payload::default()
        };
        self.msg(
            self.topics.node_topic(MessageType::NBirth),
            &payload,
            self.qos,
        )
    }

    /// The DBIRTH of `device`: every metric with alias, type, properties and the newest value.
    ///
    /// # Errors
    /// Returns an error before the NBIRTH, for an unknown device, or if a value cannot be mapped.
    pub fn dbirth(&mut self, device: &str, now_ms: u64) -> Result<Message, SessionError> {
        if !self.born {
            return Err(SessionError::NodeNotBorn);
        }
        let d = self
            .devices
            .get(device)
            .ok_or_else(|| SessionError::UnknownDevice(device.to_owned()))?;
        let mut metrics = d
            .defs
            .iter()
            .enumerate()
            .map(|(i, def)| {
                // A value that cannot be sent leaves its metric empty, not the device unborn.
                mapping::birth_metric(def, alias_of(i), d.latest[i].as_ref())
                    .or_else(|_| mapping::birth_metric(def, alias_of(i), None))
            })
            .collect::<Result<Vec<_>, _>>()?;
        // A device can hold values that no broker takes together: the largest ones are left out,
        // as if they had not been read yet. Without its birth none of its data could be sent.
        let size = |m: &Metric| m.encoded_len() + 8;
        let mut total: usize = metrics.iter().map(size).sum();
        if total > self.max_birth {
            let mut order: Vec<usize> = (0..metrics.len()).collect();
            order.sort_by_key(|i| std::cmp::Reverse(size(&metrics[*i])));
            for i in order {
                if total <= self.max_birth {
                    break;
                }
                let empty = mapping::birth_metric(&d.defs[i], alias_of(i), None)?;
                total = total - size(&metrics[i]) + size(&empty);
                metrics[i] = empty;
            }
        }
        let seq = self.next_seq();
        if let Some(d) = self.devices.get_mut(device) {
            d.born = true;
        }
        let payload = Payload {
            timestamp: Some(now_ms),
            metrics,
            seq: Some(seq),
            ..Payload::default()
        };
        Ok(self.msg(
            self.topics.device_topic(MessageType::DBirth, device),
            &payload,
            self.qos,
        ))
    }

    /// The largest payload that the broker takes.
    pub fn set_max_payload(&mut self, bytes: usize) {
        self.max_birth = bytes.saturating_sub(64);
    }

    /// NBIRTH, then a DBIRTH for every device, in device id order.
    ///
    /// # Errors
    /// Returns an error if a device birth cannot be built.
    pub fn births(&mut self, now_ms: u64) -> Result<Vec<Message>, SessionError> {
        let mut out = vec![self.nbirth(now_ms)];
        for id in self.device_ids() {
            out.push(self.dbirth(&id, now_ms)?);
        }
        Ok(out)
    }

    /// The DDEATH of `device`. It stays known, and can be born again.
    ///
    /// # Errors
    /// Returns an error before the NBIRTH or for an unknown device.
    pub fn ddeath(&mut self, device: &str, now_ms: u64) -> Result<Message, SessionError> {
        if !self.born {
            return Err(SessionError::NodeNotBorn);
        }
        let d = self
            .devices
            .get_mut(device)
            .ok_or_else(|| SessionError::UnknownDevice(device.to_owned()))?;
        d.born = false;
        let seq = self.next_seq();
        let payload = Payload {
            timestamp: Some(now_ms),
            seq: Some(seq),
            ..Payload::default()
        };
        Ok(self.msg(
            self.topics.device_topic(MessageType::DDeath, device),
            &payload,
            self.qos,
        ))
    }

    /// Records `reading` as the newest known value of a metric: what the next DBIRTH carries.
    /// Returns `false` for an unknown device or metric.
    pub fn observe(&mut self, device: &str, metric: &str, reading: Reading) -> bool {
        let Some(d) = self.devices.get_mut(device) else {
            return false;
        };
        let Some(&i) = d.by_name.get(metric) else {
            return false;
        };
        d.latest[i] = Some(reading);
        true
    }

    /// Whether the device exists.
    #[must_use]
    pub fn has_device(&self, device: &str) -> bool {
        self.devices.contains_key(device)
    }

    /// The device as it is defined now.
    #[must_use]
    pub fn device_def(&self, device: &str) -> Option<DeviceDef> {
        self.devices.get(device).map(|d| DeviceDef {
            id: device.to_owned(),
            metrics: d.defs.clone(),
        })
    }

    /// The definition of a metric, if the device has it.
    #[must_use]
    pub fn metric_def(&self, device: &str, metric: &str) -> Option<&MetricDef> {
        let d = self.devices.get(device)?;
        d.by_name.get(metric).and_then(|&i| d.defs.get(i))
    }

    /// Whether `device` has a metric called `metric`.
    #[must_use]
    pub fn has_metric(&self, device: &str, metric: &str) -> bool {
        self.devices
            .get(device)
            .is_some_and(|d| d.by_name.contains_key(metric))
    }

    /// A DDATA with one metric per item. It does not change the newest known values; use
    /// [`observe`](Self::observe) for that when a sample is produced.
    ///
    /// # Errors
    /// Returns an error if the device is not born, a metric is not one of its metrics, or a value
    /// cannot be mapped. Nothing is changed then (`seq` is not used).
    pub fn ddata(
        &mut self,
        device: &str,
        items: &[Datum<'_>],
        now_ms: u64,
    ) -> Result<Message, SessionError> {
        let d = self
            .devices
            .get(device)
            .ok_or_else(|| SessionError::UnknownDevice(device.to_owned()))?;
        if !d.born {
            return Err(SessionError::DeviceNotBorn(device.to_owned()));
        }
        let mut metrics = Vec::with_capacity(items.len());
        for item in items {
            let i = *d
                .by_name
                .get(item.metric)
                .ok_or_else(|| SessionError::UnknownMetric {
                    device: device.to_owned(),
                    metric: item.metric.to_owned(),
                })?;
            metrics.push(mapping::data_metric(
                &d.defs[i],
                alias_of(i),
                item.reading,
                item.historical,
            )?);
        }
        let seq = self.next_seq();
        let payload = Payload {
            timestamp: Some(now_ms),
            metrics,
            seq: Some(seq),
            ..Payload::default()
        };
        Ok(self.msg(
            self.topics.device_topic(MessageType::DData, device),
            &payload,
            self.qos,
        ))
    }

    /// Adds a device or replaces its metrics. The newest values of metrics that stay are kept.
    /// The device is unborn afterwards: send a DDEATH before (if it was born) and a DBIRTH after.
    pub fn upsert_device(&mut self, def: DeviceDef) {
        let old = self.devices.remove(&def.id);
        let id = def.id.clone();
        let mut next = Device::new(def);
        if let Some(old) = old {
            for (i, m) in next.defs.iter().enumerate() {
                if let Some(&j) = old.by_name.get(&m.name)
                    && old.defs[j].data_type == m.data_type
                {
                    next.latest[i] = old.latest[j].clone();
                }
            }
        }
        self.devices.insert(id, next);
    }

    /// Forgets a device. Send its DDEATH first.
    pub fn remove_device(&mut self, device: &str) -> bool {
        self.devices.remove(device).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use heptgon_core::quality::Quality;
    use heptgon_core::value::{DataType, Value};

    fn def(name: &str) -> MetricDef {
        MetricDef {
            name: name.into(),
            data_type: DataType::Float64,
            unit: None,
            description: None,
            range: None,
        }
    }

    fn session() -> NodeSession {
        let topics = Topics::new("g", "n").unwrap_or_else(|_| unreachable!("topics"));
        let devices = vec![
            DeviceDef {
                id: "press".into(),
                metrics: vec![def("speed"), def("temp")],
            },
            DeviceDef {
                id: "lathe".into(),
                metrics: vec![def("rpm")],
            },
        ];
        NodeSession::new(topics, devices, 10, 1)
    }

    fn payload(m: &Message) -> Payload {
        Payload::from_bytes(&m.payload).unwrap_or_default()
    }

    fn bd_seq_of(p: &Payload) -> Option<u64> {
        p.metrics.iter().find_map(|m| match (&m.name, &m.value) {
            (Some(n), Some(metric::Value::LongValue(v))) if n == BD_SEQ => Some(*v),
            _ => None,
        })
    }

    fn reading(v: f64) -> Reading {
        Reading {
            value: Some(Value::F64(v)),
            quality: Quality::Good,
            ts_ms: 1_700_000_000_000,
        }
    }

    fn datum<'a>(metric: &'a str, r: &'a Reading, historical: bool) -> Datum<'a> {
        Datum {
            metric,
            reading: r,
            historical,
        }
    }

    #[test]
    fn will_and_nbirth_share_the_bdseq_and_the_will_has_no_seq() {
        let mut s = session();
        let will = s.will();
        assert_eq!(will.topic, "spBv1.0/g/NDEATH/n");
        assert_eq!((will.qos, will.retain), (1, false));
        let w = payload(&will);
        assert_eq!((bd_seq_of(&w), w.seq), (Some(10), None));
        let b = payload(&s.nbirth(5));
        assert_eq!((bd_seq_of(&b), b.seq), (Some(10), Some(0)));
        let names: Vec<_> = b.metrics.iter().filter_map(|m| m.name.as_deref()).collect();
        assert_eq!(names, [BD_SEQ, REBIRTH]);
    }

    #[test]
    fn births_come_in_order_with_consecutive_seq_and_aliases_from_one() {
        let mut s = session();
        let all = s.births(1).unwrap_or_default();
        let topics: Vec<_> = all.iter().map(|m| m.topic.as_str()).collect();
        assert_eq!(
            topics,
            [
                "spBv1.0/g/NBIRTH/n",
                "spBv1.0/g/DBIRTH/n/lathe",
                "spBv1.0/g/DBIRTH/n/press"
            ]
        );
        let seqs: Vec<_> = all.iter().map(|m| payload(m).seq).collect();
        assert_eq!(seqs, [Some(0), Some(1), Some(2)]);
        let press = payload(&all[2]);
        let got: Vec<_> = press
            .metrics
            .iter()
            .map(|m| (m.name.clone().unwrap_or_default(), m.alias.unwrap_or(0)))
            .collect();
        assert_eq!(got, [("speed".to_owned(), 1), ("temp".to_owned(), 2)]);
    }

    #[test]
    fn nothing_before_the_births() {
        let mut s = session();
        assert_eq!(s.dbirth("press", 1), Err(SessionError::NodeNotBorn));
        assert_eq!(s.ddeath("press", 1), Err(SessionError::NodeNotBorn));
        s.nbirth(1);
        let r = reading(1.0);
        assert_eq!(
            s.ddata("press", &[datum("speed", &r, false)], 1),
            Err(SessionError::DeviceNotBorn("press".into()))
        );
        assert!(matches!(
            s.dbirth("nope", 1),
            Err(SessionError::UnknownDevice(_))
        ));
    }

    #[test]
    fn seq_continues_through_data_and_wraps_at_256() {
        let mut s = session();
        s.births(1).unwrap_or_default(); // seq 0, 1, 2
        let r = reading(1.0);
        let mut seen = Vec::new();
        for _ in 0..300 {
            let m = s
                .ddata("press", &[datum("speed", &r, false)], 1)
                .unwrap_or_default();
            seen.push(payload(&m).seq.unwrap_or(999));
        }
        for (i, seq) in seen.iter().enumerate() {
            assert_eq!(*seq, (3 + i as u64) % 256, "message {i}");
        }
        assert!(seen.contains(&255) && seen.contains(&0));
    }

    #[test]
    fn data_uses_alias_without_name_and_flags_history() {
        let mut s = session();
        s.births(1).unwrap_or_default();
        let (a, b) = (reading(3.0), reading(2.0));
        let m = s
            .ddata(
                "press",
                &[datum("temp", &a, false), datum("speed", &b, true)],
                9,
            )
            .unwrap_or_default();
        assert_eq!(m.topic, "spBv1.0/g/DDATA/n/press");
        let p = payload(&m);
        let got: Vec<_> = p
            .metrics
            .iter()
            .map(|x| (x.name.clone(), x.alias, x.is_historical))
            .collect();
        assert_eq!(got, [(None, Some(2), None), (None, Some(1), Some(true))]);
        assert_eq!(p.metrics[0].timestamp, Some(1_700_000_000_000));
    }

    #[test]
    fn unknown_metric_changes_nothing() {
        let mut s = session();
        s.births(1).unwrap_or_default();
        let r = reading(1.0);
        let err = s.ddata(
            "press",
            &[datum("speed", &r, false), datum("ghost", &r, false)],
            1,
        );
        assert!(matches!(err, Err(SessionError::UnknownMetric { .. })));
        let next = s
            .ddata("press", &[datum("speed", &r, false)], 1)
            .unwrap_or_default();
        assert_eq!(payload(&next).seq, Some(3), "the failed call used no seq");
    }

    #[test]
    fn rebirth_keeps_bdseq_restarts_seq_and_carries_the_newest_observed_value() {
        let mut s = session();
        s.births(1).unwrap_or_default();
        assert!(s.observe("press", "speed", reading(5.0)));
        assert!(!s.observe("press", "ghost", reading(5.0)));
        assert!(!s.observe("nope", "speed", reading(5.0)));
        let old = reading(1.0);
        // Sending an old value as data does not change what a birth carries.
        s.ddata("press", &[datum("speed", &old, true)], 1)
            .unwrap_or_default();
        let again = s.births(2).unwrap_or_default();
        assert_eq!(bd_seq_of(&payload(&again[0])), Some(10));
        assert_eq!(payload(&again[0]).seq, Some(0));
        let press = payload(&again[2]);
        assert_eq!(
            press.metrics[0].value,
            Some(metric::Value::DoubleValue(5.0))
        );
        assert_eq!(press.metrics[0].is_historical, None);
    }

    #[test]
    fn a_new_connection_takes_its_bdseq_and_unbirths_everything() {
        let mut s = session();
        s.births(1).unwrap_or_default();
        s.begin_connection(11);
        assert_eq!(bd_seq_of(&payload(&s.will())), Some(11));
        assert!(!s.is_born() && !s.device_is_born("press"));
        let b = payload(&s.nbirth(1));
        assert_eq!((bd_seq_of(&b), b.seq), (Some(11), Some(0)));
    }

    #[test]
    fn clean_shutdown_ndeath_matches_the_nbirth() {
        let mut s = session();
        s.nbirth(1);
        let d = s.ndeath();
        assert_eq!(d.topic, "spBv1.0/g/NDEATH/n");
        let p = payload(&d);
        assert_eq!((bd_seq_of(&p), p.seq), (Some(10), None));
    }

    #[test]
    fn ddeath_unbirths_one_device_and_a_new_dbirth_restores_it() {
        let mut s = session();
        s.births(1).unwrap_or_default();
        let d = s.ddeath("press", 1).unwrap_or_default();
        assert_eq!(d.topic, "spBv1.0/g/DDEATH/n/press");
        assert!(!s.device_is_born("press") && s.device_is_born("lathe"));
        let r = reading(1.0);
        assert!(s.ddata("press", &[datum("speed", &r, false)], 1).is_err());
        s.dbirth("press", 1).unwrap_or_default();
        assert!(s.ddata("press", &[datum("speed", &r, false)], 1).is_ok());
    }

    #[test]
    fn a_metric_that_changes_type_does_not_keep_its_old_value() {
        let mut s = session();
        assert!(s.observe("press", "speed", reading(1.5)));
        s.upsert_device(DeviceDef {
            id: "press".into(),
            metrics: vec![MetricDef {
                data_type: DataType::Int32,
                ..def("speed")
            }],
        });
        s.nbirth(1);
        assert!(s.dbirth("press", 2).is_ok());
    }

    #[test]
    fn a_value_that_cannot_be_packed_does_not_stop_the_birth() {
        let texts = DataType::Array(Box::new(DataType::String));
        let mut s = session();
        s.upsert_device(DeviceDef {
            id: "press".into(),
            metrics: vec![MetricDef {
                data_type: texts,
                ..def("names")
            }],
        });
        let items = vec![Value::String("a\0b".into())];
        let value = heptgon_core::value::ArrayValue::new(DataType::String, items);
        let value = value.unwrap_or_else(|_| unreachable!("strings"));
        let mut bad = reading(0.0);
        bad.value = Some(Value::Array(value));
        assert!(s.observe("press", "names", bad));
        s.nbirth(1);
        let birth = s
            .dbirth("press", 2)
            .unwrap_or_else(|_| unreachable!("born"));
        assert_eq!(payload(&birth).metrics[0].is_null, Some(true));
    }

    #[test]
    fn upsert_keeps_values_of_metrics_that_stay_and_renumbers_aliases() {
        let mut s = session();
        s.births(1).unwrap_or_default();
        s.observe("press", "speed", reading(7.0));
        s.ddeath("press", 1).unwrap_or_default();
        s.upsert_device(DeviceDef {
            id: "press".into(),
            metrics: vec![def("torque"), def("speed")],
        });
        assert!(s.has_metric("press", "torque") && !s.has_metric("press", "temp"));
        let m = s.dbirth("press", 2).unwrap_or_default();
        let p = payload(&m);
        let speed_metric = p
            .metrics
            .iter()
            .find(|x| x.name.as_deref() == Some("speed"));
        assert_eq!(speed_metric.and_then(|x| x.alias), Some(2));
        assert_eq!(
            speed_metric.and_then(|x| x.value.clone()),
            Some(metric::Value::DoubleValue(7.0))
        );
        assert!(s.remove_device("press") && !s.remove_device("press"));
    }

    #[test]
    fn qos_applies_to_everything_but_the_will() {
        let topics = Topics::new("g", "n").unwrap_or_else(|_| unreachable!("topics"));
        let mut s = NodeSession::new(topics, Vec::new(), 0, 0);
        assert_eq!(s.nbirth(1).qos, 0);
        assert_eq!(s.ndeath().qos, 0);
        assert_eq!(s.will().qos, 1);
    }
}
