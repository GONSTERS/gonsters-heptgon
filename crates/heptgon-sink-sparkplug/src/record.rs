//! What the Sparkplug sink stores in its queue (ADR-0010, ADR-0014).
//!
//! The queue belongs to this sink alone (FR-S06). A record holds the canonical reading and what
//! is needed to route it, not protobuf: Sparkplug `seq` and aliases exist only inside one MQTT
//! session, so the message can only be built when it is sent. Whether it is historical is also
//! decided then.
//!
//! ```text
//! version u8 | ep u64 | seq u64 | device_len u16 | device | metric_len u16 | metric
//!            | quality u8 | ts_ms u64 | value
//! value = tag u8 | body        (tags below; lengths are u32, numbers big-endian)
//! ```

use heptgon_core::quality::Quality;
use heptgon_core::time::UtcTime;
use heptgon_core::value::{ArrayValue, DataType, Value};

use crate::mapping::Reading;

const VERSION: u8 = 1;

const NONE: u8 = 0;
const BOOL: u8 = 1;
const I8: u8 = 2;
const I16: u8 = 3;
const I32: u8 = 4;
const I64: u8 = 5;
const U8: u8 = 6;
const U16: u8 = 7;
const U32: u8 = 8;
const U64: u8 = 9;
const F32: u8 = 10;
const F64: u8 = 11;
const STRING: u8 = 12;
const BYTES: u8 = 13;
const DATETIME: u8 = 14;
const JSON: u8 = 15;
const ARRAY: u8 = 16;

/// A decoded queue record.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    /// The daemon epoch of the sample (ADR-0007).
    pub ep: u64,
    /// The per-point sequence number.
    pub seq: u64,
    /// The device id.
    pub device: String,
    /// The metric name.
    pub metric: String,
    /// The value, quality and time.
    pub reading: Reading,
}

fn quality_code(q: Quality) -> u8 {
    match q {
        Quality::Good => 0,
        Quality::Uncertain => 1,
        Quality::Bad => 2,
    }
}

fn quality_from(code: u8) -> Option<Quality> {
    Some(match code {
        0 => Quality::Good,
        1 => Quality::Uncertain,
        2 => Quality::Bad,
        _ => return None,
    })
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    let len = u16::try_from(s.len()).unwrap_or(u16::MAX);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&s.as_bytes()[..usize::from(len)]);
}

fn put_blob(out: &mut Vec<u8>, b: &[u8]) {
    out.extend_from_slice(&u32::try_from(b.len()).unwrap_or(u32::MAX).to_be_bytes());
    out.extend_from_slice(b);
}

fn millis(t: UtcTime) -> i64 {
    i64::try_from(t.unix_nanos().div_euclid(1_000_000)).unwrap_or(0)
}

fn tag_of(t: &DataType) -> u8 {
    match t {
        DataType::Bool => BOOL,
        DataType::Int8 => I8,
        DataType::Int16 => I16,
        DataType::Int32 => I32,
        DataType::Int64 => I64,
        DataType::UInt8 => U8,
        DataType::UInt16 => U16,
        DataType::UInt32 => U32,
        DataType::UInt64 => U64,
        DataType::Float32 => F32,
        DataType::Float64 => F64,
        DataType::String => STRING,
        DataType::Bytes => BYTES,
        DataType::DateTime => DATETIME,
        DataType::Json => JSON,
        DataType::Array(_) => ARRAY,
    }
}

fn type_of(tag: u8) -> Option<DataType> {
    Some(match tag {
        BOOL => DataType::Bool,
        I8 => DataType::Int8,
        I16 => DataType::Int16,
        I32 => DataType::Int32,
        I64 => DataType::Int64,
        U8 => DataType::UInt8,
        U16 => DataType::UInt16,
        U32 => DataType::UInt32,
        U64 => DataType::UInt64,
        F32 => DataType::Float32,
        F64 => DataType::Float64,
        STRING => DataType::String,
        BYTES => DataType::Bytes,
        DATETIME => DataType::DateTime,
        JSON => DataType::Json,
        _ => return None,
    })
}

fn put_value(out: &mut Vec<u8>, v: &Value) {
    match v {
        Value::Bool(x) => out.extend_from_slice(&[BOOL, u8::from(*x)]),
        Value::I8(x) => {
            out.push(I8);
            out.extend_from_slice(&x.to_be_bytes());
        }
        Value::I16(x) => {
            out.push(I16);
            out.extend_from_slice(&x.to_be_bytes());
        }
        Value::I32(x) => {
            out.push(I32);
            out.extend_from_slice(&x.to_be_bytes());
        }
        Value::I64(x) => {
            out.push(I64);
            out.extend_from_slice(&x.to_be_bytes());
        }
        Value::U8(x) => {
            out.push(U8);
            out.extend_from_slice(&x.to_be_bytes());
        }
        Value::U16(x) => {
            out.push(U16);
            out.extend_from_slice(&x.to_be_bytes());
        }
        Value::U32(x) => {
            out.push(U32);
            out.extend_from_slice(&x.to_be_bytes());
        }
        Value::U64(x) => {
            out.push(U64);
            out.extend_from_slice(&x.to_be_bytes());
        }
        Value::F32(x) => {
            out.push(F32);
            out.extend_from_slice(&x.to_bits().to_be_bytes());
        }
        Value::F64(x) => {
            out.push(F64);
            out.extend_from_slice(&x.to_bits().to_be_bytes());
        }
        Value::String(x) => {
            out.push(STRING);
            put_blob(out, x.as_bytes());
        }
        Value::Bytes(x) => {
            out.push(BYTES);
            put_blob(out, x);
        }
        Value::DateTime(x) => {
            out.push(DATETIME);
            out.extend_from_slice(&millis(*x).to_be_bytes());
        }
        Value::Json(x) => {
            out.push(JSON);
            put_blob(out, x.to_string().as_bytes());
        }
        Value::Array(a) => {
            out.push(ARRAY);
            out.push(tag_of(a.item_type()));
            out.extend_from_slice(
                &u32::try_from(a.items().len())
                    .unwrap_or(u32::MAX)
                    .to_be_bytes(),
            );
            for item in a.items() {
                put_value(out, item);
            }
        }
    }
}

/// Encodes a sample's reading for the queue.
#[must_use]
pub fn encode(ep: u64, seq: u64, device: &str, metric: &str, reading: &Reading) -> Vec<u8> {
    let mut out = Vec::with_capacity(48 + device.len() + metric.len());
    out.push(VERSION);
    out.extend_from_slice(&ep.to_be_bytes());
    out.extend_from_slice(&seq.to_be_bytes());
    put_str(&mut out, device);
    put_str(&mut out, metric);
    out.push(quality_code(reading.quality));
    out.extend_from_slice(&reading.ts_ms.to_be_bytes());
    match &reading.value {
        Some(v) => put_value(&mut out, v),
        None => out.push(NONE),
    }
    out
}

/// A cursor that never panics: every read is bounds checked.
struct Cur<'a>(&'a [u8]);

impl<'a> Cur<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }
    fn arr<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.arr::<1>()?[0])
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(self.arr()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.arr()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_be_bytes(self.arr()?))
    }
    fn str(&mut self) -> Option<String> {
        let n = usize::from(self.u16()?);
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }
    fn blob(&mut self) -> Option<&'a [u8]> {
        let n = usize::try_from(self.u32()?).ok()?;
        self.take(n)
    }
}

fn get_scalar(c: &mut Cur<'_>, tag: u8) -> Option<Value> {
    Some(match tag {
        BOOL => Value::Bool(c.u8()? != 0),
        I8 => Value::I8(i8::from_be_bytes(c.arr()?)),
        I16 => Value::I16(i16::from_be_bytes(c.arr()?)),
        I32 => Value::I32(i32::from_be_bytes(c.arr()?)),
        I64 => Value::I64(i64::from_be_bytes(c.arr()?)),
        U8 => Value::U8(c.u8()?),
        U16 => Value::U16(c.u16()?),
        U32 => Value::U32(c.u32()?),
        U64 => Value::U64(c.u64()?),
        F32 => Value::F32(f32::from_bits(c.u32()?)),
        F64 => Value::F64(f64::from_bits(c.u64()?)),
        STRING => Value::String(String::from_utf8(c.blob()?.to_vec()).ok()?),
        BYTES => Value::Bytes(c.blob()?.to_vec()),
        DATETIME => {
            let ms = i64::from_be_bytes(c.arr()?);
            Value::DateTime(UtcTime::from_unix_nanos(i128::from(ms) * 1_000_000).ok()?)
        }
        JSON => Value::Json(serde_json::from_slice(c.blob()?).ok()?),
        _ => return None,
    })
}

fn get_value(c: &mut Cur<'_>) -> Option<Option<Value>> {
    let tag = c.u8()?;
    if tag == NONE {
        return Some(None);
    }
    if tag != ARRAY {
        return get_scalar(c, tag).map(Some);
    }
    let item_type = type_of(c.u8()?)?;
    let count = usize::try_from(c.u32()?).ok()?;
    // Every item takes at least one byte, so a count beyond what is left is damage, not data.
    if count > c.0.len() {
        return None;
    }
    let mut items = Vec::with_capacity(count);
    for _ in 0..count {
        let tag = c.u8()?;
        items.push(get_scalar(c, tag)?);
    }
    Some(Some(Value::Array(ArrayValue::new(item_type, items).ok()?)))
}

/// Decodes a record. `None` for anything that is not a version 1 record.
#[must_use]
pub fn decode(bytes: &[u8]) -> Option<Record> {
    let mut c = Cur(bytes);
    if c.u8()? != VERSION {
        return None;
    }
    let ep = c.u64()?;
    let seq = c.u64()?;
    let device = c.str()?;
    let metric = c.str()?;
    let quality = quality_from(c.u8()?)?;
    let ts_ms = c.u64()?;
    let value = get_value(&mut c)?;
    if !c.0.is_empty() {
        return None;
    }
    Some(Record {
        ep,
        seq,
        device,
        metric,
        reading: Reading {
            value,
            quality,
            ts_ms,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(value: Option<Value>, quality: Quality) -> Reading {
        Reading {
            value,
            quality,
            ts_ms: 1_700_000_000_123,
        }
    }

    fn round(value: Option<Value>, quality: Quality) -> Record {
        let r = reading(value, quality);
        let bytes = encode(7, 9, "line1.press", "speed", &r);
        decode(&bytes).unwrap_or_else(|| unreachable!("decodes"))
    }

    #[test]
    fn every_scalar_round_trips() {
        let t = UtcTime::from_unix_nanos(1_700_000_000_123_000_000)
            .unwrap_or_else(|_| unreachable!("t"));
        let values = [
            Value::Bool(true),
            Value::I8(-8),
            Value::I16(-16),
            Value::I32(i32::MIN),
            Value::I64(i64::MIN),
            Value::U8(255),
            Value::U16(65535),
            Value::U32(u32::MAX),
            Value::U64(u64::MAX),
            Value::F32(1.5),
            Value::F64(-2.25),
            Value::String("häl".into()),
            Value::Bytes(vec![0, 255, 1]),
            Value::DateTime(t),
            Value::Json(serde_json::json!({"a": [1, 2]})),
        ];
        for v in values {
            let got = round(Some(v.clone()), Quality::Good);
            assert_eq!(got.reading.value, Some(v));
            assert_eq!((got.ep, got.seq), (7, 9));
            assert_eq!(
                (got.device.as_str(), got.metric.as_str()),
                ("line1.press", "speed")
            );
            assert_eq!(got.reading.ts_ms, 1_700_000_000_123);
        }
    }

    #[test]
    fn non_finite_floats_survive() {
        let got = round(Some(Value::F64(f64::NAN)), Quality::Uncertain);
        assert!(matches!(got.reading.value, Some(Value::F64(x)) if x.is_nan()));
        assert_eq!(got.reading.quality, Quality::Uncertain);
    }

    #[test]
    fn arrays_including_empty_ones_round_trip() {
        let a = ArrayValue::new(DataType::Int16, vec![Value::I16(1), Value::I16(-2)])
            .unwrap_or_else(|_| unreachable!("array"));
        let e =
            ArrayValue::new(DataType::String, Vec::new()).unwrap_or_else(|_| unreachable!("array"));
        for arr in [a, e] {
            let got = round(Some(Value::Array(arr.clone())), Quality::Good);
            assert_eq!(got.reading.value, Some(Value::Array(arr)));
        }
    }

    #[test]
    fn bad_samples_carry_no_value() {
        let got = round(None, Quality::Bad);
        assert_eq!(
            (got.reading.value, got.reading.quality),
            (None, Quality::Bad)
        );
    }

    #[test]
    fn damage_is_rejected_not_panicked_on() {
        let good = encode(
            1,
            2,
            "d",
            "m",
            &reading(Some(Value::String("abc".into())), Quality::Good),
        );
        assert!(decode(&good).is_some());
        for cut in 0..good.len() {
            assert!(decode(&good[..cut]).is_none(), "cut at {cut}");
        }
        let mut longer = good.clone();
        longer.push(0);
        assert!(decode(&longer).is_none(), "trailing bytes");
        let mut v2 = good.clone();
        v2[0] = 2;
        assert!(decode(&v2).is_none(), "unknown version");
        assert!(decode(&[]).is_none());
        // An array that claims more items than there are bytes.
        let mut huge = encode(1, 2, "d", "m", &reading(None, Quality::Bad));
        huge.pop();
        huge.extend_from_slice(&[ARRAY, I8, 0xff, 0xff, 0xff, 0xff]);
        assert!(decode(&huge).is_none());
    }
}
