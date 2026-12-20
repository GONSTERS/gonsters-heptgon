//! Canonical sample to Sparkplug metric (FR-S01, FR-S04, ADR-0014).
//!
//! | Canonical | Sparkplug datatype | Field |
//! |---|---|---|
//! | `bool` | Boolean | `boolean_value` |
//! | `int8`, `int16`, `int32` | Int8, Int16, Int32 | `int_value`, sign-extended to 32 bits |
//! | `int64` | Int64 | `long_value`, two's complement |
//! | `uint8`, `uint16`, `uint32` | UInt8, UInt16, UInt32 | `int_value` |
//! | `uint64` | UInt64 | `long_value` |
//! | `float32`, `float64` | Float, Double | `float_value`, `double_value` |
//! | `string`, `json` | String | `string_value` (JSON as compact text) |
//! | `bytes` | Bytes | `bytes_value` |
//! | `datetime` | DateTime | `long_value`, milliseconds since the Unix epoch |
//! | `array<T>` | `TArray` | `bytes_value`, packed little endian as the specification says |
//!
//! Quality is the property `Quality` (Int32): good 192, uncertain 64, bad 0. A `bad` sample has
//! no value, so its metric is `is_null`.

use heptgon_core::quality::Quality;
use heptgon_core::sample::Sample;
use heptgon_core::time::UtcTime;
use heptgon_core::value::{ArrayValue, DataType, Value};
use thiserror::Error;

use crate::proto::{
    MetaData, Metric, PropertySet, PropertyValue, datatype as dt, metric, property_value,
};

/// Sparkplug OPC UA style quality codes (the `Quality` property).
const QUALITY_GOOD: u32 = 192;
const QUALITY_UNCERTAIN: u32 = 64;
const QUALITY_BAD: u32 = 0;

/// Why a value could not be mapped.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MapError {
    /// The type has no Sparkplug representation.
    #[error("data type {0} cannot be sent as Sparkplug")]
    Unsupported(String),
    /// The sample's value does not have the declared type.
    #[error("value of type {found} for a metric declared as {declared}")]
    TypeMismatch {
        /// The declared type.
        declared: String,
        /// The type of the value.
        found: String,
    },
}

/// What a metric is: fixed for a session, repeated in every birth.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricDef {
    /// Metric name: the point path.
    pub name: String,
    /// Declared type.
    pub data_type: DataType,
    /// Engineering unit.
    pub unit: Option<String>,
    /// Free text.
    pub description: Option<String>,
    /// Informational range.
    pub range: Option<(Option<f64>, Option<f64>)>,
}

/// The Sparkplug datatype code for a canonical type.
///
/// # Errors
/// Returns an error for types with no Sparkplug code (arrays of bytes or JSON).
pub fn datatype_of(t: &DataType) -> Result<u32, MapError> {
    Ok(match t {
        DataType::Bool => dt::BOOLEAN,
        DataType::Int8 => dt::INT8,
        DataType::Int16 => dt::INT16,
        DataType::Int32 => dt::INT32,
        DataType::Int64 => dt::INT64,
        DataType::UInt8 => dt::UINT8,
        DataType::UInt16 => dt::UINT16,
        DataType::UInt32 => dt::UINT32,
        DataType::UInt64 => dt::UINT64,
        DataType::Float32 => dt::FLOAT,
        DataType::Float64 => dt::DOUBLE,
        DataType::String | DataType::Json => dt::STRING,
        DataType::Bytes => dt::BYTES,
        DataType::DateTime => dt::DATETIME,
        DataType::Array(item) => match **item {
            DataType::Int8 => dt::INT8_ARRAY,
            DataType::Int16 => dt::INT16_ARRAY,
            DataType::Int32 => dt::INT32_ARRAY,
            DataType::Int64 => dt::INT64_ARRAY,
            DataType::UInt8 => dt::UINT8_ARRAY,
            DataType::UInt16 => dt::UINT16_ARRAY,
            DataType::UInt32 => dt::UINT32_ARRAY,
            DataType::UInt64 => dt::UINT64_ARRAY,
            DataType::Float32 => dt::FLOAT_ARRAY,
            DataType::Float64 => dt::DOUBLE_ARRAY,
            DataType::Bool => dt::BOOLEAN_ARRAY,
            DataType::String => dt::STRING_ARRAY,
            DataType::DateTime => dt::DATETIME_ARRAY,
            _ => return Err(MapError::Unsupported(t.to_string())),
        },
    })
}

/// Milliseconds since the Unix epoch; times before it become 0.
#[must_use]
pub fn millis(t: UtcTime) -> u64 {
    u64::try_from(t.unix_nanos().div_euclid(1_000_000)).unwrap_or(0)
}

fn signed_millis(t: UtcTime) -> i64 {
    i64::try_from(t.unix_nanos().div_euclid(1_000_000)).unwrap_or(0)
}

/// Sign extension to 32 bits, as the reference implementations do.
fn ext(v: i32) -> u32 {
    u32::from_le_bytes(v.to_le_bytes())
}

fn long(v: i64) -> u64 {
    u64::from_le_bytes(v.to_le_bytes())
}

fn scalar(value: &Value) -> Result<metric::Value, MapError> {
    use metric::Value as M;
    Ok(match value {
        Value::Bool(v) => M::BooleanValue(*v),
        Value::I8(v) => M::IntValue(ext(i32::from(*v))),
        Value::I16(v) => M::IntValue(ext(i32::from(*v))),
        Value::I32(v) => M::IntValue(ext(*v)),
        Value::I64(v) => M::LongValue(long(*v)),
        Value::U8(v) => M::IntValue(u32::from(*v)),
        Value::U16(v) => M::IntValue(u32::from(*v)),
        Value::U32(v) => M::IntValue(*v),
        Value::U64(v) => M::LongValue(*v),
        Value::F32(v) => M::FloatValue(*v),
        Value::F64(v) => M::DoubleValue(*v),
        Value::String(v) => M::StringValue(v.clone()),
        Value::Json(v) => M::StringValue(v.to_string()),
        Value::Bytes(v) => M::BytesValue(v.clone()),
        Value::DateTime(v) => M::LongValue(long(signed_millis(*v))),
        Value::Array(a) => M::BytesValue(pack(a)?),
    })
}

/// Packs an array as the specification says: little endian, no framing, except Boolean (a 4 byte
/// count and then bits, most significant bit first) and String (each item ends with a zero byte).
fn pack(a: &ArrayValue) -> Result<Vec<u8>, MapError> {
    let mut out = Vec::new();
    if *a.item_type() == DataType::Bool {
        let bits: Vec<bool> = a
            .items()
            .iter()
            .map(|v| matches!(v, Value::Bool(true)))
            .collect();
        out.extend_from_slice(&u32::try_from(bits.len()).unwrap_or(u32::MAX).to_le_bytes());
        for chunk in bits.chunks(8) {
            let mut byte = 0u8;
            for (i, bit) in chunk.iter().enumerate() {
                if *bit {
                    byte |= 0x80 >> i;
                }
            }
            out.push(byte);
        }
        return Ok(out);
    }
    for item in a.items() {
        match item {
            Value::I8(v) => out.extend_from_slice(&v.to_le_bytes()),
            Value::I16(v) => out.extend_from_slice(&v.to_le_bytes()),
            Value::I32(v) => out.extend_from_slice(&v.to_le_bytes()),
            Value::I64(v) => out.extend_from_slice(&v.to_le_bytes()),
            Value::U8(v) => out.extend_from_slice(&v.to_le_bytes()),
            Value::U16(v) => out.extend_from_slice(&v.to_le_bytes()),
            Value::U32(v) => out.extend_from_slice(&v.to_le_bytes()),
            Value::U64(v) => out.extend_from_slice(&v.to_le_bytes()),
            Value::F32(v) => out.extend_from_slice(&v.to_le_bytes()),
            Value::F64(v) => out.extend_from_slice(&v.to_le_bytes()),
            Value::DateTime(v) => out.extend_from_slice(&signed_millis(*v).to_le_bytes()),
            Value::String(v) => {
                out.extend_from_slice(v.as_bytes());
                out.push(0);
            }
            other => return Err(MapError::Unsupported(other.data_type().to_string())),
        }
    }
    Ok(out)
}

fn prop(key: &str, ty: u32, value: property_value::Value) -> (String, PropertyValue) {
    (
        key.to_owned(),
        PropertyValue {
            r#type: Some(ty),
            is_null: None,
            value: Some(value),
        },
    )
}

fn quality_code(q: Quality) -> u32 {
    match q {
        Quality::Good => QUALITY_GOOD,
        Quality::Uncertain => QUALITY_UNCERTAIN,
        Quality::Bad => QUALITY_BAD,
    }
}

fn set(props: Vec<(String, PropertyValue)>) -> PropertySet {
    let (keys, values) = props.into_iter().unzip();
    PropertySet { keys, values }
}

fn quality_prop(q: Quality) -> (String, PropertyValue) {
    prop(
        "Quality",
        dt::INT32,
        property_value::Value::IntValue(quality_code(q)),
    )
}

fn check(def: &MetricDef, sample: &Sample) -> Result<(), MapError> {
    if let Some(v) = sample.value() {
        let found = v.data_type();
        if found != def.data_type {
            return Err(MapError::TypeMismatch {
                declared: def.data_type.to_string(),
                found: found.to_string(),
            });
        }
    }
    Ok(())
}

fn fill_value(m: &mut Metric, sample: &Sample) -> Result<(), MapError> {
    match (sample.quality(), sample.value()) {
        (Quality::Bad, _) | (_, None) => m.is_null = Some(true),
        (_, Some(v)) => m.value = Some(scalar(v)?),
    }
    Ok(())
}

/// The metric for a birth message: name, alias, type, properties and the latest value.
///
/// With no sample yet the metric is null with quality bad.
///
/// # Errors
/// Returns an error if the type cannot be mapped or the sample's value has another type.
pub fn birth_metric(
    def: &MetricDef,
    alias: u64,
    latest: Option<&Sample>,
) -> Result<Metric, MapError> {
    let mut m = Metric {
        name: Some(def.name.clone()),
        alias: Some(alias),
        datatype: Some(datatype_of(&def.data_type)?),
        ..Metric::default()
    };
    let mut props = Vec::new();
    match latest {
        Some(s) => {
            check(def, s)?;
            m.timestamp = Some(millis(s.ts()));
            fill_value(&mut m, s)?;
            props.push(quality_prop(s.quality()));
        }
        None => {
            m.timestamp = Some(millis(UtcTime::now()));
            m.is_null = Some(true);
            props.push(quality_prop(Quality::Bad));
        }
    }
    if let Some(unit) = &def.unit {
        props.push(prop(
            "engUnit",
            dt::STRING,
            property_value::Value::StringValue(unit.clone()),
        ));
    }
    if let Some((low, high)) = def.range {
        if let Some(v) = low {
            props.push(prop(
                "engLow",
                dt::DOUBLE,
                property_value::Value::DoubleValue(v),
            ));
        }
        if let Some(v) = high {
            props.push(prop(
                "engHigh",
                dt::DOUBLE,
                property_value::Value::DoubleValue(v),
            ));
        }
    }
    if let Some(text) = &def.description {
        props.push(prop(
            "Documentation",
            dt::STRING,
            property_value::Value::StringValue(text.clone()),
        ));
        m.metadata = Some(MetaData {
            description: Some(text.clone()),
            ..MetaData::default()
        });
    }
    m.properties = Some(set(props));
    Ok(m)
}

/// The metric for a data message: alias, type, time, value and quality, no name.
///
/// `historical` marks a replayed sample.
///
/// # Errors
/// Returns an error if the type cannot be mapped or the sample's value has another type.
pub fn data_metric(
    def: &MetricDef,
    alias: u64,
    sample: &Sample,
    historical: bool,
) -> Result<Metric, MapError> {
    check(def, sample)?;
    let mut m = Metric {
        alias: Some(alias),
        timestamp: Some(millis(sample.ts())),
        datatype: Some(datatype_of(&def.data_type)?),
        is_historical: historical.then_some(true),
        properties: Some(set(vec![quality_prop(sample.quality())])),
        ..Metric::default()
    };
    fill_value(&mut m, sample)?;
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use heptgon_core::epoch::{Epoch, Seq};
    use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
    use heptgon_core::names::Segment;
    use heptgon_core::quality::QualityReason;
    use heptgon_core::sample::{SampleParts, SourceRef};
    use metric::Value as M;

    fn point() -> PointId {
        let h = Hierarchy::new(&[Level::Asset]).unwrap_or_else(|_| unreachable!("hierarchy"));
        let asset = AssetPath::parse(&h, "press").unwrap_or_else(|_| unreachable!("asset"));
        let p = PointPath::parse("speed").unwrap_or_else(|_| unreachable!("point"));
        PointId::new(asset, p)
    }

    fn sample(value: Option<Value>, quality: Quality) -> Sample {
        Sample::new(SampleParts {
            point: point(),
            value,
            quality,
            quality_reason: (quality != Quality::Good).then_some(QualityReason::CommFailure),
            source_ts: None,
            edge_ts: UtcTime::from_unix_nanos(1_700_000_000_123_456_789)
                .unwrap_or_else(|_| unreachable!("time")),
            seq: Seq::new(1).unwrap_or_else(|| unreachable!("seq")),
            epoch: Epoch::from_u64(1),
            source: SourceRef {
                connection: Segment::new("c").unwrap_or_else(|_| unreachable!("segment")),
                address: "a".into(),
            },
        })
        .unwrap_or_else(|_| unreachable!("sample"))
    }

    fn def(t: DataType) -> MetricDef {
        MetricDef {
            name: "speed".into(),
            data_type: t,
            unit: Some("rpm".into()),
            description: Some("Spindle".into()),
            range: Some((Some(0.0), Some(3000.0))),
        }
    }

    fn mapped(t: DataType, v: Value) -> (u32, M) {
        let m = data_metric(&def(t), 1, &sample(Some(v), Quality::Good), false)
            .unwrap_or_else(|e| unreachable!("{e}"));
        (
            m.datatype.unwrap_or(0),
            m.value.unwrap_or_else(|| unreachable!("value")),
        )
    }

    #[test]
    fn scalars_map_as_the_table_says() {
        assert_eq!(
            mapped(DataType::Bool, Value::Bool(true)),
            (dt::BOOLEAN, M::BooleanValue(true))
        );
        assert_eq!(
            mapped(DataType::Int8, Value::I8(-1)),
            (dt::INT8, M::IntValue(u32::MAX))
        );
        assert_eq!(
            mapped(DataType::Int16, Value::I16(-2)),
            (dt::INT16, M::IntValue(0xFFFF_FFFE))
        );
        assert_eq!(
            mapped(DataType::Int32, Value::I32(i32::MIN)),
            (dt::INT32, M::IntValue(0x8000_0000))
        );
        assert_eq!(
            mapped(DataType::Int64, Value::I64(-1)),
            (dt::INT64, M::LongValue(u64::MAX))
        );
        assert_eq!(
            mapped(DataType::UInt8, Value::U8(255)),
            (dt::UINT8, M::IntValue(255))
        );
        assert_eq!(
            mapped(DataType::UInt16, Value::U16(65535)),
            (dt::UINT16, M::IntValue(65535))
        );
        assert_eq!(
            mapped(DataType::UInt32, Value::U32(u32::MAX)),
            (dt::UINT32, M::IntValue(u32::MAX))
        );
        assert_eq!(
            mapped(DataType::UInt64, Value::U64(u64::MAX)),
            (dt::UINT64, M::LongValue(u64::MAX))
        );
        assert_eq!(
            mapped(DataType::Float32, Value::F32(1.5)),
            (dt::FLOAT, M::FloatValue(1.5))
        );
        assert_eq!(
            mapped(DataType::Float64, Value::F64(2.5)),
            (dt::DOUBLE, M::DoubleValue(2.5))
        );
        assert_eq!(
            mapped(DataType::String, Value::String("x".into())),
            (dt::STRING, M::StringValue("x".into()))
        );
        assert_eq!(
            mapped(DataType::Bytes, Value::Bytes(vec![1, 2])),
            (dt::BYTES, M::BytesValue(vec![1, 2]))
        );
        let json = serde_json::json!({"a": 1});
        assert_eq!(
            mapped(DataType::Json, Value::Json(json)),
            (dt::STRING, M::StringValue(r#"{"a":1}"#.into()))
        );
    }

    #[test]
    fn datetime_is_milliseconds() {
        let t = UtcTime::from_unix_nanos(1_700_000_000_999_999_999)
            .unwrap_or_else(|_| unreachable!("t"));
        assert_eq!(
            mapped(DataType::DateTime, Value::DateTime(t)),
            (dt::DATETIME, M::LongValue(1_700_000_000_999))
        );
    }

    fn arr(item: DataType, items: Vec<Value>) -> (DataType, Value) {
        let a = ArrayValue::new(item.clone(), items).unwrap_or_else(|_| unreachable!("array"));
        (DataType::Array(Box::new(item)), Value::Array(a))
    }

    #[test]
    fn arrays_are_packed_little_endian() {
        let (t, v) = arr(DataType::Int16, vec![Value::I16(1), Value::I16(-2)]);
        assert_eq!(
            mapped(t, v),
            (dt::INT16_ARRAY, M::BytesValue(vec![1, 0, 0xFE, 0xFF]))
        );
        let (t, v) = arr(DataType::Float32, vec![Value::F32(1.0)]);
        assert_eq!(
            mapped(t, v),
            (
                dt::FLOAT_ARRAY,
                M::BytesValue(1.0f32.to_le_bytes().to_vec())
            )
        );
        let (t, v) = arr(DataType::UInt8, vec![Value::U8(7), Value::U8(8)]);
        assert_eq!(mapped(t, v), (dt::UINT8_ARRAY, M::BytesValue(vec![7, 8])));
        let (t, v) = arr(
            DataType::String,
            vec![Value::String("ab".into()), Value::String("c".into())],
        );
        assert_eq!(
            mapped(t, v),
            (dt::STRING_ARRAY, M::BytesValue(b"ab\0c\0".to_vec()))
        );
        let ms = UtcTime::from_unix_nanos(2_000_000).unwrap_or_else(|_| unreachable!("t"));
        let (t, v) = arr(DataType::DateTime, vec![Value::DateTime(ms)]);
        assert_eq!(
            mapped(t, v),
            (
                dt::DATETIME_ARRAY,
                M::BytesValue(2i64.to_le_bytes().to_vec())
            )
        );
        let bools = (0..9).map(|i| Value::Bool(i == 0 || i == 8)).collect();
        let (t, v) = arr(DataType::Bool, bools);
        assert_eq!(
            mapped(t, v),
            (
                dt::BOOLEAN_ARRAY,
                M::BytesValue(vec![9, 0, 0, 0, 0x80, 0x80])
            )
        );
    }

    #[test]
    fn json_arrays_have_no_code() {
        assert!(datatype_of(&DataType::Array(Box::new(DataType::Json))).is_err());
        assert!(datatype_of(&DataType::Array(Box::new(DataType::Bytes))).is_err());
    }

    fn quality_of(m: &Metric) -> u32 {
        let p = m
            .properties
            .as_ref()
            .unwrap_or_else(|| unreachable!("properties"));
        let i = p
            .keys
            .iter()
            .position(|k| k == "Quality")
            .unwrap_or_else(|| unreachable!("quality"));
        match p.values[i].value {
            Some(property_value::Value::IntValue(v)) => v,
            _ => unreachable!("int quality"),
        }
    }

    #[test]
    fn quality_codes_and_bad_is_null() {
        let d = def(DataType::Float64);
        let good = data_metric(&d, 1, &sample(Some(Value::F64(1.0)), Quality::Good), false)
            .unwrap_or_default();
        assert_eq!(quality_of(&good), 192);
        let unc = data_metric(
            &d,
            1,
            &sample(Some(Value::F64(f64::NAN)), Quality::Uncertain),
            false,
        )
        .unwrap_or_default();
        assert_eq!(quality_of(&unc), 64);
        assert!(unc.value.is_some() && unc.is_null.is_none());
        let bad = data_metric(&d, 1, &sample(None, Quality::Bad), false).unwrap_or_default();
        assert_eq!(quality_of(&bad), 0);
        assert_eq!((bad.is_null, bad.value), (Some(true), None));
        assert_eq!(bad.datatype, Some(dt::DOUBLE));
    }

    #[test]
    fn data_metric_has_alias_not_name_and_the_historical_flag() {
        let d = def(DataType::Float64);
        let s = sample(Some(Value::F64(1.0)), Quality::Good);
        let live = data_metric(&d, 7, &s, false).unwrap_or_default();
        assert_eq!(
            (live.name, live.alias, live.is_historical),
            (None, Some(7), None)
        );
        assert_eq!(live.timestamp, Some(1_700_000_000_123));
        assert_eq!(live.metadata, None);
        let old = data_metric(&d, 7, &s, true).unwrap_or_default();
        assert_eq!(old.is_historical, Some(true));
    }

    #[test]
    fn birth_carries_name_alias_unit_range_and_description() {
        let d = def(DataType::Float64);
        let s = sample(Some(Value::F64(4.0)), Quality::Good);
        let m = birth_metric(&d, 3, Some(&s)).unwrap_or_default();
        assert_eq!((m.name.as_deref(), m.alias), (Some("speed"), Some(3)));
        let p = m.properties.unwrap_or_default();
        assert_eq!(
            p.keys,
            ["Quality", "engUnit", "engLow", "engHigh", "Documentation"]
        );
        assert_eq!(p.values.len(), p.keys.len());
        assert_eq!(
            m.metadata.and_then(|x| x.description).as_deref(),
            Some("Spindle")
        );
        assert_eq!(m.value, Some(M::DoubleValue(4.0)));
    }

    #[test]
    fn birth_without_a_sample_is_null_and_bad() {
        let m = birth_metric(&def(DataType::Int32), 1, None).unwrap_or_default();
        assert_eq!(
            (m.is_null, m.value.is_none(), quality_of(&m)),
            (Some(true), true, 0)
        );
        assert_eq!(m.datatype, Some(dt::INT32));
    }

    #[test]
    fn a_value_of_the_wrong_type_is_an_error() {
        let s = sample(Some(Value::I32(1)), Quality::Good);
        assert!(matches!(
            data_metric(&def(DataType::Float64), 1, &s, false),
            Err(MapError::TypeMismatch { .. })
        ));
    }

    #[test]
    fn times_before_1970_become_zero() {
        let t = UtcTime::from_unix_nanos(-5_000_000).unwrap_or_else(|_| unreachable!("t"));
        assert_eq!(millis(t), 0);
    }
}
