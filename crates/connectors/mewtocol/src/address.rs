//! Point addresses: `DT100`, `DT100.3` (bit 3 of a word), `LD5`, `FL200`, the contact words `WX1`,
//! `WY0`, `WR10`, `WL2`, and the contacts `X1F`, `Y0`, `R10A`, `L25` (decimal word number, then
//! one hexadecimal digit for the bit). Data is low word first. Text is not offered.

use heptgon_connector_words::Kind;
use heptgon_core::value::DataType;

/// A memory area that is read in words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Area {
    /// The code letter on the wire.
    pub(crate) code: char,
    /// Read with `RCC` (contacts) and not with `RD` (registers).
    pub(crate) contact: bool,
    /// Highest word number that the wire format can carry.
    pub(crate) last: u32,
}

const fn register(code: char) -> Area {
    Area {
        code,
        contact: false,
        last: 99_999,
    }
}

const fn contact(code: char) -> Area {
    Area {
        code,
        contact: true,
        last: 9_999,
    }
}

pub(crate) const AREAS: [Area; 7] = [
    register('D'),
    register('L'),
    register('F'),
    contact('X'),
    contact('Y'),
    contact('R'),
    contact('L'),
];

/// Names of whole words and their index into [`AREAS`].
const WORDS: [(&str, usize); 7] = [
    ("DT", 0),
    ("LD", 1),
    ("FL", 2),
    ("WX", 3),
    ("WY", 4),
    ("WR", 5),
    ("WL", 6),
];

/// Names of single contacts and their index into [`AREAS`].
const CONTACTS: [(&str, usize); 4] = [("X", 3), ("Y", 4), ("R", 5), ("L", 6)];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
    /// Index into [`AREAS`].
    pub(crate) area: usize,
    /// Word number.
    pub(crate) head: u32,
    pub(crate) kind: Kind,
}

fn digits(text: &str, last: u32) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|n| *n <= last)
}

/// A whole word such as `DT100`.
fn word(body: &str) -> Option<(usize, u32)> {
    WORDS
        .iter()
        .find_map(|&(name, area)| Some((area, digits(body.strip_prefix(name)?, AREAS[area].last)?)))
}

/// A contact such as `R10F`: word 10, bit 15.
fn point(body: &str) -> Option<(usize, u32, u8)> {
    CONTACTS.iter().find_map(|&(name, area)| {
        let rest = body.strip_prefix(name)?;
        let mut chars = rest.chars();
        let bit = u8::try_from(chars.next_back()?.to_digit(16)?).ok()?;
        let head = match chars.as_str() {
            "" => 0,
            number => digits(number, AREAS[area].last)?,
        };
        Some((area, head, bit))
    })
}

pub(crate) fn parse(address: &str, ty: &DataType) -> Result<Target, String> {
    let upper = address.trim().to_ascii_uppercase();
    let (body, word_bit) = match upper.split_once('.') {
        Some((body, bit)) => {
            let bit = bit
                .parse::<u8>()
                .ok()
                .filter(|b| *b < 16)
                .ok_or_else(|| format!("'{address}': the bit of a word is 0 to 15"))?;
            (body, Some(bit))
        }
        None => (upper.as_str(), None),
    };
    let misfit = || {
        format!("type {ty} does not fit '{address}' (contacts such as R10F and DT100.3 are bool)")
    };
    let (area, head, kind) = if let Some((area, head)) = word(body) {
        let kind = match (word_bit, ty) {
            (Some(i), DataType::Bool) => Kind::WordBit(i),
            (None, DataType::String) => return Err("text points are not supported".into()),
            (None, _) => Kind::of_word(ty, None)?,
            _ => return Err(misfit()),
        };
        (area, head, kind)
    } else if let Some((area, head, bit)) = point(body) {
        if word_bit.is_some() || *ty != DataType::Bool {
            return Err(misfit());
        }
        (area, head, Kind::WordBit(bit))
    } else {
        return Err(format!(
            "'{address}' is not an address such as DT100, DT100.3, WR10, X1F or R10A"
        ));
    };
    if head + u32::from(kind.width()) > AREAS[area].last + 1 {
        return Err(format!("'{address}' runs past the last word of its area"));
    }
    Ok(Target { area, head, kind })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(a: &str, ty: DataType) -> (char, bool, u32, Kind) {
        let t = parse(a, &ty).unwrap_or_else(|e| unreachable!("{a}: {e}"));
        (AREAS[t.area].code, AREAS[t.area].contact, t.head, t.kind)
    }

    #[test]
    fn addresses_name_an_area_a_word_and_a_bit() {
        for (a, ty, code, is_contact, head, kind) in [
            ("dt100", DataType::Int16, 'D', false, 100, Kind::I16),
            ("LD5", DataType::UInt16, 'L', false, 5, Kind::U16),
            ("L5", DataType::Bool, 'L', true, 0, Kind::WordBit(5)),
            ("X1f", DataType::Bool, 'X', true, 1, Kind::WordBit(15)),
            ("R10A", DataType::Bool, 'R', true, 10, Kind::WordBit(10)),
            ("WR10", DataType::UInt16, 'R', true, 10, Kind::U16),
            ("DT7.15", DataType::Bool, 'D', false, 7, Kind::WordBit(15)),
        ] {
            assert_eq!(target(a, ty), (code, is_contact, head, kind), "{a}");
        }
    }

    #[test]
    fn what_does_not_fit_is_refused() {
        for (a, ty) in [
            ("DT1", DataType::Bool),
            ("R1", DataType::Int16),
            ("R1.2", DataType::Bool),
            ("DT1.16", DataType::Bool),
            ("DT100000", DataType::Int16),
            ("DT99999", DataType::Int32),
            ("WR10000", DataType::Int16),
            ("DT+1", DataType::Int16),
            ("DT", DataType::Int16),
            ("RG", DataType::Bool),
            ("DT1", DataType::String),
            ("DT1", DataType::Float64),
            ("DT1\r%01#WD", DataType::Int16),
        ] {
            assert!(parse(a, &ty).is_err(), "{a} {ty}");
        }
    }
}
