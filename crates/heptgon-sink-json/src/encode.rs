//! Payload encoders for the JSON UNS contract `uns-json/1` (ADR-0005).
//!
//! Payloads are written by hand, in a fixed key order, so the bytes are stable and compact.

use std::fmt::Write as _;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use heptgon_connector_sdk::AlarmReport;
use heptgon_connector_sdk::ConnectionState;
use heptgon_core::epoch::Epoch;
use heptgon_core::hierarchy::{AssetPath, PointId};
use heptgon_core::names::Segment;
use heptgon_core::quality::Quality;
use heptgon_core::sample::Sample;
use heptgon_core::time::UtcTime;
use heptgon_core::topic::{Branch, Namespace, TopicError};
use heptgon_core::value::{DataType, Value};
use thiserror::Error;

use crate::message::Message;

/// The contract identifier announced in `meta` and node status.
pub const CONTRACT: &str = "uns-json/1";

/// Why a message could not be built.
#[derive(Debug, Error)]
pub enum EncodeError {
    /// The topic is invalid or too long.
    #[error(transparent)]
    Topic(#[from] TopicError),
    /// `Segment` could not be built for an event type.
    #[error("invalid name: {0}")]
    Name(String),
}

/// Sink options that change what is published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// QoS for every message, 0 or 1.
    pub qos: u8,
    /// Retain `data` messages (live samples only; a replay is never retained, ADR-0006).
    pub retain_data: bool,
    /// Add connector and address to `meta`.
    pub include_source: bool,
}

/// Identity of this node, for status payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeInfo {
    /// The node id.
    pub node: Segment,
    /// The daemon version.
    pub version: String,
    /// The daemon epoch.
    pub epoch: Epoch,
    /// When the daemon started.
    pub started: UtcTime,
    /// Seconds between heartbeats.
    pub heartbeat_s: u32,
    /// The gateway this one stands by for (FR-R06).
    pub standby_of: Option<Segment>,
    /// Hashes of what a standby has to have the same as its active gateway.
    pub shared: Option<SharedConfig>,
}

/// Hashes of the sections of a config that two gateways of a pair share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedConfig {
    /// Enterprise, site and hierarchy.
    pub hierarchy: String,
    /// Where and how data is published.
    pub sinks: String,
    /// Connections and their points.
    pub connections: String,
}

impl SharedConfig {
    /// Name and hash of each section.
    #[must_use]
    pub fn sections(&self) -> [(&'static str, &str); 3] {
        [
            ("hierarchy", &self.hierarchy),
            ("sinks", &self.sinks),
            ("connections", &self.connections),
        ]
    }
}

/// What `meta` says about a point.
#[derive(Debug, Clone, PartialEq)]
pub struct PointMeta {
    /// The point.
    pub id: PointId,
    /// Declared type.
    pub data_type: DataType,
    /// Engineering unit.
    pub unit: Option<String>,
    /// Free text.
    pub description: Option<String>,
    /// Informational range.
    pub range: Option<(Option<f64>, Option<f64>)>,
    /// Connector name, added only when [`Options::include_source`] is on.
    pub connector: String,
    /// Source address, added only when [`Options::include_source`] is on.
    pub address: String,
}

fn quote(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned())
}

/// A JSON object written key by key.
struct Obj(String);

impl Obj {
    fn new() -> Self {
        Self(String::from("{"))
    }
    fn raw(&mut self, key: &str, raw: &str) -> &mut Self {
        if self.0.len() > 1 {
            self.0.push(',');
        }
        let _ = write!(self.0, "{}:{raw}", quote(key));
        self
    }
    fn str(&mut self, key: &str, value: &str) -> &mut Self {
        self.raw(key, &quote(value))
    }
    fn opt_str(&mut self, key: &str, value: Option<&str>) -> &mut Self {
        match value {
            Some(v) => self.str(key, v),
            None => self.raw(key, "null"),
        }
    }
    fn finish(mut self) -> String {
        self.0.push('}');
        self.0
    }
}

fn float<T: serde::Serialize>(x: T, finite: bool, text: &str) -> String {
    if finite {
        serde_json::to_string(&x).unwrap_or_else(|_| "null".to_owned())
    } else {
        quote(text)
    }
}

fn non_finite_name(x: f64) -> &'static str {
    if x.is_nan() {
        "NaN"
    } else if x > 0.0 {
        "Infinity"
    } else {
        "-Infinity"
    }
}

/// Encodes a value as in ADR-0005 section 4.
#[must_use]
pub fn encode_value(value: &Value) -> String {
    match value {
        Value::Bool(b) => b.to_string(),
        Value::I8(n) => n.to_string(),
        Value::I16(n) => n.to_string(),
        Value::I32(n) => n.to_string(),
        Value::I64(n) => n.to_string(),
        Value::U8(n) => n.to_string(),
        Value::U16(n) => n.to_string(),
        Value::U32(n) => n.to_string(),
        Value::U64(n) => n.to_string(),
        Value::F32(x) => float(*x, x.is_finite(), non_finite_name(f64::from(*x))),
        Value::F64(x) => float(*x, x.is_finite(), non_finite_name(*x)),
        Value::String(s) => quote(s),
        Value::Bytes(b) => quote(&STANDARD.encode(b)),
        Value::DateTime(t) => quote(&t.to_rfc3339_millis()),
        Value::Json(j) => j.to_string(),
        Value::Array(a) => {
            let items: Vec<String> = a.items().iter().map(encode_value).collect();
            format!("[{}]", items.join(","))
        }
    }
}

/// The `data` payload of a sample.
#[must_use]
pub fn data_payload(sample: &Sample, replay: bool) -> String {
    let mut o = Obj::new();
    match sample.value() {
        Some(v) if sample.quality() != Quality::Bad => o.raw("v", &encode_value(v)),
        _ => o.raw("v", "null"),
    };
    o.str("q", sample.quality().as_str());
    if let Some(reason) = sample.quality_reason() {
        o.str("qr", reason.as_str());
    }
    o.str("ts", &sample.ts().to_rfc3339_millis());
    o.str("tsrc", sample.ts_source().as_str());
    o.str("ets", &sample.edge_ts().to_rfc3339_millis());
    o.raw("seq", &sample.seq().get().to_string());
    o.str("ep", &sample.epoch().to_string());
    o.raw("replay", if replay { "true" } else { "false" });
    o.finish()
}

/// The retained or replayed message for a sample.
///
/// A replay is never retained, whatever the options say (ADR-0006, C6).
///
/// # Errors
/// Returns an error if the topic is invalid.
pub fn data_message(
    ns: &Namespace,
    sample: &Sample,
    replay: bool,
    options: &Options,
) -> Result<Message, EncodeError> {
    Ok(Message {
        topic: ns.point_topic(Branch::Data, sample.point())?,
        payload: data_payload(sample, replay).into_bytes(),
        retain: options.retain_data && !replay,
        qos: options.qos,
    })
}

/// The `meta` payload of a point.
#[must_use]
pub fn meta_payload(node: &Segment, meta: &PointMeta, include_source: bool) -> String {
    let mut o = Obj::new();
    o.str("contract", CONTRACT);
    o.str("node", node.as_str());
    o.str("name", &meta.id.point().to_string());
    o.str("type", meta.data_type.name());
    if let Some(item) = meta.data_type.item() {
        o.str("items", item.name());
    }
    if let Some(unit) = &meta.unit {
        o.str("unit", unit);
    }
    if let Some(description) = &meta.description {
        o.str("description", description);
    }
    if let Some((min, max)) = meta.range {
        let mut r = Obj::new();
        if let Some(min) = min {
            r.raw("min", &encode_value(&Value::F64(min)));
        }
        if let Some(max) = max {
            r.raw("max", &encode_value(&Value::F64(max)));
        }
        o.raw("range", &r.finish());
    }
    if include_source {
        let mut s = Obj::new();
        s.str("connector", &meta.connector);
        s.str("address", &meta.address);
        o.raw("source", &s.finish());
    }
    o.finish()
}

/// The retained `meta` message of a point.
///
/// # Errors
/// Returns an error if the topic is invalid.
pub fn meta_message(
    ns: &Namespace,
    node: &Segment,
    meta: &PointMeta,
    options: &Options,
) -> Result<Message, EncodeError> {
    Ok(Message {
        topic: ns.point_topic(Branch::Meta, &meta.id)?,
        payload: meta_payload(node, meta, options.include_source).into_bytes(),
        retain: true,
        qos: options.qos,
    })
}

/// Why a node went offline, as published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfflineReason {
    /// The will: the broker saw the connection drop.
    ConnectionLost,
    /// A clean stop.
    Shutdown,
}

impl OfflineReason {
    const fn as_str(self) -> &'static str {
        match self {
            Self::ConnectionLost => "connection_lost",
            Self::Shutdown => "shutdown",
        }
    }
}

/// The online node status. `now` is the heartbeat time.
#[must_use]
pub fn node_online_payload(info: &NodeInfo, now: UtcTime) -> String {
    let mut o = Obj::new();
    o.raw("online", "true");
    o.str("node", info.node.as_str());
    o.str("version", &info.version);
    o.str("contract", CONTRACT);
    o.str("ep", &info.epoch.to_string());
    o.str("started", &info.started.to_rfc3339_millis());
    o.str("ts", &now.to_rfc3339_millis());
    o.raw("heartbeat_s", &info.heartbeat_s.to_string());
    if let Some(of) = &info.standby_of {
        o.str("standby_of", of.as_str());
    }
    if let Some(shared) = &info.shared {
        let mut c = Obj::new();
        for (name, hash) in shared.sections() {
            c.str(name, hash);
        }
        o.raw("config", &c.finish());
    }
    o.finish()
}

/// The offline node status. The will has no `ts` (`now` is `None`), because a will is fixed at
/// connect time (ADR-0005).
#[must_use]
pub fn node_offline_payload(
    info: &NodeInfo,
    reason: OfflineReason,
    now: Option<UtcTime>,
) -> String {
    let mut o = Obj::new();
    o.raw("online", "false");
    o.str("node", info.node.as_str());
    o.str("ep", &info.epoch.to_string());
    if let Some(now) = now {
        o.str("ts", &now.to_rfc3339_millis());
    }
    o.str("reason", reason.as_str());
    o.finish()
}

/// The retained node status message.
///
/// # Errors
/// Returns an error if the topic is invalid.
pub fn node_status_message(
    ns: &Namespace,
    info: &NodeInfo,
    payload: String,
    options: &Options,
) -> Result<Message, EncodeError> {
    Ok(Message {
        topic: ns.node_status_topic(&info.node)?,
        payload: payload.into_bytes(),
        retain: true,
        qos: options.qos.max(1),
    })
}

/// The retained connection status payload.
#[must_use]
pub fn connection_status_payload(
    connection: &Segment,
    state: ConnectionState,
    since: UtcTime,
    now: UtcTime,
    error_code: Option<&str>,
) -> String {
    let mut o = Obj::new();
    o.str("connection", connection.as_str());
    o.str("state", state.as_str());
    o.str("since", &since.to_rfc3339_millis());
    o.str("ts", &now.to_rfc3339_millis());
    o.opt_str("error_code", error_code);
    o.finish()
}

/// The retained connection status message.
///
/// # Errors
/// Returns an error if the topic is invalid.
pub fn connection_status_message(
    ns: &Namespace,
    node: &Segment,
    connection: &Segment,
    payload: String,
    options: &Options,
) -> Result<Message, EncodeError> {
    Ok(Message {
        topic: ns.connection_status_topic(node, connection)?,
        payload: payload.into_bytes(),
        retain: true,
        qos: options.qos,
    })
}

/// The `connection_state` event payload.
#[must_use]
pub fn connection_event_payload(
    connection: &Segment,
    from: ConnectionState,
    to: ConnectionState,
    ts: UtcTime,
    error_code: Option<&str>,
) -> String {
    let mut o = Obj::new();
    o.str("type", "connection_state");
    o.str("connection", connection.as_str());
    o.str("from", from.as_str());
    o.str("to", to.as_str());
    o.str("ts", &ts.to_rfc3339_millis());
    o.opt_str("error_code", error_code);
    o.finish()
}

/// The (non-retained) `connection_state` event message.
///
/// # Errors
/// Returns an error if the topic is invalid.
pub fn connection_event_message(
    ns: &Namespace,
    asset: &AssetPath,
    payload: String,
    options: &Options,
) -> Result<Message, EncodeError> {
    let event_type =
        Segment::new("connection_state").map_err(|e| EncodeError::Name(e.to_string()))?;
    Ok(Message {
        topic: ns.event_topic(asset, &event_type)?,
        payload: payload.into_bytes(),
        retain: false,
        qos: options.qos,
    })
}

/// The longest text of a source that is passed on, in characters.
const MAX_ALARM_TEXT: usize = 1024;

/// The (non-retained) `alarm` event message. `replay` comes last, as the queue needs it.
///
/// # Errors
/// Returns an error if the topic is invalid.
pub fn alarm_message(
    ns: &Namespace,
    asset: &AssetPath,
    report: &AlarmReport,
    options: &Options,
) -> Result<Message, EncodeError> {
    let event_type = Segment::new("alarm").map_err(|e| EncodeError::Name(e.to_string()))?;
    let cut = |text: &str| text.chars().take(MAX_ALARM_TEXT).collect::<String>();
    let alarm = &report.alarm;
    let flag = |b: Option<bool>| match b {
        Some(true) => "true",
        Some(false) => "false",
        None => "null",
    };
    let mut o = Obj::new();
    o.str("type", "alarm");
    o.str("connection", report.connection.as_str());
    o.str("id", &cut(&alarm.id));
    o.str("source", &cut(&alarm.source));
    o.opt_str("condition", alarm.condition.as_deref().map(cut).as_deref());
    o.str("message", &cut(&alarm.message));
    o.raw("severity", &alarm.severity.to_string());
    o.raw("active", flag(alarm.active));
    o.raw("acked", flag(alarm.acked));
    o.opt_str("ts", alarm.ts.map(|t| t.to_rfc3339_millis()).as_deref());
    o.str("ets", &report.edge_ts.to_rfc3339_millis());
    o.raw("replay", "false");
    Ok(Message {
        topic: ns.event_topic(asset, &event_type)?,
        payload: o.finish().into_bytes(),
        retain: false,
        qos: options.qos,
    })
}

/// The Last Will: the retained offline status without `ts` (ADR-0005).
///
/// # Errors
/// Returns an error if the topic is invalid.
pub fn will_message(
    ns: &Namespace,
    info: &NodeInfo,
    options: &Options,
) -> Result<Message, EncodeError> {
    node_status_message(
        ns,
        info,
        node_offline_payload(info, OfflineReason::ConnectionLost, None),
        options,
    )
}
