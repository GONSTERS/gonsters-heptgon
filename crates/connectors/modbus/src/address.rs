//! Point addresses: `<area>:<n>[.<bit>][/<registers>]`.
//!
//! | Area | Function code | Types |
//! |---|---|---|
//! | `co` coil | 1 | bool |
//! | `di` discrete input | 2 | bool |
//! | `hr` holding register | 3 | int16 uint16 int32 uint32 int64 uint64 float32 float64 string; bool with `.bit` |
//! | `ir` input register | 4 | the same |
//!
//! `n` is the address as the device manual writes it; `address_base` (0 or 1) says whether the
//! manual counts from 0 or from 1. `.bit` (0 to 15, bit 0 is the least significant bit of the
//! word) picks one bit of a register. `/registers` is the length of a string (1 to 125).

use heptgon_core::value::DataType;

/// Where a point lives on the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Area {
    Coil,
    Discrete,
    Holding,
    Input,
}

impl Area {
    pub(crate) const fn is_bit(self) -> bool {
        matches!(self, Self::Coil | Self::Discrete)
    }
}

/// How the registers of a point become a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Shape {
    /// One coil or discrete input.
    Bit,
    /// One bit (0 to 15) of one register.
    RegisterBit(u8),
    /// A number of `width` registers.
    Number(DataType),
    /// A string of `width` registers.
    Text,
}

/// A parsed address: protocol address (already 0-based), length in units and shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) area: Area,
    pub(crate) start: u16,
    /// Length in coils or registers.
    pub(crate) width: u16,
    pub(crate) shape: Shape,
}

const MAX_TEXT_REGISTERS: u16 = 125;

/// Parses `address` for a point of type `ty`.
///
/// # Errors
/// Returns a message for a malformed address or a type the area cannot give.
pub(crate) fn parse(address: &str, ty: &DataType, base: u8) -> Result<Target, String> {
    let (area, rest) = address.split_once(':').ok_or_else(|| {
        format!("'{address}': expected <area>:<address>, area is co, di, hr or ir")
    })?;
    let area = match area {
        "co" => Area::Coil,
        "di" => Area::Discrete,
        "hr" => Area::Holding,
        "ir" => Area::Input,
        other => return Err(format!("unknown area '{other}'; expected co, di, hr or ir")),
    };
    let (rest, len) = match rest.split_once('/') {
        Some((r, l)) => (r, Some(l)),
        None => (rest, None),
    };
    let (num, bit) = match rest.split_once('.') {
        Some((n, b)) => (n, Some(b)),
        None => (rest, None),
    };
    let number: u32 = num
        .parse()
        .map_err(|_| format!("'{num}' is not an address number"))?;
    let start = number
        .checked_sub(u32::from(base))
        .and_then(|n| u16::try_from(n).ok())
        .ok_or_else(|| {
            format!(
                "address {number} is out of range for address_base {base} (0 to 65535 on the wire)"
            )
        })?;
    let bit = bit
        .map(|b| {
            b.parse::<u8>()
                .ok()
                .filter(|b| *b < 16)
                .ok_or_else(|| format!("'{b}' is not a bit number 0 to 15"))
        })
        .transpose()?;
    let len = len
        .map(|l| {
            l.parse::<u16>()
                .ok()
                .filter(|l| (1..=MAX_TEXT_REGISTERS).contains(l))
                .ok_or_else(|| format!("'{l}' is not a register count 1 to {MAX_TEXT_REGISTERS}"))
        })
        .transpose()?;

    let (width, shape) = if area.is_bit() {
        if bit.is_some() || len.is_some() {
            return Err("coils and discrete inputs take no .bit or /length".into());
        }
        if *ty != DataType::Bool {
            return Err(format!(
                "{} holds one bit, the point type must be bool",
                match area {
                    Area::Coil => "a coil",
                    _ => "a discrete input",
                }
            ));
        }
        (1, Shape::Bit)
    } else {
        match (ty, bit, len) {
            (DataType::Bool, Some(b), None) => (1, Shape::RegisterBit(b)),
            (DataType::Bool, None, _) => {
                return Err("a bool in a register needs a bit: hr:100.3".into());
            }
            (DataType::Int16 | DataType::UInt16, None, None) => (1, Shape::Number(ty.clone())),
            (DataType::Int32 | DataType::UInt32 | DataType::Float32, None, None) => {
                (2, Shape::Number(ty.clone()))
            }
            (DataType::Int64 | DataType::UInt64 | DataType::Float64, None, None) => {
                (4, Shape::Number(ty.clone()))
            }
            (DataType::String, None, Some(l)) => (l, Shape::Text),
            (DataType::String, None, None) => {
                return Err("a string needs its length in registers: hr:100/8".into());
            }
            (_, Some(_), _) => return Err("only a bool takes .bit".into()),
            (_, None, Some(_)) => return Err("only a string takes /length".into()),
            (other, None, None) => {
                return Err(format!("type {other:?} is not supported by Modbus"));
            }
        }
    };
    if u32::from(start) + u32::from(width) > 65_536 {
        return Err(format!(
            "{width} units from address {number} run past the end of the address space"
        ));
    }
    Ok(Target {
        area,
        start,
        width,
        shape,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(a: &str, t: DataType) -> Result<Target, String> {
        parse(a, &t, 0)
    }

    #[test]
    fn shapes_and_widths() {
        assert_eq!(p("co:5", DataType::Bool).unwrap().shape, Shape::Bit);
        assert_eq!(p("hr:100", DataType::Float32).unwrap().width, 2);
        assert_eq!(p("ir:7", DataType::UInt64).unwrap().width, 4);
        assert_eq!(
            p("hr:1.15", DataType::Bool).unwrap().shape,
            Shape::RegisterBit(15)
        );
        assert_eq!(p("hr:10/8", DataType::String).unwrap().width, 8);
    }

    #[test]
    fn base_one_shifts_to_the_wire_address() {
        assert_eq!(parse("hr:1", &DataType::Int16, 1).unwrap().start, 0);
        assert!(parse("hr:0", &DataType::Int16, 1).is_err());
        assert_eq!(parse("hr:0", &DataType::Int16, 0).unwrap().start, 0);
    }

    #[test]
    fn bad_addresses_say_why() {
        for (a, t, needle) in [
            ("hr100", DataType::Int16, "expected <area>"),
            ("xx:1", DataType::Int16, "unknown area"),
            ("hr:abc", DataType::Int16, "not an address"),
            ("hr:70000", DataType::Int16, "out of range"),
            ("hr:65535", DataType::Int32, "past the end"),
            ("co:1", DataType::Int16, "must be bool"),
            ("co:1.2", DataType::Bool, "take no"),
            ("hr:1", DataType::Bool, "needs a bit"),
            ("hr:1.16", DataType::Bool, "0 to 15"),
            ("hr:1.2", DataType::Int16, "only a bool"),
            ("hr:1", DataType::String, "needs its length"),
            ("hr:1/0", DataType::String, "1 to 125"),
            ("hr:1/2", DataType::Int16, "only a string"),
            ("hr:1", DataType::Int8, "not supported"),
        ] {
            let e = p(a, t).unwrap_err();
            assert!(e.contains(needle), "{a}: {e}");
        }
    }
}
