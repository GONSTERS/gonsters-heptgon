//! Point addresses in Omron CS/CJ/CP notation.
//!
//! `D100` (or `DM100`), `CIO100`, `W10`, `H5`, `A448`, `E0_100` (extended memory bank 0 to C),
//! `T5` and `C5` (present value of a timer or counter). A bit is `D100.05` (0 to 15). A text is
//! `D200/16` (16 bytes, first character in the high byte).

use heptgon_connector_words::Kind;
use heptgon_core::value::DataType;

/// Where a point lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
    /// FINS memory area code.
    pub(crate) area: u8,
    /// Word address.
    pub(crate) word: u16,
    /// Bit number for a bit read.
    pub(crate) bit: u8,
    pub(crate) kind: Kind,
}

/// Counters share the timer area code and start here.
const COUNTER_BASE: u16 = 0x8000;

fn number(s: &str, radix: u32, what: &str) -> Result<u32, String> {
    if s.is_empty() || !s.chars().all(|c| c.is_digit(radix)) {
        return Err(format!("{what} '{s}' is not a number"));
    }
    u32::from_str_radix(s, radix).map_err(|_| format!("{what} '{s}' is too large"))
}

/// The word and bit area codes of a prefix.
fn area(body: &str) -> Option<(u8, Option<u8>, u16, &str)> {
    if let Some(rest) = body.strip_prefix('E')
        && let Some((bank, rest)) = rest.split_once('_')
    {
        let bank = u8::from_str_radix(bank, 16).ok().filter(|b| *b <= 0x0C)?;
        return Some((0xA0 + bank, Some(0x20 + bank), 0, rest));
    }
    let table: [(&str, u8, Option<u8>, u16); 9] = [
        ("CIO", 0xB0, Some(0x30), 0),
        ("DM", 0x82, Some(0x02), 0),
        ("D", 0x82, Some(0x02), 0),
        ("W", 0xB1, Some(0x31), 0),
        ("H", 0xB2, Some(0x32), 0),
        ("A", 0xB3, Some(0x33), 0),
        ("T", 0x89, None, 0),
        ("C", 0x89, None, COUNTER_BASE),
        ("E", 0x98, Some(0x0A), 0),
    ];
    table
        .iter()
        .find_map(|(p, w, b, base)| body.strip_prefix(p).map(|r| (*w, *b, *base, r)))
}

/// Parses an address for a point of type `ty`.
pub(crate) fn parse(address: &str, ty: &DataType) -> Result<Target, String> {
    let upper = address.trim().to_ascii_uppercase();
    let (body, text) = match upper.split_once('/') {
        Some((b, n)) => (b, Some(number(n, 10, "text length")?)),
        None => (upper.as_str(), None),
    };
    let (body, bit) = match body.split_once('.') {
        Some((b, i)) => {
            let i = number(i, 10, "bit")?;
            if i > 15 {
                return Err("the bit number is 0 to 15".into());
            }
            (b, Some(i as u8))
        }
        None => (body, None),
    };
    let (word_area, bit_area, base, rest) =
        area(body).ok_or("an address starts with D, DM, CIO, W, H, A, E, E<bank>_, T or C")?;
    let word = u16::try_from(number(rest, 10, "word address")?)
        .ok()
        .filter(|w| *w < COUNTER_BASE)
        .ok_or("the word address is 0 to 32767")?;
    let (area, bit, kind) = match bit {
        Some(bit) => {
            if *ty != DataType::Bool || text.is_some() {
                return Err(format!("a bit address is bool, not {ty}"));
            }
            let code = bit_area.ok_or("timers and counters are read as words")?;
            (code, bit, Kind::Bit)
        }
        None => {
            let kind = Kind::of_word(ty, text)?;
            if word_area == 0x89 && !matches!(kind, Kind::I16 | Kind::U16) {
                return Err("a timer or counter is int16 or uint16".into());
            }
            (word_area, 0, kind)
        }
    };
    let word = word + base;
    if u32::from(word) + u32::from(kind.width()) > 0x1_0000 {
        return Err("the word address is out of range".into());
    }
    Ok(Target {
        area,
        word,
        bit,
        kind,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(a: &str, t: DataType) -> Target {
        parse(a, &t).unwrap_or_else(|e| unreachable!("{a}: {e}"))
    }

    #[test]
    fn addresses_parse() {
        let t = ok("D100", DataType::Float32);
        assert_eq!((t.area, t.word), (0x82, 100));
        assert_eq!(ok("dm5", DataType::Int16).area, 0x82);
        assert_eq!(ok("CIO0.05", DataType::Bool).area, 0x30);
        assert_eq!(ok("W10.15", DataType::Bool).bit, 15);
        assert_eq!(ok("H5", DataType::UInt16).area, 0xB2);
        assert_eq!(ok("A448", DataType::UInt16).area, 0xB3);
        assert_eq!(ok("E0_100", DataType::Int16).area, 0xA0);
        assert_eq!(ok("EC_1.00", DataType::Bool).area, 0x2C);
        assert_eq!(ok("E100", DataType::Int16).area, 0x98);
        assert_eq!(ok("T5", DataType::UInt16).word, 5);
        assert_eq!(ok("C5", DataType::UInt16).word, 0x8005);
        assert_eq!(ok("D2/6", DataType::String).kind, Kind::Text(6));
    }

    #[test]
    fn wrong_addresses_are_refused() {
        for (a, t) in [
            ("D1", DataType::Bool),
            ("D1.16", DataType::Bool),
            ("D1.1", DataType::Int16),
            ("ED_1", DataType::Int16),
            ("T1.0", DataType::Bool),
            ("C1", DataType::Float32),
            ("D32768", DataType::Int16),
            ("Z1", DataType::Int16),
            ("D2", DataType::String),
        ] {
            assert!(parse(a, &t).is_err(), "{a} should be refused");
        }
    }
}
