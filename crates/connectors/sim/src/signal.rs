//! Signal generators and the `address` syntax of the simulator.
//!
//! An address is `kind` or `kind:key=value,key=value[,fault=bad|uncertain|nan]`.
//!
//! | kind | keys (default) | output |
//! |---|---|---|
//! | `sine` | `amplitude` (1), `period_s` (10), `offset` (0) | number |
//! | `ramp` | `min` (0), `max` (100), `period_s` (10) | number, restarts each period |
//! | `counter` | `step` (1), `wrap` (none) | integer, +step per read |
//! | `toggle` | `period_s` (10) | bool, flips each period |
//! | `constant` | `value` (required) | the text, converted to the declared type |
//! | `random` | `min` (0), `max` (1) | number, seeded |

use heptgon_connector_sdk::ConnectorError;
use heptgon_core::value::{DataType, Value};

/// A fault forced on one point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PointFault {
    /// Report `bad` with reason `simulated_fault`.
    Bad,
    /// Report `uncertain` with reason `simulated_fault`.
    Uncertain,
    /// Output NaN (floats only). The pipeline must downgrade it (`non_finite`).
    Nan,
}

#[derive(Debug, Clone)]
pub(crate) enum Kind {
    Sine {
        amplitude: f64,
        period_s: f64,
        offset: f64,
    },
    Ramp {
        min: f64,
        max: f64,
        period_s: f64,
    },
    Counter {
        step: i64,
        wrap: Option<i64>,
        count: i64,
    },
    Toggle {
        period_s: f64,
    },
    Constant {
        text: String,
    },
    Random {
        min: f64,
        max: f64,
        state: u64,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct Signal {
    pub(crate) kind: Kind,
    pub(crate) fault: Option<PointFault>,
}

fn bad(msg: impl Into<String>) -> ConnectorError {
    ConnectorError::Config(msg.into())
}

fn num(opts: &[(&str, &str)], key: &str, default: f64) -> Result<f64, ConnectorError> {
    match opts.iter().find(|(k, _)| *k == key) {
        None => Ok(default),
        Some((_, v)) => v
            .parse::<f64>()
            .ok()
            .filter(|x| x.is_finite())
            .ok_or_else(|| bad(format!("'{key}={v}' is not a finite number"))),
    }
}

fn period(opts: &[(&str, &str)]) -> Result<f64, ConnectorError> {
    let p = num(opts, "period_s", 10.0)?;
    if p > 0.0 {
        Ok(p)
    } else {
        Err(bad("period_s must be greater than 0"))
    }
}

fn int(opts: &[(&str, &str)], key: &str, default: i64) -> Result<i64, ConnectorError> {
    match opts.iter().find(|(k, _)| *k == key) {
        None => Ok(default),
        Some((_, v)) => v
            .parse::<i64>()
            .map_err(|_| bad(format!("'{key}={v}' is not an integer"))),
    }
}

impl Signal {
    /// Parses an address. `seed` makes `random` reproducible.
    pub(crate) fn parse(
        address: &str,
        seed: u64,
        data_type: &DataType,
    ) -> Result<Self, ConnectorError> {
        let (kind_name, rest) = address.split_once(':').unwrap_or((address, ""));
        let mut opts: Vec<(&str, &str)> = Vec::new();
        if !rest.is_empty() {
            for part in rest.split(',') {
                let (k, v) = part
                    .split_once('=')
                    .ok_or_else(|| bad(format!("'{part}' is not key=value")))?;
                opts.push((k.trim(), v.trim()));
            }
        }
        let fault = match opts.iter().find(|(k, _)| *k == "fault") {
            None => None,
            Some((_, "bad")) => Some(PointFault::Bad),
            Some((_, "uncertain")) => Some(PointFault::Uncertain),
            Some((_, "nan")) => Some(PointFault::Nan),
            Some((_, v)) => return Err(bad(format!("fault={v} is not bad, uncertain or nan"))),
        };
        if fault == Some(PointFault::Nan)
            && !matches!(data_type, DataType::Float32 | DataType::Float64)
        {
            return Err(bad("fault=nan needs a float32 or float64 point"));
        }
        let allowed: &[&str] = match kind_name {
            "sine" => &["amplitude", "period_s", "offset", "fault"],
            "ramp" => &["min", "max", "period_s", "fault"],
            "counter" => &["step", "wrap", "fault"],
            "toggle" => &["period_s", "fault"],
            "constant" => &["value", "fault"],
            "random" => &["min", "max", "fault"],
            other => return Err(bad(format!("unknown signal '{other}'"))),
        };
        if let Some((k, _)) = opts.iter().find(|(k, _)| !allowed.contains(k)) {
            return Err(bad(format!("'{k}' is not an option of {kind_name}")));
        }
        let kind = match kind_name {
            "sine" => Kind::Sine {
                amplitude: num(&opts, "amplitude", 1.0)?,
                period_s: period(&opts)?,
                offset: num(&opts, "offset", 0.0)?,
            },
            "ramp" => Kind::Ramp {
                min: num(&opts, "min", 0.0)?,
                max: num(&opts, "max", 100.0)?,
                period_s: period(&opts)?,
            },
            "counter" => {
                let wrap = match opts.iter().find(|(k, _)| *k == "wrap") {
                    None => None,
                    Some(_) => match int(&opts, "wrap", 0)? {
                        w if w > 0 => Some(w),
                        _ => return Err(bad("wrap must be greater than 0")),
                    },
                };
                Kind::Counter {
                    step: int(&opts, "step", 1)?,
                    wrap,
                    count: 0,
                }
            }
            "toggle" => Kind::Toggle {
                period_s: period(&opts)?,
            },
            "constant" => {
                let text = opts
                    .iter()
                    .find(|(k, _)| *k == "value")
                    .map(|(_, v)| (*v).to_owned())
                    .ok_or_else(|| bad("constant needs value=..."))?;
                // Fail at start-up, not on every read.
                scalar(&text, data_type)?;
                Kind::Constant { text }
            }
            _ => {
                let (min, max) = (num(&opts, "min", 0.0)?, num(&opts, "max", 1.0)?);
                if min > max {
                    return Err(bad("min must not be greater than max"));
                }
                Kind::Random {
                    min,
                    max,
                    state: seed | 1,
                }
            }
        };
        Ok(Self { kind, fault })
    }

    /// The value at `t` seconds since the connector was created.
    pub(crate) fn next(&mut self, t: f64, data_type: &DataType) -> Result<Value, ConnectorError> {
        if self.fault == Some(PointFault::Nan) {
            return Ok(match data_type {
                DataType::Float32 => Value::F32(f32::NAN),
                _ => Value::F64(f64::NAN),
            });
        }
        match &mut self.kind {
            Kind::Sine {
                amplitude,
                period_s,
                offset,
            } => number(
                *offset + *amplitude * (std::f64::consts::TAU * t / *period_s).sin(),
                data_type,
            ),
            Kind::Ramp { min, max, period_s } => {
                let frac = (t / *period_s).fract();
                number(*min + (*max - *min) * frac, data_type)
            }
            Kind::Counter { step, wrap, count } => {
                let current = *count;
                *count = count.wrapping_add(*step);
                if let Some(w) = wrap {
                    *count = count.rem_euclid(*w);
                }
                integer(current, data_type)
            }
            Kind::Toggle { period_s } => {
                let on = (t / *period_s).floor() as i64 % 2 == 1;
                match data_type {
                    DataType::Bool => Ok(Value::Bool(on)),
                    _ => number(if on { 1.0 } else { 0.0 }, data_type),
                }
            }
            Kind::Constant { text } => scalar(text, data_type),
            Kind::Random { min, max, state } => {
                *state ^= *state << 13;
                *state ^= *state >> 7;
                *state ^= *state << 17;
                let unit = (*state >> 11) as f64 / (1_u64 << 53) as f64;
                number(*min + (*max - *min) * unit, data_type)
            }
        }
    }
}

fn mismatch(data_type: &DataType) -> ConnectorError {
    ConnectorError::Config(format!("signal cannot produce {}", data_type.name()))
}

/// A float result, converted to the declared type (integers are rounded).
fn number(x: f64, data_type: &DataType) -> Result<Value, ConnectorError> {
    match data_type {
        DataType::Float64 => Ok(Value::F64(x)),
        DataType::Float32 => Ok(Value::F32(x as f32)),
        DataType::Bool => Ok(Value::Bool(x != 0.0)),
        DataType::String => Ok(Value::String(x.to_string())),
        t if t.is_scalar() => integer(x.round() as i64, t),
        t => Err(mismatch(t)),
    }
}

/// An integer result, converted exactly to the declared type.
fn integer(n: i64, data_type: &DataType) -> Result<Value, ConnectorError> {
    match data_type {
        DataType::Float64 => Ok(Value::F64(n as f64)),
        DataType::Float32 => Ok(Value::F32(n as f32)),
        DataType::Bool => Ok(Value::Bool(n != 0)),
        DataType::String => Ok(Value::String(n.to_string())),
        t if t.is_scalar() => Value::I64(n)
            .coerce(t)
            .map_err(|e| ConnectorError::Protocol(format!("simulated value out of range: {e}"))),
        t => Err(mismatch(t)),
    }
}

/// Converts the text of a `constant` to the declared type.
fn scalar(text: &str, data_type: &DataType) -> Result<Value, ConnectorError> {
    let err = || bad(format!("'{text}' is not a valid {}", data_type.name()));
    match data_type {
        DataType::String => Ok(Value::String(text.to_owned())),
        DataType::Bool => match text {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err(err()),
        },
        DataType::Float64 => text.parse().map(Value::F64).map_err(|_| err()),
        DataType::Float32 => text.parse().map(Value::F32).map_err(|_| err()),
        t if t.is_scalar() => {
            let n: i64 = text.parse().map_err(|_| err())?;
            Value::I64(n).coerce(t).map_err(|_| err())
        }
        t => Err(mismatch(t)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sig(address: &str, ty: &DataType) -> Signal {
        Signal::parse(address, 42, ty).unwrap()
    }

    #[test]
    fn sine_follows_its_formula() {
        let mut s = sig("sine:amplitude=2,period_s=4,offset=10", &DataType::Float64);
        let mut at = |t| match s.next(t, &DataType::Float64).unwrap() {
            Value::F64(x) => x,
            other => panic!("{other:?}"),
        };
        assert!((at(0.0) - 10.0).abs() < 1e-9);
        assert!((at(1.0) - 12.0).abs() < 1e-9);
        assert!((at(3.0) - 8.0).abs() < 1e-9);
    }

    #[test]
    fn ramp_restarts_each_period() {
        let mut s = sig("ramp:min=0,max=100,period_s=10", &DataType::Float64);
        assert_eq!(s.next(2.5, &DataType::Float64).unwrap(), Value::F64(25.0));
        assert_eq!(s.next(12.5, &DataType::Float64).unwrap(), Value::F64(25.0));
    }

    #[test]
    fn counter_steps_and_wraps() {
        let ty = DataType::Int32;
        let mut s = sig("counter:step=2,wrap=5", &ty);
        let got: Vec<_> = (0..5).map(|_| s.next(0.0, &ty).unwrap()).collect();
        assert_eq!(
            got,
            [
                Value::I32(0),
                Value::I32(2),
                Value::I32(4),
                Value::I32(1),
                Value::I32(3)
            ]
        );
    }

    #[test]
    fn toggle_flips() {
        let mut s = sig("toggle:period_s=5", &DataType::Bool);
        assert_eq!(s.next(1.0, &DataType::Bool).unwrap(), Value::Bool(false));
        assert_eq!(s.next(6.0, &DataType::Bool).unwrap(), Value::Bool(true));
        assert_eq!(s.next(11.0, &DataType::Bool).unwrap(), Value::Bool(false));
    }

    #[test]
    fn constant_converts_to_the_declared_type() {
        assert_eq!(
            sig("constant:value=run", &DataType::String)
                .next(0.0, &DataType::String)
                .unwrap(),
            Value::String("run".into())
        );
        assert_eq!(
            sig("constant:value=7", &DataType::UInt8)
                .next(0.0, &DataType::UInt8)
                .unwrap(),
            Value::U8(7)
        );
        assert!(Signal::parse("constant:value=300", 1, &DataType::UInt8).is_err());
        assert!(Signal::parse("constant:value=maybe", 1, &DataType::Bool).is_err());
        assert!(Signal::parse("constant", 1, &DataType::Bool).is_err());
    }

    #[test]
    fn random_is_seeded_and_in_range() {
        let ty = DataType::Float64;
        let run = |seed| {
            let mut s = Signal::parse("random:min=5,max=6", seed, &ty).unwrap();
            (0..20)
                .map(|_| s.next(0.0, &ty).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(run(7), run(7));
        assert_ne!(run(7), run(8));
        for v in run(7) {
            let Value::F64(x) = v else { panic!() };
            assert!((5.0..=6.0).contains(&x));
        }
    }

    #[test]
    fn integer_types_round_and_check_range() {
        let ty = DataType::Int16;
        let mut s = sig("sine:amplitude=100000", &ty);
        // sin(pi/2)*100000 does not fit in i16.
        let err = s.next(2.5, &ty).unwrap_err();
        assert!(matches!(err, ConnectorError::Protocol(_)), "{err}");
        let mut ok = sig("ramp:min=0,max=10,period_s=10", &ty);
        assert_eq!(ok.next(5.04, &ty).unwrap(), Value::I16(5));
    }

    #[test]
    fn nan_fault_needs_a_float() {
        let mut s = sig("sine:fault=nan", &DataType::Float32);
        assert!(matches!(s.next(0.0, &DataType::Float32).unwrap(), Value::F32(x) if x.is_nan()));
        assert!(Signal::parse("sine:fault=nan", 1, &DataType::Int32).is_err());
    }

    #[test]
    fn bad_addresses_are_config_errors() {
        for address in [
            "wave",
            "sine:period_s=0",
            "sine:period_s=x",
            "sine:what=1",
            "sine:period_s",
            "ramp:min=x",
            "counter:wrap=0",
            "counter:step=1.5",
            "random:min=2,max=1",
            "sine:fault=wobbly",
            "sine:amplitude=inf",
        ] {
            let err = Signal::parse(address, 1, &DataType::Float64).unwrap_err();
            assert!(matches!(err, ConnectorError::Config(_)), "{address}: {err}");
        }
    }
}
