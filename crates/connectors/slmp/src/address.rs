//! Point addresses in Mitsubishi notation and the decoding of what was read.
//!
//! Syntax (case does not matter): word devices `D100`, `W1F`, `R10`, `ZR100000`, `SD203`, `TN0`,
//! `CN0`; bit devices `M20`, `X1F`, `Y10`, `B0A`, `L5`; a bit of a word `D100.A` (0 to F); a text
//! `D200/16` (16 bytes, low byte of each word first). `X`, `Y`, `B` and `W` are numbered in
//! hexadecimal (`X` and `Y` in octal on iQ-F, see [`XyRadix`]).

use heptgon_core::value::{DataType, Value};

/// How `X` and `Y` device numbers are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum XyRadix {
    /// Q, L, iQ-R.
    #[default]
    Hex,
    /// iQ-F (FX5).
    Octal,
}

/// A device family with its binary device code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Device {
    pub(crate) code: u8,
    /// Addressed in bits (else in words).
    pub(crate) bit: bool,
}

/// How to interpret what was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Bit,
    WordBit(u8),
    I16,
    U16,
    I32,
    U32,
    F32,
    Text(u16),
}

/// Where a point lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) device: Device,
    pub(crate) head: u32,
    /// Device points to read (bits for bit devices, words otherwise).
    pub(crate) len: u16,
    pub(crate) kind: Kind,
}

/// Highest device number the 3 byte field carries.
const MAX_NUMBER: u32 = 0x00FF_FFFF;
/// Longest text in bytes.
const MAX_TEXT: u32 = 254;

// Two letter names come first so that `SD1` is not read as `S` and `D1`.
const DEVICES: [(&str, u8, bool); 12] = [
    ("ZR", 0xB0, false),
    ("SD", 0xA9, false),
    ("TN", 0xC2, false),
    ("CN", 0xC5, false),
    ("D", 0xA8, false),
    ("W", 0xB4, false),
    ("R", 0xAF, false),
    ("M", 0x90, true),
    ("X", 0x9C, true),
    ("Y", 0x9D, true),
    ("B", 0xA0, true),
    ("L", 0x92, true),
];

fn number(s: &str, radix: u32, what: &str) -> Result<u32, String> {
    if s.is_empty() || !s.chars().all(|c| c.is_digit(radix)) {
        return Err(format!("{what} '{s}' is not a base {radix} number"));
    }
    u32::from_str_radix(s, radix).map_err(|_| format!("{what} '{s}' is too large"))
}

/// Parses an address for a point of type `ty`.
pub(crate) fn parse(address: &str, ty: &DataType, xy: XyRadix) -> Result<Target, String> {
    let upper = address.trim().to_ascii_uppercase();
    let (body, text) = match upper.split_once('/') {
        Some((b, n)) => (b, Some(number(n, 10, "text length")?)),
        None => (upper.as_str(), None),
    };
    let (body, word_bit) = match body.split_once('.') {
        Some((b, i)) => {
            let i = number(i, 16, "bit")?;
            if i > 15 {
                return Err("the bit of a word is 0 to F".into());
            }
            (b, Some(i as u8))
        }
        None => (body, None),
    };
    let (name, code, bit, rest) = DEVICES
        .iter()
        .find_map(|(n, c, b)| body.strip_prefix(n).map(|r| (*n, *c, *b, r)))
        .ok_or("an address starts with D, W, R, ZR, SD, TN, CN, M, X, Y, B or L")?;
    let radix = match name {
        "X" | "Y" if xy == XyRadix::Octal => 8,
        "X" | "Y" | "B" | "W" => 16,
        _ => 10,
    };
    let head = number(rest, radix, "device number")?;
    let kind = match (bit, word_bit, ty) {
        (true, None, DataType::Bool) => Kind::Bit,
        (false, Some(i), DataType::Bool) => Kind::WordBit(i),
        (false, None, DataType::Int16) => Kind::I16,
        (false, None, DataType::UInt16) => Kind::U16,
        (false, None, DataType::Int32) => Kind::I32,
        (false, None, DataType::UInt32) => Kind::U32,
        (false, None, DataType::Float32) => Kind::F32,
        (false, None, DataType::String) => {
            let n = text
                .filter(|n| (1..=MAX_TEXT).contains(n))
                .ok_or("a text point needs a length: D200/16 (1 to 254 bytes)")?;
            Kind::Text(n as u16)
        }
        _ => {
            return Err(format!(
                "type {ty} does not fit '{address}' (bit devices and D100.3 are bool; word devices int16, uint16, int32, uint32, float32, string)"
            ));
        }
    };
    if text.is_some() && !matches!(kind, Kind::Text(_)) {
        return Err("/length is only for text points".into());
    }
    let len = match kind {
        Kind::Bit | Kind::WordBit(_) | Kind::I16 | Kind::U16 => 1,
        Kind::I32 | Kind::U32 | Kind::F32 => 2,
        Kind::Text(n) => n.div_ceil(2),
    };
    // Timers and counters are one word each: two of them are not one 32 bit number.
    if matches!(name, "TN" | "CN") && !matches!(kind, Kind::I16 | Kind::U16) {
        return Err(format!("{name} is int16 or uint16"));
    }
    if head > MAX_NUMBER - u32::from(len - 1) {
        return Err("device number is out of range".into());
    }
    Ok(Target {
        device: Device { code, bit },
        head,
        len,
        kind,
    })
}

/// Turns the device points of a target into a value. Bit devices arrive as one 0 or 1 per point.
/// `Err(())` means the data is short or not valid for the type.
pub(crate) fn decode(t: &Target, points: &[u16]) -> Result<Value, ()> {
    let p = points.get(..usize::from(t.len)).ok_or(())?;
    let double = || u32::from(p[0]) | u32::from(p[1]) << 16;
    Ok(match t.kind {
        Kind::Bit => Value::Bool(p[0] != 0),
        Kind::WordBit(i) => Value::Bool(p[0] >> i & 1 == 1),
        Kind::I16 => Value::I16(p[0] as i16),
        Kind::U16 => Value::U16(p[0]),
        Kind::I32 => Value::I32(double() as i32),
        Kind::U32 => Value::U32(double()),
        Kind::F32 => Value::F32(f32::from_bits(double())),
        Kind::Text(n) => {
            let bytes: Vec<u8> = p
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .take(usize::from(n))
                .take_while(|b| *b != 0)
                .collect();
            Value::String(String::from_utf8(bytes).map_err(|_| ())?)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(a: &str, t: DataType) -> Target {
        parse(a, &t, XyRadix::Hex).unwrap_or_else(|e| unreachable!("{a}: {e}"))
    }

    #[test]
    fn addresses_parse_with_the_radix_of_the_device() {
        let t = ok("D100", DataType::Float32);
        assert_eq!((t.device.code, t.head, t.len), (0xA8, 100, 2));
        assert_eq!(ok("x1f", DataType::Bool).head, 0x1F);
        assert_eq!(ok("B10", DataType::Bool).head, 16);
        assert_eq!(ok("W1A", DataType::Int16).head, 26);
        assert_eq!(ok("M20", DataType::Bool).head, 20);
        assert_eq!(ok("SD203", DataType::UInt16).device.code, 0xA9);
        assert_eq!(ok("ZR100000", DataType::Int16).head, 100_000);
        assert_eq!(ok("D100.A", DataType::Bool).kind, Kind::WordBit(10));
        assert_eq!(ok("D200/7", DataType::String).len, 4);
        let octal = parse("X20", &DataType::Bool, XyRadix::Octal);
        assert_eq!(octal.map(|t| t.head), Ok(16));
        assert!(parse("X8", &DataType::Bool, XyRadix::Octal).is_err());
    }

    #[test]
    fn wrong_addresses_are_refused() {
        for (a, t) in [
            ("D100", DataType::Bool),
            ("M20", DataType::Int16),
            ("M20.1", DataType::Bool),
            ("D100.10", DataType::Bool),
            ("D1A", DataType::Int16),
            ("D200", DataType::String),
            ("D200/255", DataType::String),
            ("D1/4", DataType::Int16),
            ("TN0", DataType::Int32),
            ("D16777215", DataType::Int32),
            ("Q10", DataType::Bool),
            ("D", DataType::Int16),
            ("D1", DataType::Int64),
        ] {
            assert!(parse(a, &t, XyRadix::Hex).is_err(), "{a} should be refused");
        }
    }

    #[test]
    fn values_decode_low_word_first() {
        let t = ok("D0", DataType::Float32);
        assert_eq!(decode(&t, &[0, 0x4148]), Ok(Value::F32(12.5)));
        let t = ok("D0", DataType::Int16);
        assert_eq!(decode(&t, &[0xFB2E]), Ok(Value::I16(-1234)));
        let t = ok("D0", DataType::UInt32);
        assert_eq!(decode(&t, &[0x2800, 0xEE6B]), Ok(Value::U32(4_000_000_000)));
        let t = ok("D0/5", DataType::String);
        let words = [
            u16::from_le_bytes(*b"he"),
            u16::from_le_bytes(*b"ll"),
            0x006F,
        ];
        assert_eq!(decode(&t, &words), Ok(Value::String("hello".into())));
        assert_eq!(decode(&t, &[0xFFFF, 0, 0]), Err(()));
        assert_eq!(decode(&t, &[0]), Err(()));
    }
}
