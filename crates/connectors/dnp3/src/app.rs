//! Application layer: the class 0 READ, the confirm, and the static objects of a response.
//! The only function codes this module can produce are CONFIRM (0) and READ (1) (FR-M07).

use std::collections::HashMap;

use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};

const CONFIRM: u8 = 0x00;
const READ: u8 = 0x01;
pub(crate) const RESPONSE: u8 = 0x81;
pub(crate) const UNSOLICITED: u8 = 0x82;
pub(crate) const FIR: u8 = 0x80;
pub(crate) const FIN: u8 = 0x40;
pub(crate) const CON: u8 = 0x20;
const UNS: u8 = 0x10;

/// Reads all static data: class 0 (group 60 variation 1, all objects).
pub(crate) fn read_class0(sequence: u8) -> [u8; 5] {
    [FIR | FIN | (sequence & 0x0F), READ, 0x3C, 0x01, 0x06]
}

/// Acknowledges a fragment that asked for it.
pub(crate) fn confirm(control: u8) -> [u8; 2] {
    [FIR | FIN | (control & (UNS | 0x0F)), CONFIRM]
}

/// Kind of point, by object group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    BinaryInput,
    BinaryOutput,
    Counter,
    AnalogInput,
    AnalogOutput,
}

impl Kind {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "bi" => Self::BinaryInput,
            "bo" => Self::BinaryOutput,
            "counter" => Self::Counter,
            "ai" => Self::AnalogInput,
            "ao" => Self::AnalogOutput,
            _ => return None,
        })
    }
}

/// `bi:0`, `ai:12`, `counter:3`, `bo:1`, `ao:2`.
pub(crate) fn parse_address(text: &str) -> Option<(Kind, u32)> {
    let (kind, index) = text.trim().split_once(':')?;
    Some((Kind::parse(kind)?, index.parse::<u16>().ok()?.into()))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Raw {
    Bit(bool),
    Int(i64),
    Float(f64),
}

/// A point as the outstation sent it. `flags` is `None` for variations without them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Point {
    pub(crate) raw: Raw,
    pub(crate) flags: Option<u8>,
}

/// How one object of a variation is laid out after the optional flag byte.
#[derive(Debug, Clone, Copy)]
enum Layout {
    /// Bits packed eight to a byte.
    PackedBits,
    /// Two bits per point (double-bit inputs); read past only.
    PackedPairs,
    /// The flag byte holds the state.
    FlagState,
    U16,
    U32,
    I16,
    I32,
    F32,
    F64,
}

/// Layout, whether a flag byte comes first, bytes of time that follow.
fn layout(group: u8, variation: u8) -> Option<(Layout, bool, usize)> {
    use Layout::{F32, F64, FlagState, I16, I32, PackedBits, PackedPairs, U16, U32};
    Some(match (group, variation) {
        (1 | 10, 1) => (PackedBits, false, 0),
        (1 | 10, 2) | (3, 2) => (FlagState, false, 0),
        (3, 1) => (PackedPairs, false, 0),
        (20, 1) | (21, 1) => (U32, true, 0),
        (20, 2) | (21, 2) => (U16, true, 0),
        (20, 5) | (21, 9) => (U32, false, 0),
        (20, 6) | (21, 10) => (U16, false, 0),
        (21, 5) => (U32, true, 6),
        (21, 6) => (U16, true, 6),
        (30, 1) | (31, 1) | (40, 1) => (I32, true, 0),
        (30, 2) | (31, 2) | (40, 2) => (I16, true, 0),
        (30, 3) | (31, 5) => (I32, false, 0),
        (30, 4) | (31, 6) => (I16, false, 0),
        (30, 5) | (31, 7) | (40, 3) => (F32, true, 0),
        (30, 6) | (31, 8) | (40, 4) => (F64, true, 0),
        (31, 3) => (I32, true, 6),
        (31, 4) => (I16, true, 6),
        _ => return None,
    })
}

fn kind_of(group: u8) -> Option<Kind> {
    Some(match group {
        1 => Kind::BinaryInput,
        10 => Kind::BinaryOutput,
        20 => Kind::Counter,
        30 => Kind::AnalogInput,
        40 => Kind::AnalogOutput,
        _ => return None,
    })
}

fn take<'a>(data: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let head = data.get(..n)?;
    *data = &data[n..];
    Some(head)
}

fn little(bytes: &[u8]) -> u64 {
    bytes.iter().rev().fold(0, |a, b| a << 8 | u64::from(*b))
}

fn one(data: &mut &[u8], layout: Layout, flagged: bool, time: usize) -> Option<Point> {
    let flags = if flagged {
        Some(take(data, 1)?[0])
    } else {
        None
    };
    let (raw, flags) = match layout {
        Layout::FlagState => {
            let b = take(data, 1)?[0];
            (Raw::Bit(b & 0x80 != 0), Some(b & 0x7F))
        }
        Layout::U16 => (Raw::Int(little(take(data, 2)?) as i64), flags),
        Layout::U32 => (Raw::Int(little(take(data, 4)?) as i64), flags),
        Layout::I16 => (
            Raw::Int(i64::from(little(take(data, 2)?) as u16 as i16)),
            flags,
        ),
        Layout::I32 => (
            Raw::Int(i64::from(little(take(data, 4)?) as u32 as i32)),
            flags,
        ),
        Layout::F32 => (
            Raw::Float(f32::from_bits(little(take(data, 4)?) as u32).into()),
            flags,
        ),
        Layout::F64 => (Raw::Float(f64::from_bits(little(take(data, 8)?))), flags),
        Layout::PackedBits | Layout::PackedPairs => return None,
    };
    take(data, time)?;
    Some(Point { raw, flags })
}

/// Adds the points of the objects in `data`. `false` means parsing stopped at something unknown
/// or cut short; what came before is kept.
pub(crate) fn parse_objects(mut data: &[u8], out: &mut HashMap<(Kind, u32), Point>) -> bool {
    while !data.is_empty() {
        if parse_header(&mut data, out).is_none() {
            return false;
        }
    }
    true
}

fn parse_header(data: &mut &[u8], out: &mut HashMap<(Kind, u32), Point>) -> Option<()> {
    let head = take(data, 3)?;
    let (group, variation, qualifier) = (head[0], head[1], head[2]);
    let (layout, flagged, time) = layout(group, variation)?;
    // Qualifier: a start and stop index, or a count with an index before each object.
    let (start, count, prefix) = match qualifier {
        0x00 | 0x01 => {
            let n = if qualifier == 0x00 { 1 } else { 2 };
            let start = little(take(data, n)?) as u32;
            let stop = little(take(data, n)?) as u32;
            (start, stop.checked_sub(start)? + 1, 0)
        }
        0x17 => (0, u32::from(take(data, 1)?[0]), 1),
        0x28 => (0, little(take(data, 2)?) as u32, 2),
        _ => return None,
    };
    if count > 65_536 {
        return None;
    }
    let kind = kind_of(group);
    match layout {
        Layout::PackedBits | Layout::PackedPairs => {
            if prefix != 0 {
                return None;
            }
            let bits = if matches!(layout, Layout::PackedBits) {
                1
            } else {
                2
            };
            let bytes = take(data, (count as usize * bits).div_ceil(8))?;
            if let (Some(kind), 1) = (kind, bits) {
                for i in 0..count {
                    let on = bytes[i as usize / 8] >> (i % 8) & 1 == 1;
                    let p = Point {
                        raw: Raw::Bit(on),
                        flags: None,
                    };
                    out.insert((kind, start + i), p);
                }
            }
        }
        _ => {
            for i in 0..count {
                let index = match prefix {
                    0 => start + i,
                    n => little(take(data, n)?) as u32,
                };
                let point = one(data, layout, flagged, time)?;
                if let Some(kind) = kind {
                    out.insert((kind, index), point);
                }
            }
        }
    }
    Some(())
}

const ONLINE: u8 = 0x01;
const RESTART: u8 = 0x02;
const COMM_LOST: u8 = 0x04;
/// Remote forced, local forced, chatter or over-range.
const DOUBTFUL: u8 = 0x08 | 0x10 | 0x20;

/// Quality from the object flags: `Err` when the value must not be used.
pub(crate) fn quality(flags: Option<u8>) -> Result<Quality, QualityReason> {
    match flags {
        None => Ok(Quality::Good),
        Some(f) if f & COMM_LOST != 0 => Err(QualityReason::CommFailure),
        Some(f) if f & ONLINE == 0 || f & RESTART != 0 => Err(QualityReason::SourceReported),
        Some(f) if f & DOUBTFUL != 0 => Ok(Quality::Uncertain),
        Some(_) => Ok(Quality::Good),
    }
}

/// Turns a value into the declared type; `None` when it does not fit.
pub(crate) fn convert(raw: Raw, ty: &DataType) -> Option<Value> {
    Some(match (ty, raw) {
        (DataType::Bool, Raw::Bit(b)) => Value::Bool(b),
        (DataType::Int16, Raw::Int(v)) => Value::I16(i16::try_from(v).ok()?),
        (DataType::Int32, Raw::Int(v)) => Value::I32(i32::try_from(v).ok()?),
        (DataType::Int64, Raw::Int(v)) => Value::I64(v),
        (DataType::UInt32, Raw::Int(v)) => Value::U32(u32::try_from(v).ok()?),
        (DataType::Float32, Raw::Float(v)) => {
            let narrow = v as f32;
            if f64::from(narrow) != v && !v.is_nan() {
                return None;
            }
            Value::F32(narrow)
        }
        (DataType::Float64, Raw::Float(v)) => Value::F64(v),
        // Many outstations send analogs as integers by default; take them when nothing is lost.
        (DataType::Float32, Raw::Int(v)) if v.unsigned_abs() <= 1 << 24 => Value::F32(v as f32),
        (DataType::Float64, Raw::Int(v)) => Value::F64(f64::from(i32::try_from(v).ok()?)),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn requests_are_only_read_and_confirm() {
        assert_eq!(read_class0(3), [0xC3, 1, 0x3C, 1, 6]);
        assert_eq!(confirm(0xF5), [0xD5, 0]);
    }

    #[test]
    fn objects_parse_with_ranges_prefixes_and_packed_bits() {
        let data = [
            1, 1, 0x00, 0, 2, 0b101, // binary inputs 0..2, packed
            30, 1, 0x00, 4, 4, 0x01, 0xFE, 0xFF, 0xFF, 0xFF, // analog 4 = -2
            20, 1, 0x28, 1, 0, 7, 0, 0x01, 9, 0, 0, 0, // counter 7 = 9
        ];
        let mut out = HashMap::new();
        assert!(parse_objects(&data, &mut out));
        assert_eq!(out[&(Kind::BinaryInput, 1)].raw, Raw::Bit(false));
        assert_eq!(out[&(Kind::BinaryInput, 2)].raw, Raw::Bit(true));
        assert_eq!(out[&(Kind::AnalogInput, 4)].raw, Raw::Int(-2));
        assert_eq!(out[&(Kind::Counter, 7)].raw, Raw::Int(9));
        assert!(!parse_objects(&[99, 1, 0, 0, 0], &mut out));
    }

    #[test]
    fn integers_become_floats_only_when_exact() {
        assert_eq!(
            convert(Raw::Int(-1234), &DataType::Float32),
            Some(Value::F32(-1234.0))
        );
        assert_eq!(convert(Raw::Int((1 << 24) + 1), &DataType::Float32), None);
        assert_eq!(convert(Raw::Float(1.5), &DataType::Int32), None);
    }

    #[test]
    fn flags_decide_quality() {
        assert_eq!(quality(Some(ONLINE)), Ok(Quality::Good));
        assert_eq!(quality(Some(ONLINE | 0x10)), Ok(Quality::Uncertain));
        assert_eq!(quality(Some(0)), Err(QualityReason::SourceReported));
        assert_eq!(
            quality(Some(ONLINE | COMM_LOST)),
            Err(QualityReason::CommFailure)
        );
    }

    proptest! {
        #[test]
        fn random_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..128)) {
            let _ = parse_objects(&data, &mut HashMap::new());
        }
    }
}
