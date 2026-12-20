//! Point addresses (`DB10.DBD4`, `M20.0`, `IW4`, ...) and the decoding of the bytes read.
//!
//! Syntax (case does not matter): `DB<n>.DBX<byte>.<bit>`, `DB<n>.DBB|DBW|DBD<byte>`, and for the
//! flag, input and output areas `M|I|Q` followed by `<byte>.<bit>`, or `B|W|D<byte>`. A text
//! point is `DB<n>.DBB<byte>/<max chars>` and reads an S7 `STRING[max chars]`. The width letter
//! must match the point type: B is 8 bits, W 16, D 32 (`DBD` with float32, int32 or uint32).

use heptgon_core::value::{DataType, Value};

/// Which memory area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Area {
    /// Data block with its number.
    Db(u16),
    /// Flags (merker).
    M,
    /// Process inputs.
    I,
    /// Process outputs.
    Q,
}

/// How to interpret the bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Bool,
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    /// S7 `STRING`: a maximum length byte, a length byte, then the characters.
    Text,
}

/// Where a point lives and how to read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) area: Area,
    pub(crate) byte: u32,
    pub(crate) bit: u8,
    /// Bytes to read.
    pub(crate) len: u16,
    pub(crate) kind: Kind,
}

/// Highest byte offset the 24-bit bit address can reach.
const MAX_BYTE: u32 = (1 << 21) - 1;

fn number(s: &str, what: &str) -> Result<u32, String> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{what} '{s}' is not a number"));
    }
    s.parse().map_err(|_| format!("{what} '{s}' is too large"))
}

/// Parses an address for a point of type `ty`.
pub(crate) fn parse(address: &str, ty: &DataType) -> Result<Target, String> {
    let upper = address.trim().to_ascii_uppercase();
    let (body, text_max) = match upper.split_once('/') {
        Some((b, n)) => (b, Some(number(n, "string length")?)),
        None => (upper.as_str(), None),
    };
    let (area, rest) = if let Some(r) = body.strip_prefix("DB") {
        let (n, rest) = r
            .split_once('.')
            .ok_or("a data block address looks like DB10.DBD4")?;
        let db = u16::try_from(number(n, "data block")?)
            .ok()
            .filter(|d| *d >= 1)
            .ok_or("data block number must be 1 to 65535")?;
        let rest = rest
            .strip_prefix("DB")
            .ok_or("after DB10. expect DBX, DBB, DBW or DBD")?;
        (Area::Db(db), rest)
    } else {
        let area = match body.chars().next() {
            Some('M') => Area::M,
            Some('I' | 'E') => Area::I,
            Some('Q' | 'A') => Area::Q,
            _ => return Err("an address starts with DB<n>., M, I or Q".into()),
        };
        (area, &body[1..])
    };
    let (letter, offset) = match rest.chars().next() {
        Some(c @ ('X' | 'B' | 'W' | 'D')) => (c, &rest[1..]),
        Some(c) if c.is_ascii_digit() => ('X', rest),
        _ => return Err("expect X (bit), B, W or D and a byte offset".into()),
    };
    let (byte, bit) = if letter == 'X' {
        let (b, i) = offset
            .split_once('.')
            .ok_or("a bit address looks like M20.0 or DB1.DBX0.3")?;
        let bit = number(i, "bit")?;
        if bit > 7 {
            return Err("the bit number must be 0 to 7".into());
        }
        (number(b, "byte")?, bit as u8)
    } else {
        (number(offset, "byte")?, 0)
    };
    if byte > MAX_BYTE {
        return Err("byte offset is out of range".into());
    }
    let (len, kind) = match (letter, ty) {
        ('X', DataType::Bool) => (1, Kind::Bool),
        ('B', DataType::Int8) => (1, Kind::I8),
        ('B', DataType::UInt8) => (1, Kind::U8),
        ('W', DataType::Int16) => (2, Kind::I16),
        ('W', DataType::UInt16) => (2, Kind::U16),
        ('D', DataType::Int32) => (4, Kind::I32),
        ('D', DataType::UInt32) => (4, Kind::U32),
        ('D', DataType::Float32) => (4, Kind::F32),
        ('B', DataType::String) => {
            let max = text_max
                .filter(|m| (1..=254).contains(m))
                .ok_or("a text point needs a length: DB1.DBB20/16 reads STRING[16] (1 to 254)")?;
            (u16::try_from(max).unwrap_or(254) + 2, Kind::Text)
        }
        (l, t) => {
            return Err(format!(
                "type {t} does not fit width letter {l} (X bool, B int8/uint8/string, W int16/uint16, D int32/uint32/float32)"
            ));
        }
    };
    if text_max.is_some() && kind != Kind::Text {
        return Err("/length is only for text points".into());
    }
    Ok(Target {
        area,
        byte,
        bit,
        len,
        kind,
    })
}

/// Turns the bytes of a point into a value. `Err(())` means the bytes are not valid for the type.
pub(crate) fn decode(t: &Target, bytes: &[u8]) -> Result<Value, ()> {
    let b = bytes.get(..usize::from(t.len)).ok_or(())?;
    Ok(match t.kind {
        Kind::Bool => Value::Bool(b[0] >> t.bit & 1 == 1),
        Kind::I8 => Value::I8(i8::from_be_bytes([b[0]])),
        Kind::U8 => Value::U8(b[0]),
        Kind::I16 => Value::I16(i16::from_be_bytes([b[0], b[1]])),
        Kind::U16 => Value::U16(u16::from_be_bytes([b[0], b[1]])),
        Kind::I32 => Value::I32(i32::from_be_bytes([b[0], b[1], b[2], b[3]])),
        Kind::U32 => Value::U32(u32::from_be_bytes([b[0], b[1], b[2], b[3]])),
        Kind::F32 => Value::F32(f32::from_be_bytes([b[0], b[1], b[2], b[3]])),
        Kind::Text => {
            let (max, actual) = (usize::from(b[0]), usize::from(b[1]));
            if actual > max || 2 + actual > b.len() {
                return Err(());
            }
            Value::String(
                std::str::from_utf8(&b[2..2 + actual])
                    .map_err(|_| ())?
                    .to_owned(),
            )
        }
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
        let t = ok("DB10.DBD4", DataType::Float32);
        assert_eq!((t.area, t.byte, t.len), (Area::Db(10), 4, 4));
        let t = ok("db1.dbx16.2", DataType::Bool);
        assert_eq!((t.area, t.byte, t.bit), (Area::Db(1), 16, 2));
        let t = ok("M20.0", DataType::Bool);
        assert_eq!((t.area, t.byte, t.bit), (Area::M, 20, 0));
        assert_eq!(ok("MW0", DataType::Int16).area, Area::M);
        assert_eq!(ok("IB3", DataType::UInt8).area, Area::I);
        assert_eq!(ok("Q1.3", DataType::Bool).bit, 3);
        assert_eq!(ok("ID8", DataType::UInt32).len, 4);
        assert_eq!(ok("DB2.DBB10/16", DataType::String).len, 18);
    }

    #[test]
    fn wrong_addresses_say_why() {
        for (a, t) in [
            ("DB0.DBD4", DataType::Float32),
            ("DB1.DBD4", DataType::Int16),
            ("DB1.DBW4", DataType::Float32),
            ("DB1.DBX0.8", DataType::Bool),
            ("DB1.DBX0", DataType::Bool),
            ("DB1.DBB0", DataType::String),
            ("DB1.DBB0/300", DataType::String),
            ("DB1.DBD0/4", DataType::Int32),
            ("X1.0", DataType::Bool),
            ("MW", DataType::Int16),
            ("M99999999.0", DataType::Bool),
            ("DB1.DBD4", DataType::Int64),
        ] {
            assert!(parse(a, &t).is_err(), "{a} should be refused");
        }
    }

    #[test]
    fn values_decode_big_endian() {
        let t = ok("DB1.DBD0", DataType::Float32);
        assert_eq!(decode(&t, &[0x41, 0x48, 0, 0]), Ok(Value::F32(12.5)));
        let t = ok("DB1.DBW0", DataType::Int16);
        assert_eq!(decode(&t, &[0xFB, 0x2E]), Ok(Value::I16(-1234)));
        let t = ok("DB1.DBX0.2", DataType::Bool);
        assert_eq!(decode(&t, &[0b100]), Ok(Value::Bool(true)));
        assert_eq!(decode(&t, &[0b011]), Ok(Value::Bool(false)));
        let t = ok("DB1.DBB0/8", DataType::String);
        assert_eq!(
            decode(&t, &[8, 2, b'o', b'k', 0, 0, 0, 0, 0, 0]),
            Ok(Value::String("ok".into()))
        );
        assert_eq!(decode(&t, &[8, 9, 0, 0, 0, 0, 0, 0, 0, 0]), Err(()));
        assert_eq!(decode(&t, &[8, 1]), Err(()));
    }
}
