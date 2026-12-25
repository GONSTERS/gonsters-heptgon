//! Sparkplug B payload messages (FR-S01), shared by the sink and by ingest (ADR-0002, ADR-0040).
//!
//! Hand-written `prost` structs. The field numbers come from the Sparkplug B v3.0 specification
//! and are listed in `schemas/sparkplug/field-numbers.txt`; a test keeps the two in step
//! (ADR-0013). Only what Heptgon writes is defined. A decoder skips fields it does not know.

use prost::Message;

/// Sparkplug `DataType` codes (`Metric.datatype`, `PropertyValue.type`).
pub mod datatype {
    /// Int8.
    pub const INT8: u32 = 1;
    /// Int16.
    pub const INT16: u32 = 2;
    /// Int32.
    pub const INT32: u32 = 3;
    /// Int64.
    pub const INT64: u32 = 4;
    /// UInt8.
    pub const UINT8: u32 = 5;
    /// UInt16.
    pub const UINT16: u32 = 6;
    /// UInt32.
    pub const UINT32: u32 = 7;
    /// UInt64.
    pub const UINT64: u32 = 8;
    /// Float.
    pub const FLOAT: u32 = 9;
    /// Double.
    pub const DOUBLE: u32 = 10;
    /// Boolean.
    pub const BOOLEAN: u32 = 11;
    /// String.
    pub const STRING: u32 = 12;
    /// DateTime, milliseconds since the Unix epoch.
    pub const DATETIME: u32 = 13;
    /// Bytes.
    pub const BYTES: u32 = 17;
    /// Int8Array. The other array codes follow in the order of the specification.
    pub const INT8_ARRAY: u32 = 22;
    /// Int16Array.
    pub const INT16_ARRAY: u32 = 23;
    /// Int32Array.
    pub const INT32_ARRAY: u32 = 24;
    /// Int64Array.
    pub const INT64_ARRAY: u32 = 25;
    /// UInt8Array.
    pub const UINT8_ARRAY: u32 = 26;
    /// UInt16Array.
    pub const UINT16_ARRAY: u32 = 27;
    /// UInt32Array.
    pub const UINT32_ARRAY: u32 = 28;
    /// UInt64Array.
    pub const UINT64_ARRAY: u32 = 29;
    /// FloatArray.
    pub const FLOAT_ARRAY: u32 = 30;
    /// DoubleArray.
    pub const DOUBLE_ARRAY: u32 = 31;
    /// BooleanArray.
    pub const BOOLEAN_ARRAY: u32 = 32;
    /// StringArray.
    pub const STRING_ARRAY: u32 = 33;
    /// DateTimeArray.
    pub const DATETIME_ARRAY: u32 = 34;
}

/// A Sparkplug payload.
#[derive(Clone, PartialEq, Message)]
pub struct Payload {
    /// Time of the message, milliseconds since the Unix epoch.
    #[prost(uint64, optional, tag = "1")]
    pub timestamp: Option<u64>,
    /// The metrics.
    #[prost(message, repeated, tag = "2")]
    pub metrics: Vec<Metric>,
    /// Message sequence number, 0..255.
    #[prost(uint64, optional, tag = "3")]
    pub seq: Option<u64>,
    /// Payload identifier.
    #[prost(string, optional, tag = "4")]
    pub uuid: Option<String>,
    /// Opaque body.
    #[prost(bytes = "vec", optional, tag = "5")]
    pub body: Option<Vec<u8>>,
}

/// One metric.
#[derive(Clone, PartialEq, Message)]
pub struct Metric {
    /// Name. Sent in births, left out of data (the alias stands for it).
    #[prost(string, optional, tag = "1")]
    pub name: Option<String>,
    /// Alias, unique per device and session.
    #[prost(uint64, optional, tag = "2")]
    pub alias: Option<u64>,
    /// Time of the value, milliseconds since the Unix epoch.
    #[prost(uint64, optional, tag = "3")]
    pub timestamp: Option<u64>,
    /// Sparkplug data type, see [`datatype`].
    #[prost(uint32, optional, tag = "4")]
    pub datatype: Option<u32>,
    /// The value is a replay of an older one.
    #[prost(bool, optional, tag = "5")]
    pub is_historical: Option<bool>,
    /// The value is not to be kept.
    #[prost(bool, optional, tag = "6")]
    pub is_transient: Option<bool>,
    /// The value is null.
    #[prost(bool, optional, tag = "7")]
    pub is_null: Option<bool>,
    /// Metadata.
    #[prost(message, optional, tag = "8")]
    pub metadata: Option<MetaData>,
    /// Properties (quality, unit, range).
    #[prost(message, optional, tag = "9")]
    pub properties: Option<PropertySet>,
    /// The value.
    #[prost(oneof = "metric::Value", tags = "10, 11, 12, 13, 14, 15, 16")]
    pub value: Option<metric::Value>,
}

/// The value of a [`Metric`].
pub mod metric {
    use prost::Oneof;

    /// The value variants.
    #[derive(Clone, PartialEq, Oneof)]
    pub enum Value {
        /// Int8, Int16, Int32, UInt8, UInt16, UInt32.
        #[prost(uint32, tag = "10")]
        IntValue(u32),
        /// Int64, UInt64, DateTime.
        #[prost(uint64, tag = "11")]
        LongValue(u64),
        /// Float.
        #[prost(float, tag = "12")]
        FloatValue(f32),
        /// Double.
        #[prost(double, tag = "13")]
        DoubleValue(f64),
        /// Boolean.
        #[prost(bool, tag = "14")]
        BooleanValue(bool),
        /// String.
        #[prost(string, tag = "15")]
        StringValue(String),
        /// Bytes and the array types.
        #[prost(bytes = "vec", tag = "16")]
        BytesValue(Vec<u8>),
    }
}

/// Metric metadata.
#[derive(Clone, PartialEq, Message)]
pub struct MetaData {
    /// Part of a multi-part value.
    #[prost(bool, optional, tag = "1")]
    pub is_multi_part: Option<bool>,
    /// Content type.
    #[prost(string, optional, tag = "2")]
    pub content_type: Option<String>,
    /// Size in bytes.
    #[prost(uint64, optional, tag = "3")]
    pub size: Option<u64>,
    /// Part number.
    #[prost(uint64, optional, tag = "4")]
    pub seq: Option<u64>,
    /// File name.
    #[prost(string, optional, tag = "5")]
    pub file_name: Option<String>,
    /// File type.
    #[prost(string, optional, tag = "6")]
    pub file_type: Option<String>,
    /// MD5 sum.
    #[prost(string, optional, tag = "7")]
    pub md5: Option<String>,
    /// Description.
    #[prost(string, optional, tag = "8")]
    pub description: Option<String>,
}

/// A set of named properties. `keys` and `values` have the same length.
#[derive(Clone, PartialEq, Message)]
pub struct PropertySet {
    /// Property names.
    #[prost(string, repeated, tag = "1")]
    pub keys: Vec<String>,
    /// Property values.
    #[prost(message, repeated, tag = "2")]
    pub values: Vec<PropertyValue>,
}

/// One property value.
#[derive(Clone, PartialEq, Message)]
pub struct PropertyValue {
    /// Sparkplug data type of the value.
    #[prost(uint32, optional, tag = "1")]
    pub r#type: Option<u32>,
    /// The value is null.
    #[prost(bool, optional, tag = "2")]
    pub is_null: Option<bool>,
    /// The value.
    #[prost(oneof = "property_value::Value", tags = "3, 4, 5, 6, 7, 8")]
    pub value: Option<property_value::Value>,
}

/// The value of a [`PropertyValue`].
pub mod property_value {
    use prost::Oneof;

    /// The value variants.
    #[derive(Clone, PartialEq, Oneof)]
    pub enum Value {
        /// Integers up to 32 bits.
        #[prost(uint32, tag = "3")]
        IntValue(u32),
        /// 64-bit integers and times.
        #[prost(uint64, tag = "4")]
        LongValue(u64),
        /// Float.
        #[prost(float, tag = "5")]
        FloatValue(f32),
        /// Double.
        #[prost(double, tag = "6")]
        DoubleValue(f64),
        /// Boolean.
        #[prost(bool, tag = "7")]
        BooleanValue(bool),
        /// String.
        #[prost(string, tag = "8")]
        StringValue(String),
    }
}

impl Payload {
    /// The wire bytes.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.encode_to_vec()
    }

    /// Decodes wire bytes.
    ///
    /// # Errors
    /// Returns an error if the bytes are not a valid payload.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, prost::DecodeError> {
        Self::decode(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Field numbers on the wire at the top level of one encoded message.
    fn tags(bytes: &[u8]) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        let mut i = 0;
        let varint = |i: &mut usize| -> u64 {
            let mut v = 0u64;
            let mut shift = 0;
            while let Some(&b) = bytes.get(*i) {
                *i += 1;
                v |= u64::from(b & 0x7f) << shift;
                if b & 0x80 == 0 {
                    break;
                }
                shift += 7;
            }
            v
        };
        while i < bytes.len() {
            let key = varint(&mut i);
            out.insert(u32::try_from(key >> 3).unwrap_or(0));
            match key & 7 {
                0 => {
                    varint(&mut i);
                }
                1 => i += 8,
                2 => {
                    let n = usize::try_from(varint(&mut i)).unwrap_or(0);
                    i += n;
                }
                5 => i += 4,
                other => unreachable!("wire type {other}"),
            }
        }
        out
    }

    fn expected(message: &str) -> BTreeSet<u32> {
        include_str!("../../../schemas/sparkplug/field-numbers.txt")
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .filter_map(|l| {
                let (name, number) = l.split_once('=')?;
                let (msg, _) = name.trim().split_once('.')?;
                (msg == message).then(|| number.trim().parse().unwrap_or(0))
            })
            .collect()
    }

    #[test]
    fn payload_field_numbers_match_the_list() {
        let p = Payload {
            timestamp: Some(1),
            metrics: vec![Metric::default()],
            seq: Some(1),
            uuid: Some("u".into()),
            body: Some(vec![1]),
        };
        assert_eq!(tags(&p.to_bytes()), expected("Payload"));
    }

    #[test]
    fn metric_field_numbers_match_the_list() {
        use metric::Value as V;
        let base = Metric {
            name: Some("n".into()),
            alias: Some(1),
            timestamp: Some(1),
            datatype: Some(1),
            is_historical: Some(true),
            is_transient: Some(true),
            is_null: Some(true),
            metadata: Some(MetaData::default()),
            properties: Some(PropertySet::default()),
            value: None,
        };
        let values = [
            V::IntValue(1),
            V::LongValue(1),
            V::FloatValue(1.0),
            V::DoubleValue(1.0),
            V::BooleanValue(true),
            V::StringValue("s".into()),
            V::BytesValue(vec![1]),
        ];
        let mut seen = BTreeSet::new();
        for v in values {
            let m = Metric {
                value: Some(v),
                ..base.clone()
            };
            seen.extend(tags(&m.encode_to_vec()));
        }
        assert_eq!(seen, expected("Metric"));
    }

    #[test]
    fn metadata_and_property_field_numbers_match_the_list() {
        let md = MetaData {
            is_multi_part: Some(true),
            content_type: Some("a".into()),
            size: Some(1),
            seq: Some(1),
            file_name: Some("f".into()),
            file_type: Some("t".into()),
            md5: Some("m".into()),
            description: Some("d".into()),
        };
        assert_eq!(tags(&md.encode_to_vec()), expected("MetaData"));

        let set = PropertySet {
            keys: vec!["k".into()],
            values: vec![PropertyValue::default()],
        };
        assert_eq!(tags(&set.encode_to_vec()), expected("PropertySet"));

        use property_value::Value as V;
        let mut seen = BTreeSet::new();
        for v in [
            V::IntValue(1),
            V::LongValue(1),
            V::FloatValue(1.0),
            V::DoubleValue(1.0),
            V::BooleanValue(true),
            V::StringValue("s".into()),
        ] {
            let pv = PropertyValue {
                r#type: Some(1),
                is_null: Some(true),
                value: Some(v),
            };
            seen.extend(tags(&pv.encode_to_vec()));
        }
        assert_eq!(seen, expected("PropertyValue"));
    }

    #[test]
    fn payload_round_trips() {
        let p = Payload {
            timestamp: Some(1_700_000_000_000),
            metrics: vec![Metric {
                name: Some("speed".into()),
                alias: Some(1),
                datatype: Some(datatype::DOUBLE),
                value: Some(metric::Value::DoubleValue(12.5)),
                ..Metric::default()
            }],
            seq: Some(0),
            ..Payload::default()
        };
        let back = Payload::from_bytes(&p.to_bytes()).unwrap_or_default();
        assert_eq!(back, p);
        assert!(Payload::from_bytes(&[0xff, 0xff]).is_err());
    }
}
