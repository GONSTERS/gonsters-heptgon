//! OPC UA values and status codes to readings.

use heptgon_connector_sdk::{ConnectorError, Reading};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::time::UtcTime;
use heptgon_core::value::{ArrayValue, DataType, Value};
use opcua::types::{DataValue, StatusCode, Variant};

/// The value of a variant, in the type the source gave. The pipeline converts it exactly to the
/// point's declared type or marks the sample bad (FR-D01); nothing is converted here.
pub(crate) fn value(v: &Variant) -> Option<Value> {
    Some(match v {
        Variant::Boolean(b) => Value::Bool(*b),
        Variant::SByte(n) => Value::I8(*n),
        Variant::Byte(n) => Value::U8(*n),
        Variant::Int16(n) => Value::I16(*n),
        Variant::UInt16(n) => Value::U16(*n),
        Variant::Int32(n) => Value::I32(*n),
        Variant::UInt32(n) => Value::U32(*n),
        Variant::Int64(n) => Value::I64(*n),
        Variant::UInt64(n) => Value::U64(*n),
        Variant::Float(n) => Value::F32(*n),
        Variant::Double(n) => Value::F64(*n),
        Variant::String(s) => Value::String(s.value().clone().unwrap_or_default()),
        Variant::ByteString(b) => Value::Bytes(b.value.clone().unwrap_or_default()),
        Variant::Array(a) => {
            let items: Option<Vec<Value>> = a.values.iter().map(value).collect();
            let items = items?;
            let element = match items.first()? {
                Value::Bool(_) => DataType::Bool,
                Value::I8(_) => DataType::Int8,
                Value::U8(_) => DataType::UInt8,
                Value::I16(_) => DataType::Int16,
                Value::U16(_) => DataType::UInt16,
                Value::I32(_) => DataType::Int32,
                Value::U32(_) => DataType::UInt32,
                Value::I64(_) => DataType::Int64,
                Value::U64(_) => DataType::UInt64,
                Value::F32(_) => DataType::Float32,
                Value::F64(_) => DataType::Float64,
                Value::String(_) => DataType::String,
                _ => return None,
            };
            Value::Array(ArrayValue::new(element, items).ok()?)
        }
        _ => return None,
    })
}

/// The source timestamp of a data value, if it has a valid one.
pub(crate) fn source_time(dv: &DataValue) -> Option<UtcTime> {
    let nanos = dv.source_timestamp?.as_chrono().timestamp_nanos_opt()?;
    UtcTime::from_unix_nanos(i128::from(nanos)).ok()
}

/// Status severity to quality (FR-C05). Good, uncertain and bad follow the two severity bits of
/// the status code. The reason says the source reported it; the exact code is not published
/// (free text never goes to topics, ADR-0005). A wrong node id is a configuration problem.
pub(crate) fn reading(dv: &DataValue) -> Reading {
    let status = dv.status.unwrap_or(StatusCode::Good);
    let value = dv.value.as_ref().and_then(value);
    if status.is_good() {
        return match (dv.value.is_some(), value) {
            (true, Some(v)) => Reading::good(v, source_time(dv)),
            // Good status but a value we cannot represent (a structure, a matrix, ...).
            _ => Reading::bad(QualityReason::TypeMismatch),
        };
    }
    let reason = if status == StatusCode::BadNodeIdUnknown
        || status == StatusCode::BadNodeIdInvalid
        || status == StatusCode::BadAttributeIdInvalid
    {
        QualityReason::ConfigError
    } else {
        QualityReason::SourceReported
    };
    if status.is_uncertain()
        && let Some(v) = value
    {
        return Reading {
            value: Some(v),
            quality: Quality::Uncertain,
            reason: Some(reason),
            source_ts: source_time(dv),
        };
    }
    Reading::bad(reason)
}

/// A failed service call to a connector error.
pub(crate) fn error(status: StatusCode, what: &str) -> ConnectorError {
    let name = status.to_string();
    let text = format!("{what}: {name}");
    if status == StatusCode::BadTimeout || status == StatusCode::BadRequestTimeout {
        ConnectorError::Timeout(text)
    } else if status == StatusCode::BadNodeIdUnknown || status == StatusCode::BadNodeIdInvalid {
        ConnectorError::Config(text)
    } else if name.contains("Certificate")
        || name.contains("Identity")
        || name.contains("Security")
        || name.contains("Connection")
        || name.contains("Session")
        || name.contains("SecureChannel")
        || status == StatusCode::BadNotConnected
        || status == StatusCode::BadServerNotConnected
        || status == StatusCode::BadCommunicationError
        || status == StatusCode::BadNoCommunication
        || status == StatusCode::BadServerHalted
        || status == StatusCode::BadUserAccessDenied
    {
        // Retried with backoff: the operator can fix certificates or credentials on the server
        // without restarting Heptgon.
        ConnectorError::Connect(text)
    } else {
        ConnectorError::Protocol(text)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn dv(value: Variant, status: StatusCode) -> DataValue {
        DataValue {
            value: Some(value),
            status: Some(status),
            ..DataValue::null()
        }
    }

    #[test]
    fn every_scalar_keeps_its_type() {
        let cases = [
            (Variant::Boolean(true), Value::Bool(true)),
            (Variant::SByte(-1), Value::I8(-1)),
            (Variant::Byte(1), Value::U8(1)),
            (Variant::Int16(-2), Value::I16(-2)),
            (Variant::UInt16(2), Value::U16(2)),
            (Variant::Int32(-3), Value::I32(-3)),
            (Variant::UInt32(3), Value::U32(3)),
            (Variant::Int64(-4), Value::I64(-4)),
            (Variant::UInt64(4), Value::U64(4)),
            (Variant::Float(1.5), Value::F32(1.5)),
            (Variant::Double(2.5), Value::F64(2.5)),
            (Variant::from("x"), Value::String("x".into())),
        ];
        for (v, want) in cases {
            assert_eq!(value(&v), Some(want));
        }
        assert_eq!(value(&Variant::Empty), None);
    }

    #[test]
    fn arrays_keep_their_element_type() {
        let v = Variant::from(vec![1i16, 2, 3]);
        let Some(Value::Array(a)) = value(&v) else {
            unreachable!("not an array")
        };
        assert_eq!(a.items(), [Value::I16(1), Value::I16(2), Value::I16(3)]);
    }

    #[test]
    fn status_decides_the_quality() {
        let good = reading(&dv(Variant::Int32(5), StatusCode::Good));
        assert_eq!(
            (good.quality, good.value),
            (Quality::Good, Some(Value::I32(5)))
        );
        let unc = reading(&dv(Variant::Int32(5), StatusCode::UncertainLastUsableValue));
        assert_eq!(
            (unc.quality, unc.reason),
            (Quality::Uncertain, Some(QualityReason::SourceReported))
        );
        assert_eq!(unc.value, Some(Value::I32(5)));
        let bad = reading(&dv(Variant::Int32(5), StatusCode::BadSensorFailure));
        assert_eq!(
            (bad.quality, bad.reason, bad.value),
            (Quality::Bad, Some(QualityReason::SourceReported), None)
        );
        let missing = reading(&dv(Variant::Int32(5), StatusCode::BadNodeIdUnknown));
        assert_eq!(missing.reason, Some(QualityReason::ConfigError));
        // Good status with a value we cannot represent is never a good value.
        let odd = reading(&dv(Variant::Empty, StatusCode::Good));
        assert_eq!(
            (odd.quality, odd.reason),
            (Quality::Bad, Some(QualityReason::TypeMismatch))
        );
    }

    #[test]
    fn failed_calls_map_to_the_right_error() {
        assert!(matches!(
            error(StatusCode::BadTimeout, "read"),
            ConnectorError::Timeout(_)
        ));
        assert!(matches!(
            error(StatusCode::BadNodeIdUnknown, "read"),
            ConnectorError::Config(_)
        ));
        assert!(matches!(
            error(StatusCode::BadCertificateUntrusted, "connect"),
            ConnectorError::Connect(_)
        ));
        assert!(matches!(
            error(StatusCode::BadServerHalted, "read"),
            ConnectorError::Connect(_)
        ));
        assert!(matches!(
            error(StatusCode::BadInternalError, "read"),
            ConnectorError::Protocol(_)
        ));
    }
}
