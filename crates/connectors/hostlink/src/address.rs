//! Point addresses: `DM100`, `DM100.3` (bit 3 of a word), `W1F`, `MR1201` (channel 12, bit 1),
//! `B1A`. Data is low word first. Text is not offered: the byte order in a word is not verified.

use heptgon_connector_words::Kind;
use heptgon_core::value::DataType;

/// How the number of a device is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Number {
    Decimal,
    Hex,
    /// Channel and two digit bit, such as 1215: channel 12, bit 15.
    ChannelBit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Device {
    pub(crate) name: &'static str,
    pub(crate) number: Number,
    pub(crate) bit: bool,
    /// Most points in one read.
    pub(crate) max: u16,
}

const fn device(name: &'static str, number: Number, bit: bool, max: u16) -> Device {
    Device {
        name,
        number,
        bit,
        max,
    }
}

// Two letter names come first so that `MR1` is not read as `M...` or `R...`.
pub(crate) const DEVICES: [Device; 12] = [
    device("DM", Number::Decimal, false, 1000),
    device("EM", Number::Decimal, false, 1000),
    device("FM", Number::Decimal, false, 1000),
    device("ZF", Number::Decimal, false, 1000),
    device("TM", Number::Decimal, false, 512),
    device("MR", Number::ChannelBit, true, 1000),
    device("LR", Number::ChannelBit, true, 1000),
    device("CR", Number::ChannelBit, true, 1000),
    device("VB", Number::Hex, true, 1000),
    device("R", Number::ChannelBit, true, 1000),
    device("B", Number::Hex, true, 1000),
    device("W", Number::Hex, false, 1000),
];

/// Highest device number accepted; real ranges are smaller and the PLC refuses what it lacks.
const MAX_NUMBER: u32 = 999_999;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
    /// Index into [`DEVICES`].
    pub(crate) device: usize,
    /// Position counted from device number 0, one step per point.
    pub(crate) head: u32,
    pub(crate) kind: Kind,
}

/// The device number as the wire wants it.
pub(crate) fn text(number: Number, head: u32) -> String {
    match number {
        Number::Decimal => head.to_string(),
        Number::Hex => format!("{head:X}"),
        Number::ChannelBit => format!("{}{:02}", head / 16, head % 16),
    }
}

fn number(number: Number, digits: &str) -> Option<u32> {
    let radix = if number == Number::Hex { 16 } else { 10 };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    let n = u32::from_str_radix(digits, radix)
        .ok()
        .filter(|n| *n <= MAX_NUMBER)?;
    match number {
        Number::ChannelBit => (n % 100 < 16).then_some(n / 100 * 16 + n % 100),
        _ => Some(n),
    }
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
    let (index, d, head) = DEVICES
        .iter()
        .enumerate()
        .find_map(|(i, d)| Some((i, d, number(d.number, body.strip_prefix(d.name)?)?)))
        .ok_or_else(|| {
            format!("'{address}' is not a device such as DM100, DM100.3, W1F, R500, MR1201 or B1A")
        })?;
    let kind = match (d.bit, word_bit, ty) {
        (true, None, DataType::Bool) => Kind::Bit,
        (false, Some(i), DataType::Bool) => Kind::WordBit(i),
        (false, None, DataType::String) => return Err("text points are not supported".into()),
        (false, None, _) => Kind::of_word(ty, None)?,
        _ => {
            return Err(format!(
                "type {ty} does not fit '{address}' (bit devices and DM100.3 are bool)"
            ));
        }
    };
    Ok(Target {
        device: index,
        head,
        kind,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire(a: &str, ty: DataType) -> (&'static str, String) {
        let t = parse(a, &ty).unwrap_or_else(|e| unreachable!("{a}: {e}"));
        let d = DEVICES[t.device];
        (d.name, text(d.number, t.head))
    }

    #[test]
    fn numbers_go_back_to_the_wire_as_written() {
        for (a, ty, name, n) in [
            ("dm100", DataType::Int16, "DM", "100"),
            ("W1F", DataType::UInt16, "W", "1F"),
            ("MR1215", DataType::Bool, "MR", "1215"),
            ("R5", DataType::Bool, "R", "005"),
            ("B1a", DataType::Bool, "B", "1A"),
            ("DM7.15", DataType::Bool, "DM", "7"),
        ] {
            assert_eq!(wire(a, ty), (name, n.to_owned()), "{a}");
        }
    }

    #[test]
    fn what_does_not_fit_is_refused() {
        for (a, ty) in [
            ("MR116", DataType::Bool),
            ("DM1", DataType::Bool),
            ("R1", DataType::Int16),
            ("DM1.16", DataType::Bool),
            ("DM1000000", DataType::Int16),
            ("DM+1", DataType::Int16),
            ("DM", DataType::Int16),
            ("X1", DataType::Bool),
            ("DM1", DataType::String),
            ("DM1", DataType::Float64),
            ("DM1\rWR DM1 1", DataType::Int16),
        ] {
            assert!(parse(a, &ty).is_err(), "{a} {ty}");
        }
    }
}
