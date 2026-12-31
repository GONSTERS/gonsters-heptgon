//! Modbus request and response frames. Only the four read functions exist here (FR-M07): there is
//! no way to build a write or control request.

/// A read function. The only requests this crate can send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Func {
    Coils,
    DiscreteInputs,
    HoldingRegisters,
    InputRegisters,
}

impl Func {
    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Coils => 0x01,
            Self::DiscreteInputs => 0x02,
            Self::HoldingRegisters => 0x03,
            Self::InputRegisters => 0x04,
        }
    }

    const fn is_bit(self) -> bool {
        matches!(self, Self::Coils | Self::DiscreteInputs)
    }
}

/// The data of a normal response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Data {
    /// One entry per requested coil or input.
    Bits(Vec<bool>),
    /// One entry per requested register.
    Words(Vec<u16>),
}

impl Data {
    /// The data as register-sized units: a bit becomes 0 or 1.
    pub(crate) fn into_words(self) -> Vec<u16> {
        match self {
            Self::Bits(b) => b.into_iter().map(u16::from).collect(),
            Self::Words(w) => w,
        }
    }
}

/// Why a response was not data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FrameError {
    /// The device answered with an exception code (the link is fine).
    Exception(u8),
    /// The bytes are not a valid response (the link cannot be trusted any more).
    Malformed(String),
}

/// The 5-byte request PDU: function, address, count.
pub(crate) fn request_pdu(f: Func, addr: u16, count: u16) -> [u8; 5] {
    let a = addr.to_be_bytes();
    let c = count.to_be_bytes();
    [f.code(), a[0], a[1], c[0], c[1]]
}

/// Parses a response PDU for a request of `f` with `count` units.
pub(crate) fn parse_pdu(f: Func, count: u16, pdu: &[u8]) -> Result<Data, FrameError> {
    let bad = |m: &str| FrameError::Malformed(m.to_owned());
    let (&code, body) = pdu.split_first().ok_or_else(|| bad("empty response"))?;
    if code == f.code() | 0x80 {
        return match body {
            [e] => Err(FrameError::Exception(*e)),
            _ => Err(bad("exception response of the wrong length")),
        };
    }
    if code != f.code() {
        return Err(FrameError::Malformed(format!(
            "function {code:#04x} answers a request of {:#04x}",
            f.code()
        )));
    }
    let (&n, data) = body
        .split_first()
        .ok_or_else(|| bad("missing byte count"))?;
    if usize::from(n) != data.len() {
        return Err(bad("byte count does not match the data"));
    }
    if f.is_bit() {
        if usize::from(n) != usize::from(count).div_ceil(8) {
            return Err(bad("wrong number of bytes for the requested coils"));
        }
        Ok(Data::Bits(
            (0..usize::from(count))
                .map(|i| data[i / 8] >> (i % 8) & 1 == 1)
                .collect(),
        ))
    } else {
        if usize::from(n) != usize::from(count) * 2 {
            return Err(bad("wrong number of bytes for the requested registers"));
        }
        Ok(Data::Words(
            data.as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_be_bytes(*c))
                .collect(),
        ))
    }
}

/// The 7-byte MBAP header and the PDU of one TCP request.
/// "Read device identification" (function 0x2B, interface 0x0E): the only request of that
/// function this crate can build.
pub(crate) fn identification_request(tid: u16, unit: u8, level: u8, object: u8) -> [u8; 11] {
    let t = tid.to_be_bytes();
    [t[0], t[1], 0, 0, 0, 5, unit, 0x2B, 0x0E, level, object]
}

/// One answer: its objects, and the object to ask for next when more follow.
pub(crate) type Objects = (Vec<(u8, Vec<u8>)>, Option<u8>);

pub(crate) fn parse_identification(pdu: &[u8]) -> Result<Objects, FrameError> {
    let bad = || FrameError::Malformed("not a device identification answer".to_owned());
    match pdu {
        [0xAB, code, ..] => Err(FrameError::Exception(*code)),
        [
            0x2B,
            0x0E,
            _level,
            _conformity,
            more,
            next,
            count,
            rest @ ..,
        ] => {
            let mut rest = rest;
            let mut objects = Vec::new();
            for _ in 0..*count {
                let [id, len, tail @ ..] = rest else {
                    return Err(bad());
                };
                let (value, after) = tail.split_at_checked(usize::from(*len)).ok_or_else(bad)?;
                objects.push((*id, value.to_vec()));
                rest = after;
            }
            Ok((objects, (*more == 0xFF).then_some(*next)))
        }
        _ => Err(bad()),
    }
}

pub(crate) fn tcp_request(tid: u16, unit: u8, f: Func, addr: u16, count: u16) -> [u8; 12] {
    let pdu = request_pdu(f, addr, count);
    let t = tid.to_be_bytes();
    [
        t[0], t[1], 0, 0, 0, 6, unit, pdu[0], pdu[1], pdu[2], pdu[3], pdu[4],
    ]
}

/// Modbus CRC-16 (polynomial 0xA001, start 0xFFFF).
pub(crate) fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for b in data {
        crc ^= u16::from(*b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                crc >> 1 ^ 0xA001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

/// One RTU request: unit, PDU, CRC (low byte first).
pub(crate) fn rtu_request(unit: u8, f: Func, addr: u16, count: u16) -> [u8; 8] {
    let p = request_pdu(f, addr, count);
    let body = [unit, p[0], p[1], p[2], p[3], p[4]];
    let c = crc16(&body).to_le_bytes();
    [
        body[0], body[1], body[2], body[3], body[4], body[5], c[0], c[1],
    ]
}

/// How many more bytes complete an RTU response after its first two (unit and function), given
/// the next byte if it is already known. `None` means the byte count is needed first.
pub(crate) fn rtu_rest_len(function: u8, byte_count: Option<u8>) -> Option<usize> {
    if function & 0x80 != 0 {
        Some(3) // exception code and CRC
    } else {
        byte_count.map(|n| 1 + usize::from(n) + 2)
    }
}

/// Checks the CRC and unit of a complete RTU response and returns its PDU.
pub(crate) fn rtu_pdu(frame: &[u8], unit: u8) -> Result<&[u8], FrameError> {
    let bad = |m: &str| Err(FrameError::Malformed(m.to_owned()));
    let Some((body, crc)) = frame.split_last_chunk::<2>().map(|(b, c)| (b, *c)) else {
        return bad("frame too short");
    };
    if body.len() < 2 {
        return bad("frame too short");
    }
    if crc16(body).to_le_bytes() != crc {
        return bad("CRC mismatch");
    }
    if body[0] != unit {
        return bad("unit id does not match");
    }
    Ok(&body[1..])
}

/// A checked MBAP header: the length of the PDU that follows.
pub(crate) fn parse_mbap(h: [u8; 7], tid: u16, unit: u8) -> Result<usize, FrameError> {
    let bad = |m: &str| Err(FrameError::Malformed(m.to_owned()));
    if u16::from_be_bytes([h[0], h[1]]) != tid {
        return bad("transaction id does not match");
    }
    if h[2] != 0 || h[3] != 0 {
        return bad("protocol id is not 0");
    }
    let len = usize::from(u16::from_be_bytes([h[4], h[5]]));
    if !(2..=254).contains(&len) {
        return bad("length field out of range");
    }
    if h[6] != unit {
        return bad("unit id does not match");
    }
    Ok(len - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn request_layout() {
        assert_eq!(
            tcp_request(0x0102, 7, Func::HoldingRegisters, 0x0010, 2),
            [1, 2, 0, 0, 0, 6, 7, 3, 0, 0x10, 0, 2]
        );
    }

    #[test]
    fn register_and_bit_responses() {
        assert_eq!(
            parse_pdu(Func::HoldingRegisters, 2, &[3, 4, 0x41, 0xC0, 0, 0]),
            Ok(Data::Words(vec![0x41C0, 0]))
        );
        assert_eq!(
            parse_pdu(Func::Coils, 10, &[1, 2, 0b0000_0101, 0b10]),
            Ok(Data::Bits(vec![
                true, false, true, false, false, false, false, false, false, true
            ]))
        );
    }

    #[test]
    fn exceptions_and_garbage() {
        assert_eq!(
            parse_pdu(Func::HoldingRegisters, 1, &[0x83, 2]),
            Err(FrameError::Exception(2))
        );
        for (f, n, pdu) in [
            (Func::HoldingRegisters, 1, &[][..]),
            (Func::HoldingRegisters, 1, &[0x83][..]),
            (Func::HoldingRegisters, 1, &[0x83, 2, 3][..]),
            (Func::HoldingRegisters, 1, &[4, 2, 0, 0][..]),
            (Func::HoldingRegisters, 1, &[3][..]),
            (Func::HoldingRegisters, 1, &[3, 4, 0, 0][..]),
            (Func::HoldingRegisters, 2, &[3, 2, 0, 0][..]),
            (Func::Coils, 9, &[1, 1, 0][..]),
        ] {
            assert!(
                matches!(parse_pdu(f, n, pdu), Err(FrameError::Malformed(_))),
                "{pdu:?}"
            );
        }
    }

    #[test]
    fn mbap_checks() {
        let h = |tid: u16, proto: u16, len: u16, unit: u8| {
            let (t, p, l) = (tid.to_be_bytes(), proto.to_be_bytes(), len.to_be_bytes());
            [t[0], t[1], p[0], p[1], l[0], l[1], unit]
        };
        assert_eq!(parse_mbap(h(5, 0, 7, 1), 5, 1), Ok(6));
        for bad in [
            h(6, 0, 7, 1),
            h(5, 1, 7, 1),
            h(5, 0, 1, 1),
            h(5, 0, 255, 1),
            h(5, 0, 7, 2),
        ] {
            assert!(parse_mbap(bad, 5, 1).is_err());
        }
    }

    #[test]
    fn crc_known_vector_and_rtu_frames() {
        // The classic example frame: read 10 holding registers from unit 1.
        assert_eq!(crc16(&[1, 3, 0, 0, 0, 10]), 0xCDC5);
        assert_eq!(
            rtu_request(1, Func::HoldingRegisters, 0, 10),
            [1, 3, 0, 0, 0, 10, 0xC5, 0xCD]
        );
        let mut ok = vec![1u8, 3, 2, 0x12, 0x34];
        ok.extend(crc16(&ok).to_le_bytes());
        assert_eq!(rtu_pdu(&ok, 1), Ok(&ok[1..5]));
        assert!(rtu_pdu(&ok, 2).is_err());
        ok[3] ^= 1;
        assert!(rtu_pdu(&ok, 1).is_err());
        assert_eq!(rtu_rest_len(0x83, None), Some(3));
        assert_eq!(rtu_rest_len(3, None), None);
        assert_eq!(rtu_rest_len(3, Some(4)), Some(7));
    }

    proptest! {
        #[test]
        fn rtu_never_panics(frame in proptest::collection::vec(any::<u8>(), 0..300), unit in any::<u8>()) {
            let _ = rtu_pdu(&frame, unit);
        }

        // Malformed input never panics (plan section 6.2).
        #[test]
        fn parse_never_panics(pdu in proptest::collection::vec(any::<u8>(), 0..300), n in 0u16..200, f in 0u8..4) {
            let f = [Func::Coils, Func::DiscreteInputs, Func::HoldingRegisters, Func::InputRegisters][usize::from(f)];
            let _ = parse_pdu(f, n, &pdu);
        }

        #[test]
        fn mbap_never_panics(h in proptest::array::uniform7(any::<u8>()), tid in any::<u16>(), unit in any::<u8>()) {
            let _ = parse_mbap(h, tid, unit);
        }
    }
}

#[cfg(test)]
mod identity_bytes {
    use proptest::prelude::*;

    use super::*;

    proptest! {
        #[test]
        fn random_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..400)) {
            let _ = parse_identification(&bytes);
            let mut answer = vec![0x2B, 0x0E];
            answer.extend(&bytes);
            let _ = parse_identification(&answer);
        }
    }
}
