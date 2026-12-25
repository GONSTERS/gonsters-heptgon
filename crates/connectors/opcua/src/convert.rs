//! OPC UA values and status codes to readings.

use heptgon_connector_sdk::{ConnectorError, Reading};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::time::UtcTime;
use heptgon_core::value::{ArrayValue, DataType, Value};
use opcua::types::{DataValue, Identifier, StatusCode, Variant};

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

/// The point type that holds what a variable with these `DataType` and `ValueRank` attributes
/// reads as. Only the built-in types, and only scalars and one dimensional arrays of them.
pub(crate) fn data_type(id: &DataValue, rank: &DataValue) -> Option<DataType> {
    let (Variant::NodeId(id), Variant::Int32(rank)) = (id.value.as_ref()?, rank.value.as_ref()?)
    else {
        return None;
    };
    let (0, Identifier::Numeric(n)) = (id.namespace, &id.identifier) else {
        return None;
    };
    let item = match n {
        1 => DataType::Bool,
        2 => DataType::Int8,
        3 => DataType::UInt8,
        4 => DataType::Int16,
        5 => DataType::UInt16,
        6 => DataType::Int32,
        7 => DataType::UInt32,
        8 => DataType::Int64,
        9 => DataType::UInt64,
        10 => DataType::Float32,
        11 => DataType::Float64,
        12 => DataType::String,
        15 => DataType::Bytes,
        _ => return None,
    };
    // 0 is "one or more dimensions": what servers declare for a plain array too.
    match rank {
        -1 => Some(item),
        0 | 1 => DataType::array_of(item).ok(),
        _ => None,
    }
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
    fn a_data_type_is_named_only_when_a_point_can_hold_it() {
        let of = |ns: u16, n: u32, rank: i32| {
            let value = |v| DataValue {
                value: Some(v),
                ..DataValue::default()
            };
            let id = value(Variant::from(opcua::types::NodeId::new(ns, n)));
            data_type(&id, &value(Variant::Int32(rank))).map(|t| t.to_string())
        };
        assert_eq!(of(0, 11, -1).as_deref(), Some("float64"));
        assert_eq!(of(0, 15, -1).as_deref(), Some("bytes"));
        assert_eq!(of(0, 4, 1).as_deref(), Some("array<int16>"));
        assert_eq!(of(0, 4, 0).as_deref(), Some("array<int16>"));
        // A matrix, any rank, a structure, a type of the server's own.
        for (ns, n, rank) in [(0, 4, 2), (0, 4, -2), (0, 862, -1), (2, 11, -1)] {
            assert_eq!(of(ns, n, rank), None, "{ns} {n} {rank}");
        }
        assert_eq!(
            data_type(&DataValue::default(), &DataValue::default()),
            None
        );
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
