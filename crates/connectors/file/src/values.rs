//! From the text of a file to typed values.

use heptgon_connector_sdk::Reading;
use heptgon_core::quality::QualityReason;
use heptgon_core::time::UtcTime;
use heptgon_core::value::{DataType, Value};
use serde_json::Value as Json;

use crate::source::Content;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    Csv,
    Json,
}

impl Format {
    pub(crate) fn of(name: &str) -> Option<Self> {
        match name.rsplit_once('.')?.1 {
            "csv" => Some(Self::Csv),
            "json" => Some(Self::Json),
            _ => None,
        }
    }

    pub(crate) fn address_ok(self, address: &str) -> bool {
        match self {
            Self::Csv => !address.is_empty(),
            Self::Json => address.starts_with('/'),
        }
    }

    pub(crate) fn address_help(self) -> &'static str {
        match self {
            Self::Csv => "a column name of the header",
            Self::Json => "a JSON Pointer such as /line/temperature",
        }
    }
}

/// One CSV line. A quoted field may hold commas and doubled quotes, not a line break. `None` when
/// a quote is not closed.
pub(crate) fn fields(line: &str) -> Option<Vec<String>> {
    let mut out = vec![String::new()];
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        let field = out.last_mut()?;
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            '"' if quoted => quoted = false,
            '"' if field.is_empty() => quoted = true,
            ',' if !quoted => out.push(String::new()),
            c => field.push(c),
        }
    }
    (!quoted).then_some(out)
}

fn number(text: &str, ty: &DataType) -> Option<Value> {
    if *ty == DataType::Float32 {
        let v: f32 = text.parse().ok()?;
        return v.is_finite().then_some(Value::F32(v));
    }
    // Integers first: a large one must not pass through f64.
    let value = match (text.parse::<i64>(), text.parse::<u64>()) {
        (Ok(n), _) => Value::I64(n),
        (_, Ok(n)) => Value::U64(n),
        _ => Value::F64(text.parse::<f64>().ok().filter(|v| v.is_finite())?),
    };
    value.coerce(ty).ok()
}

/// Text of a CSV cell. An empty cell is a value that the writer did not have.
pub(crate) fn typed(text: &str, ty: &DataType) -> Result<Value, QualityReason> {
    let mismatch = QualityReason::TypeMismatch;
    if *ty == DataType::String {
        return Ok(Value::String(text.to_owned()));
    }
    let text = text.trim();
    if text.is_empty() {
        return Err(QualityReason::SourceReported);
    }
    match ty {
        DataType::Bool => match text {
            "true" | "1" => Ok(Value::Bool(true)),
            "false" | "0" => Ok(Value::Bool(false)),
            _ => Err(mismatch),
        },
        _ => number(text, ty).ok_or(mismatch),
    }
}

fn json(found: &Json, ty: &DataType) -> Result<Value, QualityReason> {
    let mismatch = QualityReason::TypeMismatch;
    match (found, ty) {
        (Json::Null, _) => Err(QualityReason::SourceReported),
        (Json::Bool(b), DataType::Bool) => Ok(Value::Bool(*b)),
        (Json::String(s), DataType::String) => Ok(Value::String(s.clone())),
        (Json::Number(n), _) => number(&n.to_string(), ty).ok_or(mismatch),
        _ => Err(mismatch),
    }
}

impl Content {
    pub(crate) fn reading(&self, address: &str, ty: &DataType, at: Option<UtcTime>) -> Reading {
        let value = match self {
            Self::Json(document) => document
                .pointer(address)
                .ok_or(QualityReason::SourceReported)
                .and_then(|found| json(found, ty)),
            Self::Csv(row) => row
                .iter()
                .find(|(name, _)| name == address)
                .ok_or(QualityReason::SourceReported)
                .and_then(|(_, text)| typed(text, ty)),
        };
        match value {
            Ok(value) => Reading::good(value, at),
            Err(reason) => Reading::bad(reason),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn lines_and_cells() {
        assert_eq!(
            fields(r#"a,"b,c","say ""hi""","#),
            Some(vec![
                "a".into(),
                "b,c".into(),
                "say \"hi\"".into(),
                String::new()
            ])
        );
        assert_eq!(fields("\"open"), None);
        assert_eq!(typed(" 7 ", &DataType::Int8), Ok(Value::I8(7)));
        assert_eq!(
            typed("18446744073709551615", &DataType::UInt64),
            Ok(Value::U64(u64::MAX))
        );
        for (text, ty) in [
            ("128", DataType::Int8),
            ("1.5", DataType::Int32),
            ("NaN", DataType::Float64),
            ("yes", DataType::Bool),
        ] {
            assert_eq!(typed(text, &ty), Err(QualityReason::TypeMismatch), "{text}");
        }
    }

    proptest! {
        #[test]
        fn random_lines_never_panic(line in "\\PC{0,80}") {
            if let Some(f) = fields(&line) {
                for text in f {
                    let _ = typed(&text, &DataType::Float32);
                }
            }
        }
    }
}
