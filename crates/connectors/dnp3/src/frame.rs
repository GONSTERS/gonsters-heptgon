//! DNP3 link and transport layers (IEEE 1815).

/// Start bytes.
pub(crate) const START: [u8; 2] = [0x05, 0x64];
/// Start, length, control, destination, source and header CRC.
pub(crate) const HEADER: usize = 10;
/// Master to outstation, primary, unconfirmed user data.
pub(crate) const USER_DATA: u8 = 0xC4;
/// Master's acknowledge of a confirmed frame.
pub(crate) const ACK: u8 = 0x80;
/// Master's answer to "request link status".
pub(crate) const LINK_STATUS: u8 = 0x8B;
/// Data bytes per transport segment: 250 user bytes less the transport header.
const SEGMENT: usize = 249;

pub(crate) fn crc(data: &[u8]) -> u16 {
    !data.iter().fold(0u16, |mut crc, b| {
        crc ^= u16::from(*b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xA6BC
            } else {
                crc >> 1
            };
        }
        crc
    })
}

/// One link frame: header block, then the user data in blocks of 16, each with its CRC.
pub(crate) fn frame(control: u8, destination: u16, source: u16, user: &[u8]) -> Vec<u8> {
    let user = &user[..user.len().min(250)];
    let mut out = START.to_vec();
    out.push(5 + user.len() as u8);
    out.push(control);
    out.extend(destination.to_le_bytes());
    out.extend(source.to_le_bytes());
    let c = crc(&out);
    out.extend(c.to_le_bytes());
    for block in user.chunks(16) {
        out.extend(block);
        out.extend(crc(block).to_le_bytes());
    }
    out
}

/// A checked frame header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Header {
    pub(crate) control: u8,
    pub(crate) destination: u16,
    pub(crate) source: u16,
    /// User bytes, CRCs not counted.
    pub(crate) user: usize,
}

impl Header {
    /// Bytes that follow the header on the wire.
    pub(crate) fn body_len(self) -> usize {
        self.user + 2 * self.user.div_ceil(16)
    }
}

pub(crate) fn header(h: &[u8; HEADER]) -> Option<Header> {
    if h[..2] != START || crc(&h[..8]) != u16::from_le_bytes([h[8], h[9]]) {
        return None;
    }
    Some(Header {
        control: h[3],
        destination: u16::from_le_bytes([h[4], h[5]]),
        source: u16::from_le_bytes([h[6], h[7]]),
        user: usize::from(h[2]).checked_sub(5)?,
    })
}

/// Checks the block CRCs and returns the user data.
pub(crate) fn user_data(body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for block in body.chunks(18) {
        let (data, check) = block.split_at(block.len().checked_sub(2)?);
        if data.is_empty() || crc(data).to_le_bytes() != check {
            return None;
        }
        out.extend(data);
    }
    Some(out)
}

/// Splits an application fragment into transport segments.
pub(crate) fn segments(fragment: &[u8], sequence: u8) -> Vec<Vec<u8>> {
    let count = fragment.len().div_ceil(SEGMENT).max(1);
    fragment
        .chunks(SEGMENT)
        .enumerate()
        .map(|(i, part)| {
            let mut s = sequence.wrapping_add(i as u8) & 0x3F;
            if i == 0 {
                s |= 0x40;
            }
            if i + 1 == count {
                s |= 0x80;
            }
            let mut out = vec![s];
            out.extend(part);
            out
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn crc_matches_the_published_check_value() {
        // CRC-16/DNP of "123456789".
        assert_eq!(crc(b"123456789"), 0xEA82);
    }

    #[test]
    fn a_frame_round_trips_and_a_flipped_bit_is_refused() {
        let user: Vec<u8> = (0..40).collect();
        let mut f = frame(USER_DATA, 10, 1, &user);
        let mut head = [0u8; HEADER];
        head.copy_from_slice(&f[..HEADER]);
        let h = header(&head).unwrap_or_else(|| unreachable!("own header"));
        assert_eq!((h.destination, h.source, h.user), (10, 1, 40));
        assert_eq!(h.body_len(), f.len() - HEADER);
        assert_eq!(user_data(&f[HEADER..]), Some(user));
        let last = f.len() - 3;
        f[last] ^= 1;
        assert_eq!(user_data(&f[HEADER..]), None);
    }

    proptest! {
        #[test]
        fn random_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 10..300)) {
            let mut head = [0u8; HEADER];
            head.copy_from_slice(&data[..HEADER]);
            let _ = header(&head).map(Header::body_len);
            let _ = user_data(&data);
        }
    }
}
