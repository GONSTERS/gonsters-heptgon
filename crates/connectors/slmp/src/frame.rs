//! SLMP 3E frames in binary code.
//!
//! The only request that can be built is batch read (command `0x0401`). There is no builder for
//! any write, remote control or file command (FR-M07).
use heptgon_connector_sdk::Identity;

/// Batch read.
const BATCH_READ: u16 = 0x0401;
const READ_TYPE_NAME: u16 = 0x0101;
/// Subheader of a 3E request and of its response.
const REQUEST: [u8; 2] = [0x50, 0x00];
const RESPONSE: [u8; 2] = [0xD0, 0x00];
/// Bytes of a response before the data length applies.
pub(crate) const RESPONSE_HEAD: usize = 9;
/// Most words in one batch read.
pub(crate) const MAX_WORDS: u16 = 960;
/// Most bit points in one batch read.
pub(crate) const MAX_BITS: u16 = 3584;
/// Largest response data length: end code and 960 words.
const MAX_LENGTH: usize = 2 + 2 * MAX_WORDS as usize;

/// Where the request is sent (the 3E access route).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Route {
    pub(crate) network: u8,
    pub(crate) station: u8,
    pub(crate) module_io: u16,
}

/// One batch read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Request {
    pub(crate) code: u8,
    pub(crate) bit: bool,
    pub(crate) head: u32,
    pub(crate) points: u16,
}

/// Why a response was not usable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FrameError {
    /// The device answered with a non-zero end code. The connection is still good.
    EndCode(u16),
    /// Not a valid response.
    Malformed(String),
}

/// Builds a batch read. `timer` is the monitoring timer in units of 250 ms.
pub(crate) fn batch_read(route: Route, timer: u16, r: Request) -> Vec<u8> {
    let head = r.head.to_le_bytes();
    let mut body = Vec::with_capacity(12);
    body.extend(timer.to_le_bytes());
    body.extend(BATCH_READ.to_le_bytes());
    body.extend(u16::from(r.bit).to_le_bytes());
    body.extend([head[0], head[1], head[2], r.code]);
    body.extend(r.points.to_le_bytes());
    let mut frame = Vec::with_capacity(RESPONSE_HEAD + body.len());
    frame.extend(REQUEST);
    frame.extend([route.network, route.station]);
    frame.extend(route.module_io.to_le_bytes());
    frame.push(0); // multidrop station: not used
    frame.extend(u16::try_from(body.len()).unwrap_or(0).to_le_bytes());
    frame.extend(body);
    frame
}

/// Builds "read type name": which CPU answers.
pub(crate) fn type_name(route: Route, timer: u16) -> Vec<u8> {
    let mut frame = Vec::with_capacity(RESPONSE_HEAD + 6);
    frame.extend(REQUEST);
    frame.extend([route.network, route.station]);
    frame.extend(route.module_io.to_le_bytes());
    frame.push(0);
    frame.extend(6u16.to_le_bytes());
    frame.extend(timer.to_le_bytes());
    frame.extend(READ_TYPE_NAME.to_le_bytes());
    frame.extend(0u16.to_le_bytes());
    frame
}

/// The answer to [`type_name`]: end code, 16 characters of model name, model code.
pub(crate) fn parse_type_name(body: &[u8]) -> Result<Identity, FrameError> {
    let Some((end, data)) = body.split_first_chunk::<2>() else {
        return Err(FrameError::Malformed("response has no end code".into()));
    };
    let end = u16::from_le_bytes(*end);
    if end != 0 {
        return Err(FrameError::EndCode(end));
    }
    let Some(name) = data.first_chunk::<16>() else {
        return Err(FrameError::Malformed("short type name".into()));
    };
    Ok(Identity {
        vendor: Some("Mitsubishi Electric".to_owned()),
        model: Identity::text(name),
        ..Identity::default()
    })
}

/// Checks the fixed part of a response and returns how many bytes follow.
pub(crate) fn response_length(head: &[u8; RESPONSE_HEAD]) -> Result<usize, FrameError> {
    if head[..2] != RESPONSE {
        return Err(FrameError::Malformed("not a 3E response".into()));
    }
    let n = usize::from(u16::from_le_bytes([head[7], head[8]]));
    if !(2..=MAX_LENGTH).contains(&n) {
        return Err(FrameError::Malformed(format!(
            "response length {n} is out of range"
        )));
    }
    Ok(n)
}

/// Parses what follows the fixed part: the end code, then one value per point (bits as 0 or 1).
pub(crate) fn parse_read(body: &[u8], r: Request) -> Result<Vec<u16>, FrameError> {
    let Some((end, data)) = body.split_first_chunk::<2>() else {
        return Err(FrameError::Malformed("response has no end code".into()));
    };
    let end = u16::from_le_bytes(*end);
    if end != 0 {
        return Err(FrameError::EndCode(end));
    }
    let points = usize::from(r.points);
    let expected = if r.bit {
        points.div_ceil(2)
    } else {
        points * 2
    };
    if data.len() != expected {
        return Err(FrameError::Malformed(format!(
            "expected {expected} data bytes, got {}",
            data.len()
        )));
    }
    Ok(if r.bit {
        // Two points per byte, the first in the high nibble.
        data.iter()
            .flat_map(|b| [u16::from(b >> 4 != 0), u16::from(b & 0x0F != 0)])
            .take(points)
            .collect()
    } else {
        data.as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const ROUTE: Route = Route {
        network: 0,
        station: 0xFF,
        module_io: 0x03FF,
    };

    #[test]
    fn a_word_read_of_d100_has_the_documented_bytes() {
        let r = Request {
            code: 0xA8,
            bit: false,
            head: 100,
            points: 3,
        };
        assert_eq!(
            batch_read(ROUTE, 4, r),
            [
                0x50, 0x00, 0x00, 0xFF, 0xFF, 0x03, 0x00, 0x0C, 0x00, 0x04, 0x00, 0x01, 0x04, 0x00,
                0x00, 0x64, 0x00, 0x00, 0xA8, 0x03, 0x00
            ]
        );
    }

    #[test]
    fn bits_unpack_high_nibble_first() {
        let r = Request {
            code: 0x90,
            bit: true,
            head: 0,
            points: 3,
        };
        assert_eq!(parse_read(&[0, 0, 0x10, 0x10], r), Ok(vec![1, 0, 1]));
    }

    #[test]
    fn end_codes_and_bad_lengths_are_told_apart() {
        let r = Request {
            code: 0xA8,
            bit: false,
            head: 0,
            points: 1,
        };
        assert_eq!(
            parse_read(&[0x56, 0xC0, 0, 0], r),
            Err(FrameError::EndCode(0xC056))
        );
        assert!(matches!(
            parse_read(&[0, 0, 1], r),
            Err(FrameError::Malformed(_))
        ));
        assert!(response_length(&[0xD0, 0, 0, 0xFF, 0xFF, 3, 0, 1, 0]).is_err());
        assert!(response_length(&[0x50, 0, 0, 0xFF, 0xFF, 3, 0, 4, 0]).is_err());
    }

    proptest! {
        #[test]
        fn random_bytes_never_panic(
            head in proptest::array::uniform9(any::<u8>()),
            body in proptest::collection::vec(any::<u8>(), 0..64),
            bit: bool,
            points in 0u16..64,
        ) {
            let _ = response_length(&head);
            let _ = parse_read(&body, Request { code: 0xA8, bit, head: 0, points });
        }
    }
}
