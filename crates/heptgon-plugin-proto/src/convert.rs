//! Between the protocol messages and the core types.

use heptgon_connector_sdk::{ConnectorError, Reading};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::time::UtcTime;
use heptgon_core::value::{ArrayValue, DataType, Value};
use tonic::{Code, Status};

use crate::v1;
use v1::value::Kind;

/// Nesting that a peer may use; arrays hold scalars only.
const MAX_DEPTH: u8 = 1;

fn nanos(t: &UtcTime) -> Option<i64> {
    i64::try_from(t.unix_nanos()).ok()
}

fn time(ns: i64) -> Option<UtcTime> {
    UtcTime::from_unix_nanos(ns.into()).ok()
}

fn value(v: &Value) -> v1::Value {
    let kind = match v {
        Value::Bool(v) => Some(Kind::Boolean(*v)),
        Value::I8(v) => Some(Kind::Signed((*v).into())),
        Value::I16(v) => Some(Kind::Signed((*v).into())),
        Value::I32(v) => Some(Kind::Signed((*v).into())),
        Value::I64(v) => Some(Kind::Signed(*v)),
        Value::U8(v) => Some(Kind::Unsigned((*v).into())),
        Value::U16(v) => Some(Kind::Unsigned((*v).into())),
        Value::U32(v) => Some(Kind::Unsigned((*v).into())),
        Value::U64(v) => Some(Kind::Unsigned(*v)),
        Value::F32(v) => Some(Kind::Float((*v).into())),
        Value::F64(v) => Some(Kind::Float(*v)),
        Value::String(v) => Some(Kind::Text(v.clone())),
        Value::Bytes(v) => Some(Kind::Raw(v.clone())),
        Value::DateTime(t) => nanos(t).map(Kind::UnixNanos),
        Value::Json(v) => Some(Kind::Json(v.to_string())),
        Value::Array(a) => Some(Kind::List(v1::List {
            items: a.items().iter().map(value).collect(),
        })),
    };
    v1::Value { kind }
}

fn from_value(v: v1::Value, ty: &DataType, depth: u8) -> Option<Value> {
    let v = match v.kind? {
        Kind::Boolean(v) => Value::Bool(v),
        Kind::Signed(v) => Value::I64(v),
        Kind::Unsigned(v) => Value::U64(v),
        Kind::Float(v) => Value::F64(v),
        Kind::Text(v) => Value::String(v),
        Kind::Raw(v) => Value::Bytes(v),
        Kind::UnixNanos(v) => Value::DateTime(time(v)?),
        Kind::Json(v) => Value::Json(serde_json::from_str(&v).ok()?),
        Kind::List(list) => {
            let DataType::Array(item) = ty else {
                return None;
            };
            if depth >= MAX_DEPTH {
                return None;
            }
            let items = list
                .items
                .into_iter()
                .map(|v| from_value(v, item, depth + 1))
                .collect::<Option<Vec<_>>>()?;
            return ArrayValue::new((**item).clone(), items)
                .ok()
                .map(Value::Array);
        }
    };
    v.coerce(ty).ok()
}

/// A reading as it goes on the wire.
#[must_use]
pub fn reading(r: &Reading) -> v1::Reading {
    use QualityReason as R;
    let quality = match r.quality {
        Quality::Good => v1::Quality::Good,
        Quality::Uncertain => v1::Quality::Uncertain,
        Quality::Bad => v1::Quality::Bad,
    };
    let reason = match r.reason {
        None => v1::Reason::None,
        Some(R::CommFailure) => v1::Reason::CommFailure,
        Some(R::Timeout) => v1::Reason::Timeout,
        Some(R::Stale) => v1::Reason::Stale,
        Some(R::ConfigError) => v1::Reason::ConfigError,
        Some(R::TypeMismatch) => v1::Reason::TypeMismatch,
        Some(R::SourceReported) => v1::Reason::SourceReported,
        Some(R::NonFinite) => v1::Reason::NonFinite,
        Some(R::SimulatedFault | R::Unknown) => v1::Reason::Unknown,
    };
    v1::Reading {
        value: r.value.as_ref().map(value),
        quality: quality.into(),
        reason: reason.into(),
        source_unix_nanos: r.source_ts.as_ref().and_then(nanos),
    }
}

/// A reading from a peer, as the declared type. A value that does not fit is `bad`, and so is
/// one that claims to be good without a value.
#[must_use]
pub fn to_reading(r: v1::Reading, ty: &DataType) -> Reading {
    use QualityReason as R;
    let reason = match r.reason() {
        v1::Reason::None => None,
        v1::Reason::CommFailure => Some(R::CommFailure),
        v1::Reason::Timeout => Some(R::Timeout),
        v1::Reason::Stale => Some(R::Stale),
        v1::Reason::ConfigError => Some(R::ConfigError),
        v1::Reason::TypeMismatch => Some(R::TypeMismatch),
        v1::Reason::SourceReported => Some(R::SourceReported),
        v1::Reason::NonFinite => Some(R::NonFinite),
        v1::Reason::Unknown => Some(R::Unknown),
    };
    let quality = match r.quality() {
        v1::Quality::Good => Quality::Good,
        v1::Quality::Uncertain => Quality::Uncertain,
        v1::Quality::Bad => Quality::Bad,
    };
    if quality == Quality::Bad {
        return Reading::bad(reason.unwrap_or(R::Unknown));
    }
    let source_ts = r.source_unix_nanos.and_then(time);
    match r.value.and_then(|v| from_value(v, ty, 0)) {
        Some(value) => Reading {
            value: Some(value),
            quality,
            reason,
            source_ts,
        },
        None => Reading::bad(R::TypeMismatch),
    }
}

/// A reading of an input of a processor, which has the type that the peer sent. Arrays are not
/// among the inputs and give `bad`.
#[must_use]
pub fn input(r: v1::Reading) -> Reading {
    let ty = match r.value.as_ref().and_then(|v| v.kind.as_ref()) {
        Some(Kind::Boolean(_)) => DataType::Bool,
        Some(Kind::Signed(_)) => DataType::Int64,
        Some(Kind::Unsigned(_)) => DataType::UInt64,
        Some(Kind::Text(_)) => DataType::String,
        Some(Kind::Raw(_)) => DataType::Bytes,
        Some(Kind::UnixNanos(_)) => DataType::DateTime,
        Some(Kind::Json(_)) => DataType::Json,
        _ => DataType::Float64,
    };
    to_reading(r, &ty)
}

/// A connector error as a gRPC status.
#[must_use]
pub fn status(e: &ConnectorError) -> Status {
    let code = match e {
        ConnectorError::Connect(_) => Code::Unavailable,
        ConnectorError::Timeout(_) => Code::DeadlineExceeded,
        ConnectorError::Protocol(_) => Code::Internal,
        ConnectorError::Config(_) => Code::InvalidArgument,
        ConnectorError::Unsupported(_) => Code::Unimplemented,
    };
    Status::new(code, e.to_string())
}

/// A gRPC status as a connector error. The message is cut: it is the peer's text.
#[must_use]
pub fn error(s: &Status) -> ConnectorError {
    let text: String = s
        .message()
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect();
    match s.code() {
        Code::Unavailable => ConnectorError::Connect(text),
        Code::DeadlineExceeded | Code::Cancelled => ConnectorError::Timeout(text),
        Code::InvalidArgument => ConnectorError::Config(text),
        Code::Unimplemented => ConnectorError::Unsupported(text),
        _ => ConnectorError::Protocol(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readings_keep_their_value_type_and_quality() {
        for (value, ty) in [
            (Value::I16(-5), DataType::Int16),
            (Value::U64(u64::MAX), DataType::UInt64),
            (Value::F32(1.5), DataType::Float32),
            (Value::String("x".into()), DataType::String),
            (Value::Bytes(vec![1, 2]), DataType::Bytes),
        ] {
            let r = Reading::good(value, time(1_700_000_000_000_000_000));
            assert_eq!(to_reading(reading(&r), &ty), r);
        }
        let bad = Reading::bad(QualityReason::Timeout);
        assert_eq!(to_reading(reading(&bad), &DataType::Bool), bad);
    }

    #[test]
    fn what_does_not_fit_is_bad() {
        let big = reading(&Reading::good(Value::I64(70_000), None));
        assert_eq!(
            to_reading(big, &DataType::Int16).reason,
            Some(QualityReason::TypeMismatch)
        );
        let empty = v1::Reading {
            quality: v1::Quality::Good.into(),
            ..v1::Reading::default()
        };
        assert_eq!(to_reading(empty, &DataType::Bool).quality, Quality::Bad);
    }
}
