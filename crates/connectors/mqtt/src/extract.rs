//! Message payload to point value.
//!
//! A point address is `topic` or `topic|/json/pointer`. With a pointer the payload must be JSON and
//! the value is what the pointer selects. Without one, a `string` point takes the payload as
//! text, a `bytes` point takes the raw bytes, a `json` point takes the parsed JSON, and every other
//! type takes the payload as a JSON scalar or as plain text (`21.5`, `true`, `"x"`).
//! A value that does not fit the declared type is a bad reading (`type_mismatch`), never a guess.

use std::cell::OnceCell;

use heptgon_core::quality::QualityReason;
use heptgon_core::value::{DataType, Value};
use serde_json::Value as Json;

/// Splits `topic|/pointer`.
pub(crate) fn split(address: &str) -> (&str, Option<&str>) {
    match address.split_once('|') {
        Some((t, p)) => (t, Some(p)),
        None => (address, None),
    }
}

/// `true` if a point of this type can be read from MQTT.
pub(crate) fn supported(ty: &DataType) -> bool {
    !matches!(ty, DataType::DateTime | DataType::Array(_))
}

/// Largest value that is kept; the daemon takes no larger one.
const MAX_VALUE: usize = 256 * 1024;
/// Most elements a payload may have to be parsed: the tree is many times the size of the text.
const MAX_ELEMENTS: usize = 65_536;

/// A payload, parsed at most once: many points can read the same large message.
pub(crate) struct Parsed<'a> {
    payload: &'a [u8],
    json: OnceCell<Option<Json>>,
}

impl<'a> Parsed<'a> {
    pub(crate) fn new(payload: &'a [u8]) -> Self {
        Self {
            payload,
            json: OnceCell::new(),
        }
    }

    fn json(&self) -> Option<&Json> {
        self.json
            .get_or_init(|| {
                (elements(self.payload) <= MAX_ELEMENTS)
                    .then(|| serde_json::from_slice(self.payload).ok())
                    .flatten()
            })
            .as_ref()
    }
}

/// Commas and opening brackets outside strings: about the number of elements of the document.
fn elements(json: &[u8]) -> usize {
    let (mut count, mut in_string, mut escaped) = (0, false, false);
    for &b in json {
        if in_string {
            in_string = b != b'"' || escaped;
            escaped = b == b'\\' && !escaped;
        } else {
            match b {
                b'"' => in_string = true,
                b',' | b'[' | b'{' => count += 1,
                _ => {}
            }
        }
    }
    count
}

/// Whether `value` as text is over [`MAX_VALUE`].
fn is_huge(value: &Json) -> bool {
    match value {
        Json::String(s) => s.len() > MAX_VALUE,
        Json::Array(_) | Json::Object(_) => {
            serde_json::to_vec(value).is_ok_and(|v| v.len() > MAX_VALUE)
        }
        _ => false,
    }
}

/// The value for a point, or the reason it is bad.
pub(crate) fn extract(
    parsed: &Parsed<'_>,
    pointer: Option<&str>,
    ty: &DataType,
) -> Result<Value, QualityReason> {
    let payload = parsed.payload;
    if pointer.is_none() {
        if payload.len() > MAX_VALUE && matches!(ty, DataType::Bytes | DataType::String) {
            return Err(QualityReason::TypeMismatch);
        }
        match ty {
            DataType::Bytes => return Ok(Value::Bytes(payload.to_vec())),
            DataType::String => {
                return std::str::from_utf8(payload)
                    .map(|s| Value::String(s.to_owned()))
                    .map_err(|_| QualityReason::TypeMismatch);
            }
            _ => {}
        }
    }
    let text = std::str::from_utf8(payload).map_err(|_| QualityReason::TypeMismatch)?;
    match (parsed.json(), pointer) {
        (Some(json), Some(p)) => convert(json.pointer(p).ok_or(QualityReason::TypeMismatch)?, ty),
        (Some(json), None) => convert(json, ty),
        // Plain text such as `21.5` is JSON already; `hello` is not: keep it as a string.
        (None, None) => convert(&Json::String(text.trim().to_owned()), ty),
        (None, Some(_)) => Err(QualityReason::TypeMismatch),
    }
}

fn convert(j: &Json, ty: &DataType) -> Result<Value, QualityReason> {
    let bad = || QualityReason::TypeMismatch;
    // Before the clone: every point and the cache keep their own copy.
    if matches!(ty, DataType::String | DataType::Json) && is_huge(j) {
        return Err(bad());
    }
    let int = |lo: i128, hi: i128| -> Result<i128, QualityReason> {
        let n = match j {
            Json::Number(n) => n
                .as_i64()
                .map(i128::from)
                .or_else(|| n.as_u64().map(i128::from))
                .or_else(|| {
                    n.as_f64()
                        .filter(|f| f.fract() == 0.0 && f.abs() < 1e18)
                        .map(|f| f as i128)
                }),
            Json::String(s) => s.trim().parse::<i128>().ok(),
            _ => None,
        }
        .ok_or_else(bad)?;
        (lo..=hi).contains(&n).then_some(n).ok_or_else(bad)
    };
    let float = || -> Result<f64, QualityReason> {
        match j {
            Json::Number(n) => n.as_f64(),
            Json::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        }
        .ok_or_else(bad)
    };
    // The ranges make every cast below lossless.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Ok(match ty {
        DataType::Bool => Value::Bool(match j {
            Json::Bool(b) => *b,
            Json::String(s) if s.eq_ignore_ascii_case("true") => true,
            Json::String(s) if s.eq_ignore_ascii_case("false") => false,
            Json::Number(n) if n.as_i64() == Some(1) => true,
            Json::Number(n) if n.as_i64() == Some(0) => false,
            _ => return Err(bad()),
        }),
        DataType::Int8 => Value::I8(int(i128::from(i8::MIN), i128::from(i8::MAX))? as i8),
        DataType::Int16 => Value::I16(int(i128::from(i16::MIN), i128::from(i16::MAX))? as i16),
        DataType::Int32 => Value::I32(int(i128::from(i32::MIN), i128::from(i32::MAX))? as i32),
        DataType::Int64 => Value::I64(int(i128::from(i64::MIN), i128::from(i64::MAX))? as i64),
        DataType::UInt8 => Value::U8(int(0, i128::from(u8::MAX))? as u8),
        DataType::UInt16 => Value::U16(int(0, i128::from(u16::MAX))? as u16),
        DataType::UInt32 => Value::U32(int(0, i128::from(u32::MAX))? as u32),
        DataType::UInt64 => Value::U64(int(0, i128::from(u64::MAX))? as u64),
        DataType::Float32 => Value::F32(float()? as f32),
        DataType::Float64 => Value::F64(float()?),
        DataType::String => Value::String(match j {
            Json::String(s) => s.clone(),
            Json::Null | Json::Array(_) | Json::Object(_) => return Err(bad()),
            other => other.to_string(),
        }),
        DataType::Json => Value::Json(j.clone()),
        DataType::Bytes | DataType::DateTime | DataType::Array(_) => return Err(bad()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_value_too_large_to_keep_is_bad() {
        let text = "a".repeat(MAX_VALUE + 1);
        let quoted = format!("{{\"v\":\"{text}\"}}");
        for (payload, pointer, ty) in [
            (text.as_str(), None, DataType::String),
            (text.as_str(), None, DataType::Bytes),
            (quoted.as_str(), Some("/v"), DataType::String),
            (quoted.as_str(), Some("/v"), DataType::Json),
            (quoted.as_str(), None, DataType::Json),
        ] {
            assert_eq!(
                x(payload, pointer, ty),
                Err(QualityReason::TypeMismatch),
                "{pointer:?}"
            );
        }
    }

    #[test]
    fn a_document_of_very_many_elements_is_not_parsed() {
        let many = format!("{{\"v\":1,\"a\":[{}0]}}", "0,".repeat(MAX_ELEMENTS));
        assert_eq!(
            x(&many, Some("/v"), DataType::Int32),
            Err(QualityReason::TypeMismatch)
        );
        // Commas inside a string are not elements.
        let text = format!("{{\"v\":1,\"s\":\"{}\"}}", ",".repeat(MAX_ELEMENTS * 2));
        assert_eq!(x(&text, Some("/v"), DataType::Int32), Ok(Value::I32(1)));
    }

    fn x(payload: &str, ptr: Option<&str>, ty: DataType) -> Result<Value, QualityReason> {
        extract(&Parsed::new(payload.as_bytes()), ptr, &ty)
    }

    #[test]
    fn plain_payloads() {
        assert_eq!(x("21.5", None, DataType::Float64), Ok(Value::F64(21.5)));
        assert_eq!(x(" 7 ", None, DataType::Int32), Ok(Value::I32(7)));
        assert_eq!(x("true", None, DataType::Bool), Ok(Value::Bool(true)));
        assert_eq!(
            x("hello", None, DataType::String),
            Ok(Value::String("hello".into()))
        );
        assert_eq!(
            x("\"q\"", None, DataType::String),
            Ok(Value::String("\"q\"".into()))
        );
        assert_eq!(
            extract(&Parsed::new(&[1, 2, 3]), None, &DataType::Bytes),
            Ok(Value::Bytes(vec![1, 2, 3]))
        );
        assert_eq!(
            x("{\"a\":1}", None, DataType::Json),
            Ok(Value::Json(serde_json::json!({"a": 1})))
        );
    }

    #[test]
    fn json_pointer_selects() {
        let p = r#"{"value": 20.5, "n": {"x": 3}, "ok": false, "s": "42"}"#;
        assert_eq!(
            x(p, Some("/value"), DataType::Float64),
            Ok(Value::F64(20.5))
        );
        assert_eq!(x(p, Some("/n/x"), DataType::UInt16), Ok(Value::U16(3)));
        assert_eq!(x(p, Some("/ok"), DataType::Bool), Ok(Value::Bool(false)));
        assert_eq!(x(p, Some("/s"), DataType::Int32), Ok(Value::I32(42)));
        assert_eq!(
            x(p, Some("/missing"), DataType::Float64),
            Err(QualityReason::TypeMismatch)
        );
        assert_eq!(
            x("{not json", Some("/a"), DataType::Float64),
            Err(QualityReason::TypeMismatch)
        );
    }

    #[test]
    fn nothing_is_guessed() {
        for (p, t) in [
            ("1.5", DataType::Int32),
            ("300", DataType::UInt8),
            ("-1", DataType::UInt16),
            ("99999999999", DataType::Int32),
            ("yes", DataType::Bool),
            ("2", DataType::Bool),
            ("abc", DataType::Float64),
            ("null", DataType::Float64),
        ] {
            assert_eq!(
                x(p, None, t.clone()),
                Err(QualityReason::TypeMismatch),
                "{p} as {t:?}"
            );
        }
        assert_eq!(
            extract(&Parsed::new(&[0xFF, 0xFE]), None, &DataType::String),
            Err(QualityReason::TypeMismatch)
        );
        assert_eq!(x("1.0", None, DataType::Int32), Ok(Value::I32(1)));
        // a string point without a pointer is the payload as text; inside JSON it must be a scalar
        assert_eq!(
            x("[1]", None, DataType::String),
            Ok(Value::String("[1]".into()))
        );
        assert_eq!(
            x(r#"{"a":[1]}"#, Some("/a"), DataType::String),
            Err(QualityReason::TypeMismatch)
        );
    }

    proptest! {
        #[test]
        fn arbitrary_bytes_never_panic(payload in proptest::collection::vec(any::<u8>(), 0..200), ptr in proptest::option::of("[/a-z0-9]{0,8}")) {
            for ty in [DataType::Bool, DataType::Int8, DataType::UInt64, DataType::Float32, DataType::String, DataType::Json, DataType::Bytes] {
                let _ = extract(&Parsed::new(&payload), ptr.as_deref(), &ty);
            }
        }
    }
}
