//! Point addresses in Mitsubishi notation and the decoding of what was read.
//!
//! Syntax (case does not matter): word devices `D100`, `W1F`, `R10`, `ZR100000`, `SD203`, `TN0`,
//! `CN0`; bit devices `M20`, `X1F`, `Y10`, `B0A`, `L5`; a bit of a word `D100.A` (0 to F); a text
//! `D200/16` (16 bytes, low byte of each word first). `X`, `Y`, `B` and `W` are numbered in
//! hexadecimal (`X` and `Y` in octal on iQ-F, see [`XyRadix`]).

use heptgon_connector_words::Kind;
use heptgon_core::value::DataType;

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
        (false, None, _) => Kind::of_word(ty, text)?,
        _ => {
            return Err(format!(
                "type {ty} does not fit '{address}' (bit devices and D100.3 are bool)"
            ));
        }
    };
    if text.is_some() && !matches!(kind, Kind::Text(_)) {
        return Err("/length is only for text points".into());
    }
    let len = kind.width();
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
}
