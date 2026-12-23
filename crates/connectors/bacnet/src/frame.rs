//! BACnet/IP datagrams for reading properties.
//!
//! The only services that can be built are `ReadProperty` (12) and `ReadPropertyMultiple` (14).
//! There is no builder for `WriteProperty`, device communication control, reinitialise, time
//! synchronisation or any other service (FR-M07).

use heptgon_core::value::{DataType, Value};

const READ_PROPERTY: u8 = 12;
const READ_PROPERTY_MULTIPLE: u8 = 14;
const PRESENT_VALUE: u8 = 85;
const STATUS_FLAGS: u8 = 111;
const OBJECT_IDENTIFIER: u8 = 75;
const DEVICE: u32 = 8;
/// Any device answers to this instance number of its device object.
const ANY_INSTANCE: u32 = 0x3F_FFFF;
/// Largest datagram accepted.
pub(crate) const MAX_DATAGRAM: usize = 1500;

/// Status flag bits.
pub(crate) const FAULT: u8 = 0x40;
pub(crate) const OVERRIDDEN: u8 = 0x20;
pub(crate) const OUT_OF_SERVICE: u8 = 0x10;

/// An object: type and instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Object {
    pub(crate) kind: u32,
    pub(crate) instance: u32,
}

impl Object {
    fn id(self) -> [u8; 4] {
        (self.kind << 22 | self.instance).to_be_bytes()
    }
}

fn request(invoke: u8, service: u8, parameters: &[u8]) -> Vec<u8> {
    // NPDU: version 1, expecting a reply. APDU: confirmed request, no segmentation, 1476 bytes.
    let mut apdu = vec![0x01, 0x04, 0x00, 0x05, invoke, service];
    apdu.extend(parameters);
    let len = u16::try_from(apdu.len() + 4).unwrap_or(0).to_be_bytes();
    // BVLC: BACnet/IP, original unicast.
    let mut out = vec![0x81, 0x0A, len[0], len[1]];
    out.extend(apdu);
    out
}

/// Reads present value and status flags of one object.
pub(crate) fn read_value(invoke: u8, object: Object) -> Vec<u8> {
    let mut p = vec![0x0C];
    p.extend(object.id());
    p.extend([0x1E, 0x09, PRESENT_VALUE, 0x09, STATUS_FLAGS, 0x1F]);
    request(invoke, READ_PROPERTY_MULTIPLE, &p)
}

/// Asks the device for its identifier; used to see that it is there.
pub(crate) fn probe(invoke: u8) -> Vec<u8> {
    let device = Object {
        kind: DEVICE,
        instance: ANY_INSTANCE,
    };
    let mut p = vec![0x0C];
    p.extend(device.id());
    p.extend([0x19, OBJECT_IDENTIFIER]);
    request(invoke, READ_PROPERTY, &p)
}

/// The answer to a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reply<'a> {
    /// Acknowledgement with the service data.
    Ack(&'a [u8]),
    /// Error, reject or abort.
    Refused,
}

/// Parses a datagram. `None` when it is not the answer to request `invoke`.
pub(crate) fn parse(datagram: &[u8], invoke: u8) -> Option<Reply<'_>> {
    let [0x81, _, high, low, npdu @ ..] = datagram else {
        return None;
    };
    if usize::from(u16::from_be_bytes([*high, *low])) != datagram.len() {
        return None;
    }
    let [0x01, control, rest @ ..] = npdu else {
        return None;
    };
    let mut apdu = rest;
    // Skip routing information a router may add.
    if control & 0x08 != 0 {
        let [_, _, n, tail @ ..] = apdu else {
            return None;
        };
        apdu = tail.get(usize::from(*n)..)?;
    }
    if control & 0x20 != 0 {
        let [_, _, n, tail @ ..] = apdu else {
            return None;
        };
        // Destination address and hop count.
        apdu = tail.get(usize::from(*n) + 1..)?;
    }
    if control & 0x80 != 0 {
        return None;
    }
    let [kind, id, tail @ ..] = apdu else {
        return None;
    };
    if *id != invoke {
        return None;
    }
    Some(match kind >> 4 {
        3 => Reply::Ack(tail.get(1..)?),
        5..=7 => Reply::Refused,
        _ => return None,
    })
}

/// One tag: number, class (context or application), length or value nibble, content.
struct Tag<'a> {
    number: u8,
    context: bool,
    value: u8,
    content: &'a [u8],
}

/// Takes one tag off the front. Opening and closing tags have `value` 6 and 7 and no content.
fn tag<'a>(data: &mut &'a [u8]) -> Option<Tag<'a>> {
    let (&first, mut rest) = data.split_first()?;
    let number = first >> 4;
    let context = first & 0x08 != 0;
    let value = first & 0x07;
    if number == 15 {
        return None;
    }
    let mut len = usize::from(value);
    if context && value >= 6 {
        len = 0;
    } else if !context && number == 1 {
        len = 0; // a boolean carries its value in the nibble
    } else if value == 5 {
        let (&n, tail) = rest.split_first()?;
        rest = tail;
        len = usize::from(n);
        if n == 254 {
            let (two, tail) = rest.split_first_chunk::<2>()?;
            rest = tail;
            len = usize::from(u16::from_be_bytes(*two));
        } else if n == 255 {
            return None;
        }
    }
    let content = rest.get(..len)?;
    *data = &rest[len..];
    Some(Tag {
        number,
        context,
        value,
        content,
    })
}

fn unsigned(bytes: &[u8]) -> Option<u64> {
    (1..=8)
        .contains(&bytes.len())
        .then(|| bytes.iter().fold(0, |a, b| a << 8 | u64::from(*b)))
}

/// Present value and status flags out of a `ReadPropertyMultiple` acknowledgement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Read<'a> {
    /// The application tag of the value: number, length nibble, content.
    pub(crate) value: Option<(u8, u8, &'a [u8])>,
    pub(crate) flags: u8,
}

/// Parses the service data of the acknowledgement of [`read_value`].
pub(crate) fn parse_values<'a>(mut data: &'a [u8], object: Object) -> Option<Read<'a>> {
    let id = tag(&mut data)?;
    if !id.context || id.number != 0 || id.content != object.id() {
        return None;
    }
    let open = tag(&mut data)?;
    if !(open.context && open.number == 1 && open.value == 6) {
        return None;
    }
    let mut out = Read {
        value: None,
        flags: 0,
    };
    loop {
        let property = tag(&mut data)?;
        if property.number == 1 && property.value == 7 {
            return Some(out);
        }
        if !property.context || property.number != 2 {
            return None;
        }
        let property = unsigned(property.content)?;
        let open = tag(&mut data)?;
        match open.number {
            // Property value.
            4 => {
                let v = tag(&mut data)?;
                if v.context {
                    return None;
                }
                if property == u64::from(PRESENT_VALUE) {
                    out.value = Some((v.number, v.value, v.content));
                } else if property == u64::from(STATUS_FLAGS) && v.number == 8 {
                    out.flags = *v.content.get(1)?;
                }
                let close = tag(&mut data)?;
                if !(close.number == 4 && close.value == 7) {
                    return None;
                }
            }
            // Property access error: two enumerated values.
            5 => {
                tag(&mut data)?;
                tag(&mut data)?;
                tag(&mut data)?;
            }
            _ => return None,
        }
    }
}

/// Turns an application value into the declared type.
pub(crate) fn decode(value: (u8, u8, &[u8]), ty: &DataType) -> Option<Value> {
    let (number, nibble, content) = value;
    Some(match (ty, number) {
        (DataType::Bool, 1) => Value::Bool(nibble == 1),
        // Binary objects report an enumeration: inactive or active.
        (DataType::Bool, 9) => Value::Bool(match unsigned(content)? {
            0 => false,
            1 => true,
            _ => return None,
        }),
        (DataType::UInt32, 2 | 9) => Value::U32(u32::try_from(unsigned(content)?).ok()?),
        (DataType::Int32, 3) => {
            let first = *content.first()?;
            if content.len() > 4 {
                return None;
            }
            let fill = if first & 0x80 != 0 { -1i32 } else { 0 };
            Value::I32(content.iter().fold(fill, |a, b| a << 8 | i32::from(*b)))
        }
        (DataType::Float32, 4) => Value::F32(f32::from_be_bytes(*content.first_chunk()?)),
        (DataType::Float64, 5) => Value::F64(f64::from_be_bytes(*content.first_chunk()?)),
        // Character set 0 is UTF-8.
        (DataType::String, 7) => {
            let (&0, text) = content.split_first()? else {
                return None;
            };
            Value::String(std::str::from_utf8(text).ok()?.to_owned())
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const AI1: Object = Object {
        kind: 0,
        instance: 1,
    };

    #[test]
    fn a_read_has_the_documented_bytes() {
        assert_eq!(
            read_value(7, AI1),
            [
                0x81, 0x0A, 0, 21, 1, 4, 0, 5, 7, 14, 0x0C, 0, 0, 0, 1, 0x1E, 0x09, 85, 0x09, 111,
                0x1F
            ]
        );
    }

    fn ack() -> Vec<u8> {
        let mut d = vec![0x0C, 0, 0, 0, 1, 0x1E];
        d.extend([0x29, 85, 0x4E, 0x44, 0x41, 0x48, 0, 0, 0x4F]);
        d.extend([0x29, 111, 0x4E, 0x82, 4, 0x10, 0x4F, 0x1F]);
        d
    }

    #[test]
    fn values_flags_and_errors_parse() {
        let d = ack();
        let r = parse_values(&d, AI1).unwrap_or_else(|| unreachable!("parses"));
        assert_eq!(r.flags, OUT_OF_SERVICE);
        assert_eq!(
            r.value.and_then(|v| decode(v, &DataType::Float32)),
            Some(Value::F32(12.5))
        );
        assert_eq!(r.value.and_then(|v| decode(v, &DataType::Int32)), None);
        assert_eq!(
            decode((3, 1, &[0xFF]), &DataType::Int32),
            Some(Value::I32(-1))
        );
        assert_eq!(decode((9, 1, &[2]), &DataType::Bool), None);
        let error = [
            0x0C, 0, 0, 0, 1, 0x1E, 0x29, 85, 0x5E, 0x91, 2, 0x91, 31, 0x5F, 0x1F,
        ];
        assert_eq!(parse_values(&error, AI1).map(|r| r.value), Some(None));
        assert_eq!(parse_values(&d[..d.len() - 1], AI1), None);
        assert_eq!(
            parse(&[0x81, 0x0A, 0, 9, 1, 0, 0x50, 3, 0], 3),
            Some(Reply::Refused)
        );
        assert_eq!(parse(&[0x81, 0x0A, 0, 9, 1, 0, 0x50, 3, 0], 4), None);
    }

    proptest! {
        #[test]
        fn random_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..128), invoke: u8) {
            let _ = parse(&data, invoke);
            if let Some(r) = parse_values(&data, AI1) {
                let _ = r.value.map(|v| decode(v, &DataType::Int32));
            }
        }
    }
}
