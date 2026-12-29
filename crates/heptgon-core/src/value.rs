//! Typed values and conversion between types (FR-D01, FR-D06 type coercion).
//!
//! Conversions are **exact or they fail**: Heptgon never rounds, truncates or wraps a value to
//! make it fit. A failed conversion becomes a `bad` sample with reason `type_mismatch` or
//! `non_finite`, not a silently altered number.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::quality::QualityReason;
use crate::time::UtcTime;

/// The declared type of a point.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DataType {
    /// `true` or `false`.
    Bool,
    /// Signed 8-bit integer.
    Int8,
    /// Signed 16-bit integer.
    Int16,
    /// Signed 32-bit integer.
    Int32,
    /// Signed 64-bit integer.
    Int64,
    /// Unsigned 8-bit integer.
    UInt8,
    /// Unsigned 16-bit integer.
    UInt16,
    /// Unsigned 32-bit integer.
    UInt32,
    /// Unsigned 64-bit integer.
    UInt64,
    /// 32-bit float.
    Float32,
    /// 64-bit float.
    Float64,
    /// UTF-8 text.
    String,
    /// Raw bytes.
    Bytes,
    /// A UTC date and time.
    DateTime,
    /// Any JSON value.
    Json,
    /// An array of scalars. The element type is never an array or JSON.
    Array(Box<DataType>),
}

/// Why a data type name was rejected.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DataTypeError {
    /// The name is not a known type.
    #[error("unknown type '{name}'")]
    Unknown {
        /// The rejected text.
        name: String,
    },
    /// An array element type was an array or JSON.
    #[error("array elements must be scalars, '{item}' is not allowed")]
    NonScalarItem {
        /// The rejected element type.
        item: String,
    },
}

impl DataType {
    /// Builds an array type, checking that the element type is a scalar.
    ///
    /// # Errors
    /// Returns an error if `item` is an array or JSON.
    pub fn array_of(item: Self) -> Result<Self, DataTypeError> {
        if item.is_scalar() {
            Ok(Self::Array(Box::new(item)))
        } else {
            Err(DataTypeError::NonScalarItem {
                item: item.to_string(),
            })
        }
    }

    /// True for every type except arrays and JSON.
    #[must_use]
    pub fn is_scalar(&self) -> bool {
        !matches!(self, Self::Array(_) | Self::Json)
    }

    /// The type name used in the `meta` payload. For arrays this is `array`; see [`Self::item`].
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Int8 => "int8",
            Self::Int16 => "int16",
            Self::Int32 => "int32",
            Self::Int64 => "int64",
            Self::UInt8 => "uint8",
            Self::UInt16 => "uint16",
            Self::UInt32 => "uint32",
            Self::UInt64 => "uint64",
            Self::Float32 => "float32",
            Self::Float64 => "float64",
            Self::String => "string",
            Self::Bytes => "bytes",
            Self::DateTime => "datetime",
            Self::Json => "json",
            Self::Array(_) => "array",
        }
    }

    /// The element type of an array, `None` for every other type.
    #[must_use]
    pub fn item(&self) -> Option<&Self> {
        match self {
            Self::Array(item) => Some(item),
            _ => None,
        }
    }
}

impl fmt::Display for DataType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Array(item) => write!(f, "array<{item}>"),
            other => f.write_str(other.name()),
        }
    }
}

impl FromStr for DataType {
    type Err = DataTypeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(inner) = s.strip_prefix("array<").and_then(|r| r.strip_suffix('>')) {
            // Refused before it is parsed: a name of many `array<` must not recurse.
            if inner.starts_with("array<") {
                return Err(DataTypeError::NonScalarItem {
                    item: inner.chars().take(64).collect(),
                });
            }
            return Self::array_of(inner.parse()?);
        }
        Ok(match s {
            "bool" => Self::Bool,
            "int8" => Self::Int8,
            "int16" => Self::Int16,
            "int32" => Self::Int32,
            "int64" => Self::Int64,
            "uint8" => Self::UInt8,
            "uint16" => Self::UInt16,
            "uint32" => Self::UInt32,
            "uint64" => Self::UInt64,
            "float32" => Self::Float32,
            "float64" => Self::Float64,
            "string" => Self::String,
            "bytes" => Self::Bytes,
            "datetime" => Self::DateTime,
            "json" => Self::Json,
            _ => return Err(DataTypeError::Unknown { name: s.to_owned() }),
        })
    }
}

impl Serialize for DataType {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for DataType {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// A typed array whose items all have the same scalar type.
#[derive(Debug, Clone, PartialEq)]
pub struct ArrayValue {
    item_type: DataType,
    items: Vec<Value>,
}

/// Why an array could not be built.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ArrayError {
    /// The declared element type is not a scalar.
    #[error(transparent)]
    ItemType(#[from] DataTypeError),
    /// An item does not have the declared element type.
    #[error("item {index} has type {found}, expected {expected}")]
    ItemMismatch {
        /// Position of the item.
        index: usize,
        /// Declared element type.
        expected: String,
        /// Actual type.
        found: String,
    },
}

impl ArrayValue {
    /// Builds an array, checking every item against `item_type`.
    ///
    /// # Errors
    /// Returns an error if `item_type` is not a scalar or an item has another type.
    pub fn new(item_type: DataType, items: Vec<Value>) -> Result<Self, ArrayError> {
        DataType::array_of(item_type.clone())?;
        for (index, item) in items.iter().enumerate() {
            let found = item.data_type();
            if found != item_type {
                return Err(ArrayError::ItemMismatch {
                    index,
                    expected: item_type.to_string(),
                    found: found.to_string(),
                });
            }
        }
        Ok(Self { item_type, items })
    }

    /// The element type.
    #[must_use]
    pub fn item_type(&self) -> &DataType {
        &self.item_type
    }

    /// The items.
    #[must_use]
    pub fn items(&self) -> &[Value] {
        &self.items
    }
}

/// A typed value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Boolean.
    Bool(bool),
    /// Signed 8-bit integer.
    I8(i8),
    /// Signed 16-bit integer.
    I16(i16),
    /// Signed 32-bit integer.
    I32(i32),
    /// Signed 64-bit integer.
    I64(i64),
    /// Unsigned 8-bit integer.
    U8(u8),
    /// Unsigned 16-bit integer.
    U16(u16),
    /// Unsigned 32-bit integer.
    U32(u32),
    /// Unsigned 64-bit integer.
    U64(u64),
    /// 32-bit float.
    F32(f32),
    /// 64-bit float.
    F64(f64),
    /// UTF-8 text.
    String(String),
    /// Raw bytes.
    Bytes(Vec<u8>),
    /// A UTC date and time.
    DateTime(UtcTime),
    /// Any JSON value.
    Json(serde_json::Value),
    /// An array of scalars.
    Array(ArrayValue),
}

/// Why a conversion failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CoerceError {
    /// The two types are not convertible at all.
    #[error("cannot convert {from} to {to}")]
    TypeMismatch {
        /// Source type.
        from: String,
        /// Target type.
        to: String,
    },
    /// The number does not fit the target type's range.
    #[error("value {value} is out of range for {to}")]
    OutOfRange {
        /// The value, as text.
        value: String,
        /// Target type.
        to: String,
    },
    /// The number fits the range but cannot be represented exactly.
    #[error("value {value} cannot be represented exactly as {to}")]
    Inexact {
        /// The value, as text.
        value: String,
        /// Target type.
        to: String,
    },
    /// A NaN or infinite float cannot become an integer.
    #[error("a non-finite number cannot be converted to {to}")]
    NonFinite {
        /// Target type.
        to: String,
    },
}

impl CoerceError {
    /// The quality reason a sample gets when this conversion fails.
    #[must_use]
    pub fn quality_reason(&self) -> QualityReason {
        match self {
            Self::NonFinite { .. } => QualityReason::NonFinite,
            _ => QualityReason::TypeMismatch,
        }
    }
}

impl Value {
    /// The type of this value.
    #[must_use]
    pub fn data_type(&self) -> DataType {
        match self {
            Self::Bool(_) => DataType::Bool,
            Self::I8(_) => DataType::Int8,
            Self::I16(_) => DataType::Int16,
            Self::I32(_) => DataType::Int32,
            Self::I64(_) => DataType::Int64,
            Self::U8(_) => DataType::UInt8,
            Self::U16(_) => DataType::UInt16,
            Self::U32(_) => DataType::UInt32,
            Self::U64(_) => DataType::UInt64,
            Self::F32(_) => DataType::Float32,
            Self::F64(_) => DataType::Float64,
            Self::String(_) => DataType::String,
            Self::Bytes(_) => DataType::Bytes,
            Self::DateTime(_) => DataType::DateTime,
            Self::Json(_) => DataType::Json,
            Self::Array(a) => DataType::Array(Box::new(a.item_type.clone())),
        }
    }

    /// True if this value, or an array item, is a NaN or infinite float.
    #[must_use]
    pub fn has_non_finite(&self) -> bool {
        match self {
            Self::F32(x) => !x.is_finite(),
            Self::F64(x) => !x.is_finite(),
            Self::Array(a) => a.items.iter().any(Self::has_non_finite),
            _ => false,
        }
    }

    /// The value as an integer, if it is one of the integer types.
    #[must_use]
    pub fn as_integer(&self) -> Option<i128> {
        Some(match *self {
            Self::I8(x) => x.into(),
            Self::I16(x) => x.into(),
            Self::I32(x) => x.into(),
            Self::I64(x) => x.into(),
            Self::U8(x) => x.into(),
            Self::U16(x) => x.into(),
            Self::U32(x) => x.into(),
            Self::U64(x) => x.into(),
            _ => return None,
        })
    }

    /// The value as a float, if it is one of the float types.
    #[must_use]
    pub fn as_float(&self) -> Option<f64> {
        match *self {
            Self::F32(x) => Some(f64::from(x)),
            Self::F64(x) => Some(x),
            _ => None,
        }
    }

    /// Any numeric value (integer or float) as `f64`. Large integers may lose precision.
    #[must_use]
    pub fn to_f64(&self) -> Option<f64> {
        #[allow(clippy::cast_precision_loss)]
        self.as_float()
            .or_else(|| self.as_integer().map(|n| n as f64))
    }

    /// Converts the value to `to`, exactly or not at all.
    ///
    /// Allowed: the same type; any integer to a wider or equal integer type or to a float when the
    /// number is representable; an integral float to an integer type when in range; `float32` to
    /// `float64`; `float64` to `float32` when exact; arrays item by item. Everything else,
    /// including text to number and bool to number, is a [`CoerceError::TypeMismatch`].
    ///
    /// # Errors
    /// Returns a [`CoerceError`] describing why the value does not fit.
    pub fn coerce(&self, to: &DataType) -> Result<Self, CoerceError> {
        if &self.data_type() == to {
            return Ok(self.clone());
        }
        if let (Self::Array(array), DataType::Array(item_to)) = (self, to) {
            let items = array
                .items
                .iter()
                .map(|item| item.coerce(item_to))
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(Self::Array(ArrayValue {
                item_type: (**item_to).clone(),
                items,
            }));
        }
        if let Some(n) = self.as_integer() {
            return Self::integer_to(self, n, to);
        }
        if let Some(x) = self.as_float() {
            return Self::float_to(self, x, to);
        }
        Err(self.mismatch(to))
    }

    fn mismatch(&self, to: &DataType) -> CoerceError {
        CoerceError::TypeMismatch {
            from: self.data_type().to_string(),
            to: to.to_string(),
        }
    }

    fn integer_to(source: &Self, n: i128, to: &DataType) -> Result<Self, CoerceError> {
        let out_of_range = || CoerceError::OutOfRange {
            value: n.to_string(),
            to: to.to_string(),
        };
        let inexact = || CoerceError::Inexact {
            value: n.to_string(),
            to: to.to_string(),
        };
        match to {
            DataType::Int8 => i8::try_from(n).map(Self::I8).map_err(|_| out_of_range()),
            DataType::Int16 => i16::try_from(n).map(Self::I16).map_err(|_| out_of_range()),
            DataType::Int32 => i32::try_from(n).map(Self::I32).map_err(|_| out_of_range()),
            DataType::Int64 => i64::try_from(n).map(Self::I64).map_err(|_| out_of_range()),
            DataType::UInt8 => u8::try_from(n).map(Self::U8).map_err(|_| out_of_range()),
            DataType::UInt16 => u16::try_from(n).map(Self::U16).map_err(|_| out_of_range()),
            DataType::UInt32 => u32::try_from(n).map(Self::U32).map_err(|_| out_of_range()),
            DataType::UInt64 => u64::try_from(n).map(Self::U64).map_err(|_| out_of_range()),
            DataType::Float32 => {
                #[allow(clippy::cast_precision_loss)]
                let f = n as f32;
                #[allow(clippy::cast_possible_truncation)]
                let exact = f.is_finite() && f as i128 == n;
                if exact {
                    Ok(Self::F32(f))
                } else {
                    Err(inexact())
                }
            }
            DataType::Float64 => {
                #[allow(clippy::cast_precision_loss)]
                let f = n as f64;
                #[allow(clippy::cast_possible_truncation)]
                let exact = f.is_finite() && f as i128 == n;
                if exact {
                    Ok(Self::F64(f))
                } else {
                    Err(inexact())
                }
            }
            _ => Err(source.mismatch(to)),
        }
    }

    fn float_to(source: &Self, x: f64, to: &DataType) -> Result<Self, CoerceError> {
        match to {
            DataType::Float64 => Ok(Self::F64(x)),
            DataType::Float32 => {
                if !x.is_finite() {
                    #[allow(clippy::cast_possible_truncation)]
                    return Ok(Self::F32(x as f32));
                }
                #[allow(clippy::cast_possible_truncation)]
                let y = x as f32;
                if y.is_infinite() {
                    return Err(CoerceError::OutOfRange {
                        value: x.to_string(),
                        to: to.to_string(),
                    });
                }
                if f64::from(y) == x {
                    Ok(Self::F32(y))
                } else {
                    Err(CoerceError::Inexact {
                        value: x.to_string(),
                        to: to.to_string(),
                    })
                }
            }
            DataType::Int8
            | DataType::Int16
            | DataType::Int32
            | DataType::Int64
            | DataType::UInt8
            | DataType::UInt16
            | DataType::UInt32
            | DataType::UInt64 => {
                if !x.is_finite() {
                    return Err(CoerceError::NonFinite { to: to.to_string() });
                }
                if x.fract() != 0.0 {
                    return Err(CoerceError::Inexact {
                        value: x.to_string(),
                        to: to.to_string(),
                    });
                }
                // Every 64-bit integer lies well inside this bound; beyond it nothing can fit.
                if x.abs() >= 2.0e19 {
                    return Err(CoerceError::OutOfRange {
                        value: x.to_string(),
                        to: to.to_string(),
                    });
                }
                #[allow(clippy::cast_possible_truncation)]
                let n = x as i128;
                Self::integer_to(source, n, to)
            }
            _ => Err(source.mismatch(to)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_type_name_of_very_many_arrays_is_refused_without_recursion() {
        let name = format!("{}bool{}", "array<".repeat(100_000), ">".repeat(100_000));
        assert!(name.parse::<DataType>().is_err());
    }

    fn ok(v: Value, to: DataType) -> Value {
        v.coerce(&to).unwrap()
    }

    #[test]
    fn data_type_names_round_trip() {
        for name in [
            "bool",
            "int8",
            "int16",
            "int32",
            "int64",
            "uint8",
            "uint16",
            "uint32",
            "uint64",
            "float32",
            "float64",
            "string",
            "bytes",
            "datetime",
            "json",
            "array<float64>",
            "array<uint16>",
        ] {
            let t: DataType = name.parse().unwrap();
            assert_eq!(t.to_string(), name);
        }
        assert_eq!(
            "array<float64>".parse::<DataType>().unwrap().item(),
            Some(&DataType::Float64)
        );
        assert_eq!(DataType::Float64.item(), None);
        assert_eq!(
            "array<float64>".parse::<DataType>().unwrap().name(),
            "array"
        );
    }

    #[test]
    fn data_type_rejects_bad_names() {
        assert!(matches!(
            "float".parse::<DataType>(),
            Err(DataTypeError::Unknown { .. })
        ));
        assert!(matches!(
            "Float64".parse::<DataType>(),
            Err(DataTypeError::Unknown { .. })
        ));
        assert!(matches!(
            "array<array<int8>>".parse::<DataType>(),
            Err(DataTypeError::NonScalarItem { .. })
        ));
        assert!(matches!(
            "array<json>".parse::<DataType>(),
            Err(DataTypeError::NonScalarItem { .. })
        ));
        assert!(matches!(
            "array<>".parse::<DataType>(),
            Err(DataTypeError::Unknown { .. })
        ));
    }

    #[test]
    fn data_type_serde_uses_the_text_form() {
        let t: DataType = serde_json::from_str("\"array<int32>\"").unwrap();
        assert_eq!(serde_json::to_string(&t).unwrap(), "\"array<int32>\"");
        assert!(serde_json::from_str::<DataType>("\"nope\"").is_err());
    }

    #[test]
    fn same_type_is_returned_unchanged() {
        assert_eq!(ok(Value::F64(1.5), DataType::Float64), Value::F64(1.5));
        assert_eq!(
            ok(Value::String("x".into()), DataType::String),
            Value::String("x".into())
        );
        assert!(Value::F64(f64::NAN).coerce(&DataType::Float64).is_ok());
    }

    #[test]
    fn integers_convert_when_in_range() {
        assert_eq!(ok(Value::U8(200), DataType::Int16), Value::I16(200));
        assert_eq!(ok(Value::I64(-5), DataType::Int8), Value::I8(-5));
        assert_eq!(
            ok(Value::U64(u64::MAX), DataType::UInt64),
            Value::U64(u64::MAX)
        );
        assert_eq!(ok(Value::I32(7), DataType::UInt32), Value::U32(7));
        assert!(matches!(
            Value::I32(-1).coerce(&DataType::UInt32),
            Err(CoerceError::OutOfRange { .. })
        ));
        assert!(matches!(
            Value::U64(u64::MAX).coerce(&DataType::Int64),
            Err(CoerceError::OutOfRange { .. })
        ));
        assert!(matches!(
            Value::I32(300).coerce(&DataType::UInt8),
            Err(CoerceError::OutOfRange { .. })
        ));
    }

    #[test]
    fn integers_become_floats_only_when_exact() {
        assert_eq!(
            ok(Value::I32(16_777_216), DataType::Float32),
            Value::F32(16_777_216.0)
        );
        assert!(matches!(
            Value::I32(16_777_217).coerce(&DataType::Float32),
            Err(CoerceError::Inexact { .. })
        ));
        assert_eq!(
            ok(Value::I64(1 << 53), DataType::Float64),
            Value::F64(9_007_199_254_740_992.0)
        );
        assert!(matches!(
            Value::I64((1 << 53) + 1).coerce(&DataType::Float64),
            Err(CoerceError::Inexact { .. })
        ));
        assert!(matches!(
            Value::U64(u64::MAX).coerce(&DataType::Float64),
            Err(CoerceError::Inexact { .. })
        ));
    }

    #[test]
    fn floats_become_integers_only_when_integral_and_in_range() {
        assert_eq!(ok(Value::F64(42.0), DataType::Int32), Value::I32(42));
        assert_eq!(ok(Value::F32(-0.0), DataType::Int16), Value::I16(0));
        // 2^63 fits u64 but not i64; 2^64 fits neither.
        assert_eq!(
            ok(Value::F64(9_223_372_036_854_775_808.0), DataType::UInt64),
            Value::U64(1 << 63)
        );
        assert!(matches!(
            Value::F64(9_223_372_036_854_775_808.0).coerce(&DataType::Int64),
            Err(CoerceError::OutOfRange { .. })
        ));
        assert!(matches!(
            Value::F64(18_446_744_073_709_551_616.0).coerce(&DataType::UInt64),
            Err(CoerceError::OutOfRange { .. })
        ));
        assert!(matches!(
            Value::F64(1.5).coerce(&DataType::Int32),
            Err(CoerceError::Inexact { .. })
        ));
        assert!(matches!(
            Value::F64(300.0).coerce(&DataType::UInt8),
            Err(CoerceError::OutOfRange { .. })
        ));
        assert!(matches!(
            Value::F64(1.0e30).coerce(&DataType::Int64),
            Err(CoerceError::OutOfRange { .. })
        ));
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let err = Value::F64(bad).coerce(&DataType::Int32).unwrap_err();
            assert!(matches!(err, CoerceError::NonFinite { .. }));
            assert_eq!(err.quality_reason(), QualityReason::NonFinite);
        }
    }

    #[test]
    fn float_widths() {
        assert_eq!(
            ok(Value::F32(0.1), DataType::Float64),
            Value::F64(f64::from(0.1_f32))
        );
        assert_eq!(ok(Value::F64(0.5), DataType::Float32), Value::F32(0.5));
        assert!(matches!(
            Value::F64(0.1).coerce(&DataType::Float32),
            Err(CoerceError::Inexact { .. })
        ));
        assert!(matches!(
            Value::F64(1.0e300).coerce(&DataType::Float32),
            Err(CoerceError::OutOfRange { .. })
        ));
        // Non-finite values keep their meaning across widths.
        assert!(matches!(ok(Value::F64(f64::NAN), DataType::Float32), Value::F32(x) if x.is_nan()));
        assert_eq!(
            ok(Value::F64(f64::NEG_INFINITY), DataType::Float32),
            Value::F32(f32::NEG_INFINITY)
        );
    }

    #[test]
    fn unrelated_types_do_not_convert() {
        let err = Value::String("5".into())
            .coerce(&DataType::Int32)
            .unwrap_err();
        assert!(matches!(err, CoerceError::TypeMismatch { .. }));
        assert_eq!(err.quality_reason(), QualityReason::TypeMismatch);
        assert!(Value::Bool(true).coerce(&DataType::Int32).is_err());
        assert!(Value::I32(1).coerce(&DataType::Bool).is_err());
        assert!(Value::I32(1).coerce(&DataType::String).is_err());
        assert!(Value::Bytes(vec![1]).coerce(&DataType::String).is_err());
        assert!(
            Value::Json(serde_json::json!(1))
                .coerce(&DataType::Int32)
                .is_err()
        );
    }

    #[test]
    fn arrays_convert_item_by_item() {
        let a = Value::Array(
            ArrayValue::new(DataType::Int16, vec![Value::I16(1), Value::I16(2)]).unwrap(),
        );
        let to = DataType::array_of(DataType::Int64).unwrap();
        let out = a.coerce(&to).unwrap();
        assert_eq!(out.data_type(), to);
        assert_eq!(
            out,
            Value::Array(
                ArrayValue::new(DataType::Int64, vec![Value::I64(1), Value::I64(2)]).unwrap()
            )
        );
        // One bad item fails the whole array.
        let big = Value::Array(
            ArrayValue::new(DataType::Int32, vec![Value::I32(1), Value::I32(999)]).unwrap(),
        );
        assert!(
            big.coerce(&DataType::array_of(DataType::UInt8).unwrap())
                .is_err()
        );
    }

    #[test]
    fn array_construction_is_checked() {
        assert!(matches!(
            ArrayValue::new(DataType::Int8, vec![Value::I8(1), Value::I16(2)]),
            Err(ArrayError::ItemMismatch { index: 1, .. })
        ));
        assert!(matches!(
            ArrayValue::new(DataType::Json, vec![]),
            Err(ArrayError::ItemType(_))
        ));
        assert_eq!(
            ArrayValue::new(DataType::Bool, vec![])
                .unwrap()
                .items()
                .len(),
            0
        );
    }

    #[test]
    fn detects_non_finite_values() {
        assert!(Value::F64(f64::NAN).has_non_finite());
        assert!(Value::F32(f32::INFINITY).has_non_finite());
        assert!(!Value::F64(1.0).has_non_finite());
        assert!(!Value::I32(1).has_non_finite());
        let a = Value::Array(
            ArrayValue::new(
                DataType::Float64,
                vec![Value::F64(1.0), Value::F64(f64::NAN)],
            )
            .unwrap(),
        );
        assert!(a.has_non_finite());
    }

    proptest! {
        #[test]
        fn i64_to_i64_and_back_is_lossless(n in any::<i64>()) {
            let v = Value::I64(n);
            let wide = v.coerce(&DataType::Int64).unwrap();
            prop_assert_eq!(wide, v);
        }

        #[test]
        fn an_integer_that_converts_keeps_its_value(n in any::<i64>()) {
            for to in [DataType::Int8, DataType::Int16, DataType::Int32, DataType::UInt8,
                       DataType::UInt16, DataType::UInt32, DataType::UInt64, DataType::Float64, DataType::Float32] {
                if let Ok(out) = Value::I64(n).coerce(&to) {
                    let back = out.coerce(&DataType::Int64);
                    prop_assert_eq!(back, Ok(Value::I64(n)), "to {} must round trip exactly", to);
                }
            }
        }

        #[test]
        fn f64_to_f32_is_exact_or_an_error(x in any::<f64>()) {
            match Value::F64(x).coerce(&DataType::Float32) {
                Ok(Value::F32(y)) => prop_assert!(x.is_nan() || f64::from(y) == x),
                Ok(other) => prop_assert!(false, "unexpected {other:?}"),
                Err(_) => {}
            }
        }
    }
}
