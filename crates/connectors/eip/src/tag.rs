//! Tag names and the values read from them.
//!
//! `Speed`, `Motor.Speed`, `Line[3]`, `Grid[1,2].Temp`, `Program:Main.Count`, and `Word.5` for bit
//! 5 of an integer (point type `bool`).

use heptgon_core::value::{DataType, Value};

/// A parsed tag: the CIP request path and an optional bit of the integer it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tag {
    pub(crate) path: Vec<u8>,
    pub(crate) bit: Option<u8>,
}

/// Longest path in bytes (the size field counts 16 bit words in one byte).
const MAX_PATH: usize = 200;

fn name_ok(s: &str) -> bool {
    let mut c = s.chars();
    c.next()
        .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
}

/// ANSI extended symbol segment.
fn symbol(path: &mut Vec<u8>, name: &str) -> Result<(), String> {
    let len = u8::try_from(name.len()).map_err(|_| "a tag name is at most 255 characters")?;
    path.extend([0x91, len]);
    path.extend(name.as_bytes());
    if name.len() % 2 == 1 {
        path.push(0);
    }
    Ok(())
}

/// Logical member (array index) segment.
fn element(path: &mut Vec<u8>, index: u32) {
    if let Ok(i) = u8::try_from(index) {
        path.extend([0x28, i]);
    } else if let Ok(i) = u16::try_from(index) {
        path.extend([0x29, 0]);
        path.extend(i.to_le_bytes());
    } else {
        path.extend([0x2A, 0]);
        path.extend(index.to_le_bytes());
    }
}

/// Parses a tag address for a point of type `ty`.
pub(crate) fn parse(address: &str, ty: &DataType) -> Result<Tag, String> {
    let mut parts: Vec<&str> = address.trim().split('.').collect();
    // A trailing number is a bit of the integer before it.
    let bit = match parts.last() {
        Some(p) if parts.len() > 1 && !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
            let n: u8 = p.parse().map_err(|_| "the bit number is 0 to 63")?;
            if n > 63 || *ty != DataType::Bool {
                return Err("a bit address is bool, bit 0 to 63".into());
            }
            parts.pop();
            Some(n)
        }
        _ => None,
    };
    let mut path = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        let (name, indexes) = match part.split_once('[') {
            Some((n, rest)) => (
                n,
                Some(rest.strip_suffix(']').ok_or("an index ends with ]")?),
            ),
            None => (*part, None),
        };
        let plain = match name.split_once(':') {
            Some(("Program", p)) if i == 0 => name_ok(p),
            Some(_) => false,
            None => name_ok(name),
        };
        if !plain {
            return Err(format!("'{address}' is not a tag name"));
        }
        symbol(&mut path, name)?;
        if let Some(list) = indexes {
            let items: Vec<&str> = list.split(',').collect();
            if items.len() > 3 {
                return Err("at most 3 array dimensions".into());
            }
            for item in items {
                element(
                    &mut path,
                    item.trim()
                        .parse()
                        .map_err(|_| format!("'{item}' is not an array index"))?,
                );
            }
        }
    }
    if path.len() > MAX_PATH {
        return Err("the tag path is too long".into());
    }
    Ok(Tag { path, bit })
}

/// CIP elementary type codes.
const BOOL: u16 = 0xC1;
const SINT: u16 = 0xC2;
const INT: u16 = 0xC3;
const DINT: u16 = 0xC4;
const LINT: u16 = 0xC5;
const USINT: u16 = 0xC6;
const UINT: u16 = 0xC7;
const UDINT: u16 = 0xC8;
const ULINT: u16 = 0xC9;
const REAL: u16 = 0xCA;
const LREAL: u16 = 0xCB;
const WORD: u16 = 0xD2;
const DWORD: u16 = 0xD3;
const LWORD: u16 = 0xD4;
/// Omron string: a two byte length and the characters.
const SHORT_STRING: u16 = 0xD0;
/// Abbreviated structure; followed by the handle of the Logix `STRING` type.
const STRUCT: u16 = 0x02A0;
const LOGIX_STRING: u16 = 0x0FCE;

fn text(len: usize, chars: &[u8]) -> Option<Value> {
    Some(Value::String(
        std::str::from_utf8(chars.get(..len)?).ok()?.to_owned(),
    ))
}

/// Turns a read reply (type code, then data) into a value of exactly the declared type.
/// `None` means the controller's type does not match the point.
pub(crate) fn decode(tag: &Tag, ty: &DataType, reply: &[u8]) -> Option<Value> {
    let (code, data) = reply.split_first_chunk::<2>()?;
    let code = u16::from_le_bytes(*code);
    if let Some(bit) = tag.bit {
        let width = match code {
            SINT | USINT => 1,
            INT | UINT | WORD => 2,
            DINT | UDINT | DWORD => 4,
            LINT | ULINT | LWORD => 8,
            _ => return None,
        };
        let byte = data.get(..width)?.get(usize::from(bit / 8))?;
        return Some(Value::Bool(byte >> (bit % 8) & 1 == 1));
    }
    Some(match (ty, code) {
        (DataType::Bool, BOOL) => Value::Bool(*data.first()? != 0),
        (DataType::Int8, SINT) => Value::I8(i8::from_le_bytes(*data.first_chunk()?)),
        (DataType::UInt8, USINT) => Value::U8(*data.first()?),
        (DataType::Int16, INT) => Value::I16(i16::from_le_bytes(*data.first_chunk()?)),
        (DataType::UInt16, UINT | WORD) => Value::U16(u16::from_le_bytes(*data.first_chunk()?)),
        (DataType::Int32, DINT) => Value::I32(i32::from_le_bytes(*data.first_chunk()?)),
        (DataType::UInt32, UDINT | DWORD) => Value::U32(u32::from_le_bytes(*data.first_chunk()?)),
        (DataType::Int64, LINT) => Value::I64(i64::from_le_bytes(*data.first_chunk()?)),
        (DataType::UInt64, ULINT | LWORD) => Value::U64(u64::from_le_bytes(*data.first_chunk()?)),
        (DataType::Float32, REAL) => Value::F32(f32::from_le_bytes(*data.first_chunk()?)),
        (DataType::Float64, LREAL) => Value::F64(f64::from_le_bytes(*data.first_chunk()?)),
        (DataType::String, SHORT_STRING) => {
            let (len, chars) = data.split_first_chunk::<2>()?;
            text(usize::from(u16::from_le_bytes(*len)), chars)?
        }
        (DataType::String, STRUCT) => {
            let (handle, rest) = data.split_first_chunk::<2>()?;
            if u16::from_le_bytes(*handle) != LOGIX_STRING {
                return None;
            }
            let (len, chars) = rest.split_first_chunk::<4>()?;
            text(usize::try_from(u32::from_le_bytes(*len)).ok()?, chars)?
        }
        _ => return None,
    })
}

/// Largest reply data a point of this type can bring, for packing requests.
pub(crate) fn reply_size(ty: &DataType, bit: bool) -> usize {
    match ty {
        _ if bit => 10,
        DataType::String => 96,
        DataType::Int64 | DataType::UInt64 | DataType::Float64 => 10,
        _ => 6,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(a: &str, t: DataType) -> Tag {
        parse(a, &t).unwrap_or_else(|e| unreachable!("{a}: {e}"))
    }

    #[test]
    fn tags_become_cip_paths() {
        assert_eq!(
            ok("Speed", DataType::Int16).path,
            [0x91, 5, b'S', b'p', b'e', b'e', b'd', 0]
        );
        assert_eq!(
            ok("A[3].b", DataType::Int16).path,
            [0x91, 1, b'A', 0, 0x28, 3, 0x91, 1, b'b', 0]
        );
        assert_eq!(ok("A[300,70000]", DataType::Int16).path[4..], {
            [0x29, 0, 0x2C, 0x01, 0x2A, 0, 0x70, 0x11, 0x01, 0]
        });
        assert_eq!(ok("Word.31", DataType::Bool).bit, Some(31));
        assert!(ok("Program:Main.Count", DataType::Int32).path.len() > 10);
    }

    #[test]
    fn wrong_tags_are_refused() {
        for (a, t) in [
            ("", DataType::Int16),
            ("1Speed", DataType::Int16),
            ("A..b", DataType::Int16),
            ("A[1", DataType::Int16),
            ("A[x]", DataType::Int16),
            ("A[1,2,3,4]", DataType::Int16),
            ("Word.3", DataType::Int16),
            ("Word.64", DataType::Bool),
            ("A.Program:x", DataType::Int16),
            ("Module:I.Data", DataType::Int16),
        ] {
            assert!(parse(a, &t).is_err(), "{a} should be refused");
        }
    }

    #[test]
    fn values_need_the_declared_type() {
        let t = ok("x", DataType::Float32);
        assert_eq!(
            decode(&t, &DataType::Float32, &[0xCA, 0, 0, 0, 0x48, 0x41]),
            Some(Value::F32(12.5))
        );
        assert_eq!(decode(&t, &DataType::Int32, &[0xCA, 0, 0, 0, 0, 0]), None);
        assert_eq!(decode(&t, &DataType::Float32, &[0xCA, 0, 0]), None);
        let mut logix = vec![0xA0, 0x02, 0xCE, 0x0F, 2, 0, 0, 0];
        logix.extend(b"ok\0\0");
        assert_eq!(
            decode(&t, &DataType::String, &logix),
            Some(Value::String("ok".into()))
        );
        assert_eq!(
            decode(&t, &DataType::String, &[0xD0, 0, 2, 0, b'h', b'i']),
            Some(Value::String("hi".into()))
        );
        assert_eq!(decode(&t, &DataType::String, &[0xD0, 0, 9, 0, b'h']), None);
        let bit = ok("w.9", DataType::Bool);
        assert_eq!(
            decode(&bit, &DataType::Bool, &[0xC4, 0, 0, 2, 0, 0]),
            Some(Value::Bool(true))
        );
        assert_eq!(decode(&bit, &DataType::Bool, &[0xC3, 0, 0]), None);
    }
}
