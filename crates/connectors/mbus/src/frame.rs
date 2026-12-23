//! M-Bus frames (EN 13757-2) and the variable data structure (EN 13757-3).
//! The only requests that can be built are `SND_NKE` (link reset) and `REQ_UD2` (FR-M07).

/// The single character acknowledge.
pub(crate) const ACK: u8 = 0xE5;
const SHORT: u8 = 0x10;
const LONG: u8 = 0x68;
const STOP: u8 = 0x16;
/// Fixed header of a variable data response.
const HEADER: usize = 12;
/// Status byte: power low, permanent or temporary error.
const STATUS_TROUBLE: u8 = 0x04 | 0x08 | 0x10;

fn short(control: u8, address: u8) -> [u8; 5] {
    [SHORT, control, address, control.wrapping_add(address), STOP]
}

pub(crate) fn link_reset(address: u8) -> [u8; 5] {
    short(0x40, address)
}

/// Asks for the meter data; `fcb` toggles between successive requests.
pub(crate) fn request_data(address: u8, fcb: bool) -> [u8; 5] {
    short(if fcb { 0x7B } else { 0x5B }, address)
}

/// Total length of the frame that starts with `head`, once it can be told.
pub(crate) fn frame_len(head: &[u8]) -> Option<Result<usize, ()>> {
    Some(match *head.first()? {
        ACK => Ok(1),
        SHORT => Ok(5),
        LONG => {
            let [_, a, b, c, ..] = head else { return None };
            if a == b && *c == LONG && *a >= 3 {
                Ok(usize::from(*a) + 6)
            } else {
                Err(())
            }
        }
        _ => Err(()),
    })
}

/// A long frame's address, control information and data, with the checksum verified.
pub(crate) fn response(frame: &[u8]) -> Option<(u8, u8, &[u8])> {
    let n = frame.len();
    if n < 9 || frame_len(frame) != Some(Ok(n)) || frame[0] != LONG || frame[n - 1] != STOP {
        return None;
    }
    let body = &frame[4..n - 2];
    let sum = body.iter().fold(0u8, |a, b| a.wrapping_add(*b));
    // RSP_UD, with or without the access demand and data flow control bits.
    if sum != frame[n - 2] || body[0] & 0xCF != 0x08 {
        return None;
    }
    Some((body[1], body[2], &body[3..]))
}

/// One data record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Record {
    /// A number in the unit's base (Wh, m3, W, degrees C, V, A ...).
    Number(f64),
    /// The meter marks this value as taken during an error.
    Errored,
    /// A record this decoder does not interpret.
    Unsupported,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Meter {
    /// The meter reports trouble in its status byte.
    pub(crate) trouble: bool,
    pub(crate) records: Vec<Record>,
}

/// Parses the data of a response with control information 0x72 (variable data, low byte first).
pub(crate) fn meter(ci: u8, data: &[u8]) -> Option<Meter> {
    if ci != 0x72 {
        return None;
    }
    let trouble = data.get(HEADER - 3)? & STATUS_TROUBLE != 0;
    let mut rest = data.get(HEADER..)?;
    let mut records = Vec::new();
    while let Some((&dif, tail)) = rest.split_first() {
        match dif {
            // Idle filler.
            0x2F => rest = tail,
            // Manufacturer specific data, and "more records follow".
            0x0F | 0x1F => break,
            _ => {
                let (record, after) = record(dif, tail)?;
                records.push(record);
                rest = after;
            }
        }
    }
    Some(Meter { trouble, records })
}

/// Skips extension bytes, returning how many there were.
fn extensions(first: u8, data: &mut &[u8]) -> Option<usize> {
    let mut last = first;
    let mut n = 0;
    while last & 0x80 != 0 {
        let (&b, rest) = data.split_first()?;
        *data = rest;
        last = b;
        n += 1;
        if n > 10 {
            return None;
        }
    }
    Some(n)
}

fn bcd(bytes: &[u8]) -> Option<f64> {
    let negative = bytes.last().is_some_and(|b| b >> 4 == 0xF);
    let mut value = 0f64;
    for (i, b) in bytes.iter().enumerate().rev() {
        let high = if negative && i + 1 == bytes.len() {
            0
        } else {
            b >> 4
        };
        if high > 9 || b & 0x0F > 9 {
            return None;
        }
        value = value * 100.0 + f64::from(high * 10 + (b & 0x0F));
    }
    Some(if negative { -value } else { value })
}

fn signed(bytes: &[u8]) -> i64 {
    let mut full = [if bytes.last().is_some_and(|b| b & 0x80 != 0) {
        0xFF
    } else {
        0
    }; 8];
    full[..bytes.len()].copy_from_slice(bytes);
    i64::from_le_bytes(full)
}

/// Power of ten and extra factor of a primary value information field.
fn unit(vif: u8) -> Option<(i32, f64)> {
    let n = i32::from(vif & 0x07);
    let m = i32::from(vif & 0x03);
    Some(match vif {
        // Energy Wh, energy J, volume m3, mass kg.
        0x00..=0x07 | 0x18..=0x1F => (n - 3, 1.0),
        0x08..=0x0F | 0x30..=0x37 => (n, 1.0),
        0x10..=0x17 | 0x38..=0x3F => (n - 6, 1.0),
        // Durations, in seconds.
        0x20..=0x27 | 0x70..=0x77 => (0, [1.0, 60.0, 3600.0, 86400.0][usize::from(vif & 0x03)]),
        // Power W, mass flow kg/h.
        0x28..=0x2F | 0x50..=0x57 => (n - 3, 1.0),
        // Volume flow per minute and per second.
        0x40..=0x47 => (n - 7, 1.0),
        0x48..=0x4F => (n - 9, 1.0),
        // Temperatures and differences, pressure.
        0x58..=0x6B => (m - 3, 1.0),
        // Heat cost allocator units, fabrication number, identification, bus address.
        0x6E | 0x78..=0x7A => (0, 1.0),
        _ => return None,
    })
}

/// The second table (first byte 0xFD): voltage and current only.
fn unit_fd(vife: u8) -> Option<(i32, f64)> {
    let n = i32::from(vife & 0x0F);
    match vife {
        0x40..=0x4F => Some((n - 9, 1.0)),
        0x50..=0x5F => Some((n - 12, 1.0)),
        _ => None,
    }
}

fn record(dif: u8, mut data: &[u8]) -> Option<(Record, &[u8])> {
    extensions(dif, &mut data)?;
    let (&vif, mut data) = data.split_first()?;
    let unit = match vif {
        0x7C | 0xFC => {
            // Plain text unit: a length and the characters.
            let (&len, rest) = data.split_first()?;
            data = rest.get(usize::from(len)..)?;
            extensions(vif, &mut data)?;
            None
        }
        0xFD => {
            let (&vife, rest) = data.split_first()?;
            data = rest;
            let more = extensions(vife, &mut data)?;
            unit_fd(vife & 0x7F).filter(|_| more == 0)
        }
        // Any further extension changes the meaning: do not guess.
        _ => {
            let more = extensions(vif, &mut data)?;
            unit(vif & 0x7F).filter(|_| more == 0)
        }
    };
    let length = match dif & 0x0F {
        0x0 | 0x8 => 0,
        0x1 | 0x9 => 1,
        0x2 | 0xA => 2,
        0x3 | 0xB => 3,
        0x4 | 0x5 | 0xC => 4,
        0x6 | 0xE => 6,
        0x7 => 8,
        // Variable length: only the forms whose size is known.
        0xD => {
            let (&lvar, rest) = data.split_first()?;
            data = rest;
            match lvar {
                0x00..=0xBF => usize::from(lvar),
                0xC0..=0xC9 | 0xD0..=0xD9 => usize::from(lvar & 0x0F),
                0xE0..=0xEF => usize::from(lvar & 0x0F),
                _ => return None,
            }
        }
        _ => return None,
    };
    let bytes = data.get(..length)?;
    let after = &data[length..];
    // Function field: instantaneous, maximum, minimum, or value during error state.
    if dif & 0x30 == 0x30 {
        return Some((Record::Errored, after));
    }
    let raw = match dif & 0x0F {
        0x1..=0x4 | 0x6 | 0x7 => Some(signed(bytes) as f64),
        0x5 => <[u8; 4]>::try_from(bytes)
            .ok()
            .map(|b| f64::from(f32::from_le_bytes(b))),
        0x9..=0xC | 0xE => bcd(bytes),
        _ => None,
    };
    let record = match (raw, unit) {
        (Some(v), Some((exponent, factor))) => {
            // Divide for negative powers: 123 / 10 is exact where 123 * 0.1 is not.
            let scaled = if exponent < 0 {
                v / 10f64.powi(-exponent)
            } else {
                v * 10f64.powi(exponent)
            };
            Record::Number(scaled * factor)
        }
        _ => Record::Unsupported,
    };
    Some((record, after))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn records(bytes: &[u8]) -> Vec<Record> {
        let mut data = vec![0u8; HEADER];
        data.extend(bytes);
        meter(0x72, &data).map(|m| m.records).unwrap_or_default()
    }

    #[test]
    fn requests_are_link_reset_and_data_request_only() {
        assert_eq!(link_reset(5), [0x10, 0x40, 5, 0x45, 0x16]);
        assert_eq!(request_data(5, true), [0x10, 0x7B, 5, 0x80, 0x16]);
    }

    #[test]
    fn records_are_scaled_by_their_unit() {
        let got = records(&[
            0x04, 0x03, 0x39, 0x30, 0, 0, // int32 12345, Wh
            0x02, 0x5A, 0xD7, 0x00, // int16 215, 0.1 degrees
            0x0C, 0x14, 0x34, 0x12, 0x00, 0x00, // BCD 1234, 0.01 m3
            0x2F, 0x02, 0xFD, 0x48, 0xF6, 0x08, // voltage 2294 * 0.1 V
            0x32, 0x2B, 1, 0, // value during error
            0x02, 0x6C, 1, 1, // a date
            0x0F, 1, 2, 3,
        ]);
        assert_eq!(
            got,
            [
                Record::Number(12345.0),
                Record::Number(21.5),
                Record::Number(12.34),
                Record::Number(229.4),
                Record::Errored,
                Record::Unsupported,
            ]
        );
        assert_eq!(records(&[0x0A, 0x2B, 0x23, 0xF1]), [Record::Number(-123.0)]);
        assert_eq!(records(&[0x09, 0x2B, 0xAA]), [Record::Unsupported]);
    }

    #[test]
    fn a_bad_checksum_or_length_is_refused() {
        let mut f = vec![0x68, 3, 3, 0x68, 0x08, 1, 0x72, 0x7B, 0x16];
        assert_eq!(response(&f), Some((1, 0x72, &[][..])));
        f[7] ^= 1;
        assert_eq!(response(&f), None);
        assert_eq!(frame_len(&[0x68, 3, 4, 0x68]), Some(Err(())));
        assert_eq!(frame_len(&[0x68, 3]), None);
    }

    proptest! {
        #[test]
        fn random_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..160)) {
            let _ = frame_len(&data);
            let _ = response(&data);
            let _ = meter(0x72, &data);
        }
    }
}
