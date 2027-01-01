//! FINS command and response frames, and the FINS/TCP wrapper.
//!
//! The only command that can be built is Memory Area Read (`0101`). There is no builder for
//! memory write, fill, mode change (run, stop) or any other command (FR-M07).
use heptgon_connector_sdk::Identity;

/// Memory area read.
const MEMORY_AREA_READ: [u8; 2] = [0x01, 0x01];
const CONTROLLER_DATA_READ: [u8; 2] = [0x05, 0x01];
/// Bytes of the FINS header.
const HEADER: usize = 10;
/// Most words in one read.
pub(crate) const MAX_WORDS: u16 = 990;
/// Largest FINS frame accepted: header, command, end code and the data.
pub(crate) const MAX_FRAME: usize = HEADER + 4 + 2 * MAX_WORDS as usize;
/// FINS/TCP commands.
pub(crate) const TCP_CONNECT: u32 = 0;
pub(crate) const TCP_CONNECTED: u32 = 1;
pub(crate) const TCP_FRAME: u32 = 2;

/// Source and destination of a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Route {
    pub(crate) dest_network: u8,
    pub(crate) dest_node: u8,
    pub(crate) dest_unit: u8,
    pub(crate) source_node: u8,
}

/// One read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Request {
    pub(crate) area: u8,
    pub(crate) word: u16,
    pub(crate) bit: u8,
    /// Words, or bits for a bit area.
    pub(crate) count: u16,
    pub(crate) bits: bool,
}

/// Why a response was not usable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FrameError {
    /// The device answered with an error end code. The connection is still good.
    EndCode(u16),
    /// The answer to an earlier request (UDP): ignore it.
    Stale,
    /// Not a valid response.
    Malformed(String),
}

/// Builds a memory area read with service id `sid`.
pub(crate) fn read(route: Route, sid: u8, r: Request) -> Vec<u8> {
    let word = r.word.to_be_bytes();
    let count = r.count.to_be_bytes();
    vec![
        0x80, // command, response wanted
        0x00,
        0x02, // gateway count
        route.dest_network,
        route.dest_node,
        route.dest_unit,
        0x00, // source network: local
        route.source_node,
        0x00, // source unit
        sid,
        MEMORY_AREA_READ[0],
        MEMORY_AREA_READ[1],
        r.area,
        word[0],
        word[1],
        r.bit,
        count[0],
        count[1],
    ]
}

/// Builds "controller data read": model and version of the CPU.
pub(crate) fn controller_data(route: Route, sid: u8) -> Vec<u8> {
    vec![
        0x80,
        0x00,
        0x02,
        route.dest_network,
        route.dest_node,
        route.dest_unit,
        0x00,
        route.source_node,
        0x00,
        sid,
        CONTROLLER_DATA_READ[0],
        CONTROLLER_DATA_READ[1],
        0x00, // all of it
    ]
}

/// The answer to [`controller_data`]: 20 characters of model, 20 of version, then more.
pub(crate) fn parse_controller_data(frame: &[u8], sid: u8) -> Result<Identity, FrameError> {
    let bad = |m: &str| FrameError::Malformed(m.into());
    if frame.len() < HEADER + 4 || frame[0] & 0x40 == 0 {
        return Err(bad("not a FINS response"));
    }
    if frame[9] != sid {
        return Err(FrameError::Stale);
    }
    if frame[HEADER..HEADER + 2] != CONTROLLER_DATA_READ {
        return Err(bad("answer to another command"));
    }
    let end = u16::from_be_bytes([frame[HEADER + 2], frame[HEADER + 3]]);
    if end & 0x7F3F != 0 {
        return Err(FrameError::EndCode(end));
    }
    let data = &frame[HEADER + 4..];
    let Some(fixed) = data.first_chunk::<40>() else {
        return Err(bad("short controller data"));
    };
    Ok(Identity {
        vendor: Some("Omron".to_owned()),
        model: Identity::text(&fixed[..20]),
        firmware: Identity::text(&fixed[20..]),
        ..Identity::default()
    })
}

/// Parses the response to `r`: one value per word or bit.
pub(crate) fn parse_read(frame: &[u8], sid: u8, r: Request) -> Result<Vec<u16>, FrameError> {
    let bad = |m: &str| FrameError::Malformed(m.into());
    if frame.len() < HEADER + 4 || frame[0] & 0x40 == 0 {
        return Err(bad("not a FINS response"));
    }
    if frame[9] != sid {
        return Err(FrameError::Stale);
    }
    if frame[HEADER..HEADER + 2] != MEMORY_AREA_READ {
        return Err(bad("answer to another command"));
    }
    let end = u16::from_be_bytes([frame[HEADER + 2], frame[HEADER + 3]]);
    // Bits 6, 7 and 15 only report a CPU or relay condition next to a normal completion.
    if end & 0x7F3F != 0 {
        return Err(FrameError::EndCode(end));
    }
    let data = &frame[HEADER + 4..];
    let count = usize::from(r.count);
    let expected = if r.bits { count } else { count * 2 };
    if data.len() != expected {
        return Err(FrameError::Malformed(format!(
            "expected {expected} data bytes, got {}",
            data.len()
        )));
    }
    Ok(if r.bits {
        data.iter().map(|b| u16::from(*b != 0)).collect()
    } else {
        data.as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect()
    })
}

/// Wraps a FINS/TCP message.
pub(crate) fn tcp(command: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + body.len());
    out.extend(b"FINS");
    out.extend(u32::try_from(body.len() + 8).unwrap_or(0).to_be_bytes());
    out.extend(command.to_be_bytes());
    out.extend(0u32.to_be_bytes());
    out.extend(body);
    out
}

/// Checks a FINS/TCP header and returns the command and the body length that follows.
pub(crate) fn tcp_header(head: &[u8; 16]) -> Result<(u32, usize), FrameError> {
    let word = |i: usize| u32::from_be_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
    if &head[..4] != b"FINS" {
        return Err(FrameError::Malformed("not a FINS/TCP message".into()));
    }
    if word(12) != 0 {
        return Err(FrameError::Malformed(format!(
            "FINS/TCP error code {}",
            word(12)
        )));
    }
    let len = usize::try_from(word(4))
        .ok()
        .and_then(|n| n.checked_sub(8))
        .filter(|n| *n <= MAX_FRAME)
        .ok_or_else(|| FrameError::Malformed("FINS/TCP length is out of range".into()))?;
    Ok((word(8), len))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const R: Request = Request {
        area: 0x82,
        word: 100,
        bit: 0,
        count: 2,
        bits: false,
    };

    fn response(sid: u8, end: u16, data: &[u8]) -> Vec<u8> {
        let mut f = vec![0xC0, 0, 2, 0, 1, 0, 0, 2, 0, sid, 1, 1];
        f.extend(end.to_be_bytes());
        f.extend(data);
        f
    }

    #[test]
    fn a_read_of_d100_has_the_documented_bytes() {
        let route = Route {
            dest_network: 0,
            dest_node: 1,
            dest_unit: 0,
            source_node: 2,
        };
        assert_eq!(
            read(route, 7, R),
            [0x80, 0, 2, 0, 1, 0, 0, 2, 0, 7, 1, 1, 0x82, 0, 100, 0, 0, 2]
        );
    }

    #[test]
    fn responses_are_checked() {
        assert_eq!(
            parse_read(&response(1, 0, &[0, 1, 0xFF, 0xFF]), 1, R),
            Ok(vec![1, 0xFFFF])
        );
        // A non-fatal CPU error flag does not spoil the data.
        assert!(parse_read(&response(1, 0x0040, &[0; 4]), 1, R).is_ok());
        assert_eq!(
            parse_read(&response(1, 0x1103, &[]), 1, R),
            Err(FrameError::EndCode(0x1103))
        );
        assert_eq!(
            parse_read(&response(9, 0, &[0; 4]), 1, R),
            Err(FrameError::Stale)
        );
        assert!(matches!(
            parse_read(&response(1, 0, &[0; 3]), 1, R),
            Err(FrameError::Malformed(_))
        ));
        assert!(tcp_header(&[0; 16]).is_err());
        let ok = tcp(TCP_FRAME, &[1, 2]);
        let head: [u8; 16] = ok[..16].try_into().unwrap_or([0; 16]);
        assert_eq!(tcp_header(&head), Ok((TCP_FRAME, 2)));
    }

    proptest! {
        #[test]
        fn random_bytes_never_panic(
            frame in proptest::collection::vec(any::<u8>(), 0..64),
            head in proptest::array::uniform16(any::<u8>()),
            count in 0u16..64,
            bits: bool,
        ) {
            let _ = parse_read(&frame, 0, Request { count, bits, ..R });
            let _ = tcp_header(&head);
        }
    }
}
