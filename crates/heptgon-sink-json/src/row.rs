//! A data message of JSON UNS as the columns a database stores.

use heptgon_core::time::UtcTime;
use serde::Deserialize;
use serde_json::value::RawValue;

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

impl Row {
    /// The bytes of the variable part, to keep one statement small.
    #[must_use]
    pub fn size(&self) -> usize {
        let value = match &self.value {
            RowValue::Text(text) => text.len(),
            _ => 8,
        };
        self.asset.len() + self.point.len() + value
    }
}

/// `true` for `table` or `schema.table` of lower case letters, digits and `_`. Only such a name
/// is put into a statement.
#[must_use]
pub fn table_name_ok(name: &str) -> bool {
    let part = |p: &str| {
        (1..=63).contains(&p.len())
            && p.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            && !p.starts_with(|c: char| c.is_ascii_digit())
    };
    let parts: Vec<_> = name.split('.').collect();
    parts.len() <= 2 && parts.iter().all(|p| part(p))
}

/// The columns, with the value as it is: the parser refuses JSON that is nested deeply.
#[derive(Deserialize)]
struct Body<'a> {
    #[serde(borrow)]
    v: Option<&'a RawValue>,
    q: String,
    ts: String,
    seq: i64,
    ep: String,
}

/// `None` if this is not a data message: metadata, status and events have no row.
#[must_use]
pub fn row(topic: &str, payload: &[u8]) -> Option<Row> {
    let (asset, point) = topic.split_once("/data/")?;
    let body: Body<'_> = serde_json::from_slice(payload).ok()?;
    let nanos = UtcTime::parse_rfc3339(&body.ts).ok()?.unix_nanos();
    let text = body.v.map_or("null", RawValue::get);
    let value = match text.as_bytes().first()? {
        b'n' => RowValue::Null,
        b't' | b'f' => RowValue::Bool(text == "true"),
        b'"' => RowValue::Text(serde_json::from_str(text).ok()?),
        b'[' | b'{' => RowValue::Text(text.to_owned()),
        _ => RowValue::Number(serde_json::from_str(text).ok()?),
    };
    Some(Row {
        asset: asset.to_owned(),
        point: point.to_owned(),
        ts_ms: i64::try_from(nanos / 1_000_000).ok()?,
        value,
        quality: body.q,
        seq: body.seq,
        epoch: body.ep,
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
        // Nested deeper than the parser goes, which a `None` would lose without a trace.
        let deep = format!("{}{}", "[".repeat(500), "]".repeat(500));
        let text = r#"{"v":DEEP,"q":"good","ts":"2025-12-12T08:00:00Z","seq":3,"ep":"00ff"}"#;
        let found = row("e/s/l1/a1/data/x", text.replace("DEEP", &deep).as_bytes());
        assert_eq!(found.unwrap().value, RowValue::Text(deep));
        assert_eq!(row("e/s/l1/a1/meta/motor/on", payload), None);
        assert_eq!(row("e/s/l1/a1/data/x", b"{}"), None);
        let bad = br#"{"v":null,"q":"bad","ts":"2025-12-12T08:00:00Z","seq":4,"ep":"00ff"}"#;
        assert_eq!(row("e/s/l1/a1/data/x", bad).unwrap().value, RowValue::Null);
    }
}
