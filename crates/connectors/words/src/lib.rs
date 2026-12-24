//! What the word-device connectors (SLMP, FINS and others) have in common: how a point is laid
//! out over 16 bit words, and how neighbouring points are grouped into one read.

use heptgon_core::value::{DataType, Value};

/// Longest text in bytes.
pub const MAX_TEXT: u32 = 254;

/// How to interpret what was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// One bit device, delivered as 0 or 1.
    Bit,
    /// One bit of a word.
    WordBit(u8),
    /// Signed 16 bit.
    I16,
    /// Unsigned 16 bit.
    U16,
    /// Signed 32 bit, low word first.
    I32,
    /// Unsigned 32 bit, low word first.
    U32,
    /// IEEE 754 single, low word first.
    F32,
    /// Text of this many bytes, ending early at a zero byte.
    Text(u16),
}

impl Kind {
    /// The kind of a whole-word point of type `ty`. `text` is the byte length of a string.
    ///
    /// # Errors
    /// A message for the person who wrote the address.
    pub fn of_word(ty: &DataType, text: Option<u32>) -> Result<Self, String> {
        let kind = match ty {
            DataType::Int16 => Self::I16,
            DataType::UInt16 => Self::U16,
            DataType::Int32 => Self::I32,
            DataType::UInt32 => Self::U32,
            DataType::Float32 => Self::F32,
            DataType::String => {
                let n = text
                    .filter(|n| (1..=MAX_TEXT).contains(n))
                    .ok_or("a text point needs a length such as /16 (1 to 254 bytes)")?;
                Self::Text(u16::try_from(n).map_err(|_| "text is too long")?)
            }
            other => {
                return Err(format!(
                    "a word device carries int16, uint16, int32, uint32, float32 or string, not {other}"
                ));
            }
        };
        if text.is_some() && !matches!(kind, Self::Text(_)) {
            return Err("/length is only for text points".into());
        }
        Ok(kind)
    }

    /// Device points this kind occupies.
    #[must_use]
    pub fn width(self) -> u16 {
        match self {
            Self::Bit | Self::WordBit(_) | Self::I16 | Self::U16 => 1,
            Self::I32 | Self::U32 | Self::F32 => 2,
            Self::Text(n) => n.div_ceil(2),
        }
    }

    /// Turns the device points of a target into a value. `high_first` says that the first
    /// character of a text is the high byte of its word. `None` means the data is short or not
    /// valid for the kind.
    #[must_use]
    pub fn decode(self, points: &[u16], high_first: bool) -> Option<Value> {
        let p = points.get(..usize::from(self.width()))?;
        let double = || u32::from(p[0]) | u32::from(p[1]) << 16;
        Some(match self {
            Self::Bit => Value::Bool(p[0] != 0),
            Self::WordBit(i) => Value::Bool(p[0].checked_shr(u32::from(i))? & 1 == 1),
            Self::I16 => Value::I16(p[0].cast_signed()),
            Self::U16 => Value::U16(p[0]),
            Self::I32 => Value::I32(double().cast_signed()),
            Self::U32 => Value::U32(double()),
            Self::F32 => Value::F32(f32::from_bits(double())),
            Self::Text(n) => {
                let bytes: Vec<u8> = p
                    .iter()
                    .flat_map(|w| {
                        if high_first {
                            w.to_be_bytes()
                        } else {
                            w.to_le_bytes()
                        }
                    })
                    .take(usize::from(n))
                    .take_while(|b| *b != 0)
                    .collect();
                Value::String(String::from_utf8(bytes).ok()?)
            }
        })
    }
}

/// A contiguous range of one address space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// Device area; ranges of different areas are never joined.
    pub space: u32,
    /// First device point.
    pub head: u32,
    /// Number of device points.
    pub len: u16,
}

/// One read and the points it serves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// What to read.
    pub span: Span,
    /// Index of each served point and its offset inside the block.
    pub members: Vec<(usize, u32)>,
}

/// Joins spans into as few reads as the limits allow. `limit(space)` gives, for an area, the
/// unused points that may be read to join two spans and the most points in one read.
#[must_use]
pub fn blocks(spans: &[(usize, Span)], limit: impl Fn(u32) -> (u32, u16)) -> Vec<Block> {
    let mut sorted = spans.to_vec();
    sorted.sort_by_key(|(_, s)| (s.space, s.head));
    let mut out: Vec<Block> = Vec::new();
    for (index, s) in sorted {
        let (gap, max) = limit(s.space);
        if let Some(b) = out.last_mut() {
            let end = b.span.head.saturating_add(u32::from(b.span.len));
            let new_len = end.max(s.head.saturating_add(u32::from(s.len))) - b.span.head;
            if b.span.space == s.space
                && s.head <= end.saturating_add(gap)
                && new_len <= u32::from(max)
            {
                b.span.len = u16::try_from(new_len).unwrap_or(max);
                b.members.push((index, s.head - b.span.head));
                continue;
            }
        }
        out.push(Block {
            span: s,
            members: vec![(index, 0)],
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(space: u32, head: u32, len: u16) -> Span {
        Span { space, head, len }
    }

    #[test]
    fn neighbours_join_and_areas_stay_apart() {
        let b = blocks(
            &[
                (0, span(1, 6, 2)),
                (1, span(1, 0, 2)),
                (2, span(1, 100, 1)),
                (3, span(2, 0, 1)),
            ],
            |_| (8, 100),
        );
        let shape: Vec<_> = b
            .iter()
            .map(|b| (b.span.space, b.span.head, b.span.len))
            .collect();
        assert_eq!(shape, [(1, 0, 8), (1, 100, 1), (2, 0, 1)]);
        assert_eq!(b[0].members, [(1, 0), (0, 6)]);
    }

    #[test]
    fn a_read_never_exceeds_the_limit() {
        let spans: Vec<_> = (0..100).map(|i| (i, span(0, i as u32 * 3, 2))).collect();
        let b = blocks(&spans, |_| (8, 50));
        assert!(b.iter().all(|b| b.span.len <= 50));
        assert_eq!(b.iter().map(|b| b.members.len()).sum::<usize>(), 100);
    }

    #[test]
    fn values_decode_in_both_text_orders() {
        assert_eq!(
            Kind::F32.decode(&[0, 0x4148], false),
            Some(Value::F32(12.5))
        );
        assert_eq!(Kind::I16.decode(&[0xFB2E], false), Some(Value::I16(-1234)));
        assert_eq!(
            Kind::Text(3).decode(&[0x6162, 0x6300], true),
            Some(Value::String("abc".into()))
        );
        assert_eq!(
            Kind::Text(3).decode(&[0x6261, 0x0063], false),
            Some(Value::String("abc".into()))
        );
        assert_eq!(Kind::Text(2).decode(&[0xFFFF], false), None);
        assert_eq!(Kind::I32.decode(&[1], false), None);
        assert_eq!(Kind::WordBit(40).decode(&[1], false), None);
    }
}
