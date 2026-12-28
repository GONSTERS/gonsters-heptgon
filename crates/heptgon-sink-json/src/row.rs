//! A data message of JSON UNS as the columns a database stores.

use heptgon_core::time::UtcTime;
use serde_json::Value;

/// The value of a sample, by what a column can hold.
#[derive(Debug, Clone, PartialEq)]
pub enum RowValue {
    /// Every number. Integers above 2^53 lose precision.
    Number(f64),
    /// A boolean.
    Bool(bool),
    /// A text, bytes as base64, or a float that is not finite.
    Text(String),
    /// No value (quality bad).
    Null,
}

/// One sample.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// The topic up to `/data/`: enterprise, site and asset.
    pub asset: String,
    /// The point path.
    pub point: String,
    /// Sample time in milliseconds since 1970.
    pub ts_ms: i64,
    /// The value.
    pub value: RowValue,
    /// `good`, `uncertain` or `bad`.
    pub quality: String,
    /// Sequence number of the point.
    pub seq: i64,
    /// Epoch of the daemon that read it.
    pub epoch: String,
}

/// `None` if this is not a data message: metadata, status and events have no row.
#[must_use]
pub fn row(topic: &str, payload: &[u8]) -> Option<Row> {
    let (asset, point) = topic.split_once("/data/")?;
    let body: Value = serde_json::from_slice(payload).ok()?;
    let nanos = UtcTime::parse_rfc3339(body["ts"].as_str()?)
        .ok()?
        .unix_nanos();
    let value = match &body["v"] {
        Value::Null => RowValue::Null,
        Value::Bool(b) => RowValue::Bool(*b),
        Value::Number(n) => RowValue::Number(n.as_f64()?),
        Value::String(s) => RowValue::Text(s.clone()),
        other => RowValue::Text(other.to_string()),
    };
    Some(Row {
        asset: asset.to_owned(),
        point: point.to_owned(),
        ts_ms: i64::try_from(nanos / 1_000_000).ok()?,
        value,
        quality: body["q"].as_str()?.to_owned(),
        seq: body["seq"].as_i64()?,
        epoch: body["ep"].as_str()?.to_owned(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn only_data_messages_become_rows() {
        let payload =
            br#"{"v":true,"q":"good","ts":"2025-12-12T08:00:00.250Z","seq":3,"ep":"00ff"}"#;
        let found = row("e/s/l1/a1/data/motor/on", payload).unwrap();
        assert_eq!(
            found,
            Row {
                asset: "e/s/l1/a1".into(),
                point: "motor/on".into(),
                ts_ms: 1_765_526_400_250,
                value: RowValue::Bool(true),
                quality: "good".into(),
                seq: 3,
                epoch: "00ff".into(),
            }
        );
        assert_eq!(row("e/s/l1/a1/meta/motor/on", payload), None);
        assert_eq!(row("e/s/l1/a1/data/x", b"{}"), None);
        let bad = br#"{"v":null,"q":"bad","ts":"2025-12-12T08:00:00Z","seq":4,"ep":"00ff"}"#;
        assert_eq!(row("e/s/l1/a1/data/x", bad).unwrap().value, RowValue::Null);
    }
}
