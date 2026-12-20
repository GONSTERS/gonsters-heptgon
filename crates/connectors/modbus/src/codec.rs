//! Registers to values. Byte and word order are explicit settings, never guessed.
//!
//! Registers arrive as big-endian 16-bit words. `byte_order: little` swaps the two bytes inside
//! every word. `word_order: little` puts the last register first (least significant word first).
//! After both, the bytes are read as a big-endian number. `[0x41C0, 0x0000]` with big and big is
//! the float 24.0; the same bytes with `word_order: little` are `[0x0000, 0x41C0]`.

use heptgon_core::value::{DataType, Value};

use crate::address::{Shape, Target};

/// Byte or word order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endian {
    /// Most significant first.
    Big,
    /// Least significant first.
    Little,
}

/// Why the registers cannot be a value of the declared type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DecodeError {
    /// A string that is not valid UTF-8.
    NotUtf8,
}

/// The bytes of `words` after applying byte and word order, most significant byte first.
pub(crate) fn ordered_bytes(words: &[u16], byte: Endian, word: Endian) -> Vec<u8> {
    let mut out = Vec::with_capacity(words.len() * 2);
    let mut push = |w: u16| {
        let b = match byte {
            Endian::Big => w.to_be_bytes(),
            Endian::Little => w.to_le_bytes(),
        };
        out.extend_from_slice(&b);
    };
    match word {
        Endian::Big => words.iter().copied().for_each(&mut push),
        Endian::Little => words.iter().rev().copied().for_each(&mut push),
    }
    out
}

fn be<const N: usize>(bytes: &[u8]) -> [u8; N] {
    let mut a = [0u8; N];
    let n = bytes.len().min(N);
    a[N - n..].copy_from_slice(&bytes[bytes.len() - n..]);
    a
}

/// Decodes the registers of one point. `words` has exactly `target.width` registers.
pub(crate) fn decode(
    target: &Target,
    words: &[u16],
    byte: Endian,
    word: Endian,
) -> Result<Value, DecodeError> {
    match &target.shape {
        Shape::Bit => Ok(Value::Bool(words.first().is_some_and(|w| *w != 0))),
        Shape::RegisterBit(bit) => {
            let w = words.first().copied().unwrap_or(0);
            let w = if byte == Endian::Little {
                w.swap_bytes()
            } else {
                w
            };
            Ok(Value::Bool(w >> bit & 1 == 1))
        }
        Shape::Text => {
            // Text is a byte string: only the byte order inside a word is a setting.
            let bytes = ordered_bytes(words, byte, Endian::Big);
            let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
            String::from_utf8(bytes[..end].to_vec())
                .map(|s| Value::String(s.trim_end().to_owned()))
                .map_err(|_| DecodeError::NotUtf8)
        }
        Shape::Number(ty) => {
            let b = ordered_bytes(words, byte, word);
            Ok(match ty {
                DataType::Int16 => Value::I16(i16::from_be_bytes(be(&b))),
                DataType::UInt16 => Value::U16(u16::from_be_bytes(be(&b))),
                DataType::Int32 => Value::I32(i32::from_be_bytes(be(&b))),
                DataType::UInt32 => Value::U32(u32::from_be_bytes(be(&b))),
                DataType::Int64 => Value::I64(i64::from_be_bytes(be(&b))),
                DataType::UInt64 => Value::U64(u64::from_be_bytes(be(&b))),
                DataType::Float32 => Value::F32(f32::from_be_bytes(be(&b))),
                _ => Value::F64(f64::from_be_bytes(be(&b))),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::{Area, Target};

    fn num(ty: DataType, width: u16) -> Target {
        Target {
            area: Area::Holding,
            start: 0,
            width,
            shape: Shape::Number(ty),
        }
    }

    #[test]
    fn float32_in_the_four_orders() {
        let t = num(DataType::Float32, 2);
        let d = |w: &[u16], b, o| decode(&t, w, b, o).unwrap();
        assert_eq!(
            d(&[0x41C0, 0x0000], Endian::Big, Endian::Big),
            Value::F32(24.0)
        );
        assert_eq!(
            d(&[0x0000, 0x41C0], Endian::Big, Endian::Little),
            Value::F32(24.0)
        );
        assert_eq!(
            d(&[0xC041, 0x0000], Endian::Little, Endian::Big),
            Value::F32(24.0)
        );
        assert_eq!(
            d(&[0x0000, 0xC041], Endian::Little, Endian::Little),
            Value::F32(24.0)
        );
    }

    #[test]
    fn integers() {
        let t = |ty, w| num(ty, w);
        assert_eq!(
            decode(&t(DataType::Int16, 1), &[0xFFFF], Endian::Big, Endian::Big),
            Ok(Value::I16(-1))
        );
        assert_eq!(
            decode(&t(DataType::UInt16, 1), &[0xFFFF], Endian::Big, Endian::Big),
            Ok(Value::U16(65535))
        );
        assert_eq!(
            decode(
                &t(DataType::Int32, 2),
                &[0xFFFF, 0xFFFE],
                Endian::Big,
                Endian::Big
            ),
            Ok(Value::I32(-2))
        );
        assert_eq!(
            decode(
                &t(DataType::UInt32, 2),
                &[0x1234, 0x5678],
                Endian::Big,
                Endian::Big
            ),
            Ok(Value::U32(0x1234_5678))
        );
        assert_eq!(
            decode(
                &t(DataType::UInt32, 2),
                &[0x1234, 0x5678],
                Endian::Big,
                Endian::Little
            ),
            Ok(Value::U32(0x5678_1234))
        );
        assert_eq!(
            decode(
                &t(DataType::UInt16, 1),
                &[0x1234],
                Endian::Little,
                Endian::Big
            ),
            Ok(Value::U16(0x3412))
        );
        assert_eq!(
            decode(
                &t(DataType::UInt64, 4),
                &[1, 2, 3, 4],
                Endian::Big,
                Endian::Big
            ),
            Ok(Value::U64(0x0001_0002_0003_0004))
        );
        assert_eq!(
            decode(
                &t(DataType::Int64, 4),
                &[1, 2, 3, 4],
                Endian::Big,
                Endian::Little
            ),
            Ok(Value::I64(0x0004_0003_0002_0001))
        );
    }

    #[test]
    fn float64() {
        let w = f64::to_be_bytes(-2.5);
        let words: Vec<u16> = w
            .chunks(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(
            decode(&num(DataType::Float64, 4), &words, Endian::Big, Endian::Big),
            Ok(Value::F64(-2.5))
        );
    }

    #[test]
    fn bits_and_text() {
        let bit = |b| Target {
            area: Area::Holding,
            start: 0,
            width: 1,
            shape: Shape::RegisterBit(b),
        };
        assert_eq!(
            decode(&bit(0), &[0b101], Endian::Big, Endian::Big),
            Ok(Value::Bool(true))
        );
        assert_eq!(
            decode(&bit(1), &[0b101], Endian::Big, Endian::Big),
            Ok(Value::Bool(false))
        );
        assert_eq!(
            decode(&bit(15), &[0x8000], Endian::Big, Endian::Big),
            Ok(Value::Bool(true))
        );
        // with byte_order little the bit numbering follows the swapped word
        assert_eq!(
            decode(&bit(8), &[0x0001], Endian::Little, Endian::Big),
            Ok(Value::Bool(true))
        );
        let text = Target {
            area: Area::Holding,
            start: 0,
            width: 3,
            shape: Shape::Text,
        };
        assert_eq!(
            decode(&text, &[0x4865, 0x6C6C, 0x6F00], Endian::Big, Endian::Big),
            Ok(Value::String("Hello".into()))
        );
        assert_eq!(
            decode(
                &text,
                &[0x6548, 0x6C6C, 0x006F],
                Endian::Little,
                Endian::Big
            ),
            Ok(Value::String("Hello".into()))
        );
        assert_eq!(
            decode(&text, &[0xFFFE, 0, 0], Endian::Big, Endian::Big),
            Err(DecodeError::NotUtf8)
        );
    }
}
