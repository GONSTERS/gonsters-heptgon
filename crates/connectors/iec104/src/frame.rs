//! IEC 60870-5-104 frames (APCI) and the information objects in monitoring direction.
//!
//! The only application message that can be built is the general interrogation (`C_IC_NA_1`), which
//! asks a station to report its values. There is no builder for any command (single, double,
//! set-point), clock synchronisation, reset, parameter or file message (FR-M07).

use std::collections::HashMap;

/// General interrogation.
const C_IC_NA_1: u8 = 100;
/// Causes of transmission: activation and termination.
const ACTIVATION: u8 = 6;
pub(crate) const TERMINATION: u8 = 10;
/// Negative bit of the cause of transmission.
pub(crate) const NEGATIVE: u8 = 0x40;

/// Unnumbered control functions.
pub(crate) const STARTDT_ACT: u8 = 0x07;
pub(crate) const STARTDT_CON: u8 = 0x0B;
pub(crate) const TESTFR_ACT: u8 = 0x43;
pub(crate) const TESTFR_CON: u8 = 0x83;

/// A received frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Frame<'a> {
    /// Unnumbered control.
    U(u8),
    /// Acknowledgement only.
    S,
    /// Numbered data: the sender's sequence number and the ASDU.
    I(u16, &'a [u8]),
}

/// An unnumbered frame.
pub(crate) fn u_frame(function: u8) -> [u8; 6] {
    [0x68, 4, function, 0, 0, 0]
}

/// Acknowledges all data frames before `receive`.
pub(crate) fn s_frame(receive: u16) -> [u8; 6] {
    let r = (receive << 1).to_le_bytes();
    [0x68, 4, 0x01, 0, r[0], r[1]]
}

/// The general interrogation of station `common_address`, as data frame number `send`.
pub(crate) fn interrogation(send: u16, receive: u16, common_address: u16) -> Vec<u8> {
    let (s, r, ca) = (
        (send << 1).to_le_bytes(),
        (receive << 1).to_le_bytes(),
        common_address.to_le_bytes(),
    );
    vec![
        0x68, 14, s[0], s[1], r[0], r[1], C_IC_NA_1, 1, ACTIVATION, 0, ca[0], ca[1], 0, 0, 0,
        20, // qualifier: station interrogation
    ]
}

/// Parses the bytes after the start byte and length.
pub(crate) fn parse(body: &[u8]) -> Option<Frame<'_>> {
    let (control, asdu) = body.split_first_chunk::<4>()?;
    if control[0] & 1 == 0 {
        let send = u16::from_le_bytes([control[0], control[1]]) >> 1;
        return Some(Frame::I(send, asdu));
    }
    if !asdu.is_empty() {
        return None;
    }
    Some(if control[0] & 3 == 1 {
        Frame::S
    } else {
        Frame::U(control[0])
    })
}

/// The value of one information object.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Element {
    /// Single point.
    Single(bool),
    /// Double point: 1 is off, 2 is on; 0 and 3 are not a determined state.
    Double(u8),
    /// Step position or scaled value.
    Integer(i16),
    /// Normalised (-1 to 1) or short floating point value.
    Float(f32),
    /// Bitstring of 32 bits.
    Bits(u32),
    /// Counter reading.
    Counter(i32),
}

/// A value and its quality descriptor bits (`IV` 0x80, `NT` 0x40, `SB` 0x20, `BL` 0x10).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Object {
    pub(crate) element: Element,
    pub(crate) quality: u8,
}

/// The header of an ASDU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Asdu {
    pub(crate) type_id: u8,
    pub(crate) cause: u8,
    pub(crate) common_address: u16,
}

/// Bytes of one element of a type, with its time tag if it has one; `None` for other types.
fn element_size(type_id: u8) -> Option<usize> {
    Some(match type_id {
        1 | 3 => 1,
        5 => 2,
        7 => 5,
        9 | 11 => 3,
        13 | 15 => 5,
        // The same with a seven byte time tag (CP56Time2a).
        30 | 31 => 8,
        32 => 9,
        33 => 12,
        34 | 35 => 10,
        36 | 37 => 12,
        _ => return None,
    })
}

fn element(type_id: u8, d: &[u8]) -> Option<Object> {
    let at = |i: usize| d.get(i).copied();
    let word = || Some(i16::from_le_bytes([at(0)?, at(1)?]));
    let long = || Some([at(0)?, at(1)?, at(2)?, at(3)?]);
    let (element, quality) = match type_id {
        1 | 30 => (Element::Single(at(0)? & 1 == 1), at(0)? & 0xF0),
        3 | 31 => (Element::Double(at(0)? & 3), at(0)? & 0xF0),
        5 | 32 => {
            // Seven bit two's complement.
            let v = (at(0)?.cast_signed() << 1) >> 1;
            (Element::Integer(i16::from(v)), at(1)?)
        }
        7 | 33 => (Element::Bits(u32::from_le_bytes(long()?)), at(4)?),
        9 | 34 => (Element::Float(f32::from(word()?) / 32768.0), at(2)?),
        11 | 35 => (Element::Integer(word()?), at(2)?),
        13 | 36 => (Element::Float(f32::from_le_bytes(long()?)), at(4)?),
        // The sequence byte of a counter carries only the invalid bit of our quality bits.
        15 | 37 => (Element::Counter(i32::from_le_bytes(long()?)), at(4)? & 0x80),
        _ => return None,
    };
    Some(Object { element, quality })
}

/// Parses an ASDU and puts its information objects into `into` by object address. Unknown types
/// are skipped. `None` means the ASDU is malformed.
pub(crate) fn parse_asdu(asdu: &[u8], into: &mut HashMap<u32, Object>) -> Option<Asdu> {
    let [
        type_id,
        qualifier,
        cause,
        _originator,
        ca_low,
        ca_high,
        objects @ ..,
    ] = asdu
    else {
        return None;
    };
    let head = Asdu {
        type_id: *type_id,
        cause: *cause & 0x7F,
        common_address: u16::from_le_bytes([*ca_low, *ca_high]),
    };
    let Some(size) = element_size(*type_id) else {
        return Some(head);
    };
    let count = usize::from(qualifier & 0x7F);
    let sequence = qualifier & 0x80 != 0;
    let address = |d: &[u8]| {
        d.first_chunk::<3>()
            .map(|a| u32::from_le_bytes([a[0], a[1], a[2], 0]))
    };
    let mut rest = objects;
    let mut ioa = 0;
    for i in 0..count {
        if !sequence || i == 0 {
            ioa = address(rest)?;
            rest = rest.get(3..)?;
        } else {
            ioa += 1;
        }
        into.insert(ioa, element(*type_id, rest.get(..size)?)?);
        rest = rest.get(size..)?;
    }
    rest.is_empty().then_some(head)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn an_interrogation_has_the_documented_bytes() {
        assert_eq!(
            interrogation(1, 2, 3),
            [0x68, 14, 2, 0, 4, 0, 100, 1, 6, 0, 3, 0, 0, 0, 0, 20]
        );
        assert_eq!(s_frame(5), [0x68, 4, 1, 0, 10, 0]);
        assert_eq!(parse(&[0x0B, 0, 0, 0]), Some(Frame::U(STARTDT_CON)));
        assert_eq!(parse(&[1, 0, 10, 0]), Some(Frame::S));
        assert_eq!(parse(&[4, 0, 0, 0, 9]), Some(Frame::I(2, &[9])));
        assert_eq!(parse(&[1, 0]), None);
    }

    #[test]
    fn objects_parse_single_and_in_sequence() {
        let mut map = HashMap::new();
        // Two floats with their own addresses, the second invalid.
        let mut a = vec![13, 2, 20, 0, 1, 0, 10, 0, 0];
        a.extend(12.5f32.to_le_bytes());
        a.extend([0, 11, 0, 0]);
        a.extend(1.0f32.to_le_bytes());
        a.push(0x80);
        let head = parse_asdu(&a, &mut map).unwrap_or_else(|| unreachable!("parses"));
        assert_eq!((head.cause, head.common_address), (20, 1));
        assert_eq!(map[&10].element, Element::Float(12.5));
        assert_eq!(map[&11].quality, 0x80);
        // Sequence of three single points from address 100.
        let a = [1, 0x83, 3, 0, 1, 0, 100, 0, 0, 1, 0, 0x81];
        assert!(parse_asdu(&a, &mut map).is_some());
        assert_eq!(map[&102].element, Element::Single(true));
        assert_eq!(map[&102].quality, 0x80);
        // Step position -3, unknown type skipped, short data refused.
        assert!(parse_asdu(&[5, 1, 3, 0, 1, 0, 7, 0, 0, 0x7D, 0], &mut map).is_some());
        assert_eq!(map[&7].element, Element::Integer(-3));
        assert!(parse_asdu(&[70, 1, 4, 0, 1, 0, 0, 0, 0, 0], &mut map).is_some());
        assert!(parse_asdu(&[13, 1, 20, 0, 1, 0, 1, 0, 0, 0], &mut map).is_none());
    }

    proptest! {
        #[test]
        fn random_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..256)) {
            let _ = parse(&data);
            let _ = parse_asdu(&data, &mut HashMap::new());
        }
    }
}
