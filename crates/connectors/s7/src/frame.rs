//! S7comm frames over ISO-on-TCP: TPKT, COTP, and the three messages this crate knows.
//!
//! The crate builds exactly three requests: the COTP connection request, S7 "setup
//! communication", and S7 "read variable". [`Func`] lists the two S7 functions and has no other
//! variant, so no write, download, upload or PLC control request can be built (FR-M07).
//! Every parser checks every length and never panics on any input.

use heptgon_connector_sdk::Identity;

use crate::address::Area;

/// The S7 functions this crate can send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Func {
    SetupCommunication,
    ReadVar,
}

impl Func {
    fn code(self) -> u8 {
        match self {
            Self::SetupCommunication => 240,
            Self::ReadVar => 4,
        }
    }
}

/// A frame that is not what it should be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FrameError {
    /// The device refused the whole request with an S7 error class and code. The link is fine.
    Refused { class: u8, code: u8 },
    /// The frame is damaged or unexpected. The link is dropped.
    Malformed(String),
}

fn bad<T>(m: &str) -> Result<T, FrameError> {
    Err(FrameError::Malformed(m.into()))
}

/// One byte range to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Item {
    pub(crate) area: Area,
    pub(crate) byte: u32,
    pub(crate) len: u16,
}

/// What the device answered for one item: the bytes, or the item return code.
pub(crate) type ItemResult = Result<Vec<u8>, u8>;

/// Wraps a payload in a TPKT header.
fn tpkt(payload: &[u8]) -> Vec<u8> {
    let total = u16::try_from(payload.len() + 4).unwrap_or(u16::MAX);
    let mut v = vec![3, 0];
    v.extend_from_slice(&total.to_be_bytes());
    v.extend_from_slice(payload);
    v
}

/// COTP connection request with our TSAP `0100` and the PLC's `01` plus rack and slot.
pub(crate) fn connection_request(rack: u8, slot: u8) -> Vec<u8> {
    tpkt(&[
        17,
        0xE0,
        0,
        0,
        0,
        1,
        0,
        0xC1,
        2,
        0x01,
        0x00,
        0xC2,
        2,
        0x01,
        rack * 32 + slot,
        0xC0,
        1,
        0x0A,
    ])
}

/// Checks the COTP connection confirm (the payload after the TPKT header).
pub(crate) fn parse_connection_confirm(payload: &[u8]) -> Result<(), FrameError> {
    match payload.get(1) {
        Some(0xD0) => Ok(()),
        _ => bad("the device did not confirm the connection"),
    }
}

fn s7_message(rosctr: u8, reference: u16, params: &[u8], data: &[u8]) -> Vec<u8> {
    let mut v = vec![2, 0xF0, 0x80, 0x32, rosctr, 0, 0];
    v.extend_from_slice(&reference.to_be_bytes());
    v.extend_from_slice(&u16::try_from(params.len()).unwrap_or(0).to_be_bytes());
    v.extend_from_slice(&u16::try_from(data.len()).unwrap_or(0).to_be_bytes());
    v.extend_from_slice(params);
    v.extend_from_slice(data);
    tpkt(&v)
}

/// "Setup communication": one job at a time, our PDU size wish.
pub(crate) fn setup_request(reference: u16, pdu: u16) -> Vec<u8> {
    let mut p = vec![Func::SetupCommunication.code(), 0, 0, 1, 0, 1];
    p.extend_from_slice(&pdu.to_be_bytes());
    s7_message(1, reference, &p, &[])
}

/// "Read variable" for byte ranges.
pub(crate) fn read_request(reference: u16, items: &[Item]) -> Vec<u8> {
    let mut p = vec![Func::ReadVar.code(), u8::try_from(items.len()).unwrap_or(0)];
    for it in items {
        let (area, db) = match it.area {
            Area::Db(n) => (0x84, n),
            Area::M => (0x83, 0),
            Area::I => (0x81, 0),
            Area::Q => (0x82, 0),
        };
        p.extend_from_slice(&[0x12, 0x0A, 0x10, 0x02]);
        p.extend_from_slice(&it.len.to_be_bytes());
        p.extend_from_slice(&db.to_be_bytes());
        p.push(area);
        p.extend_from_slice(&(it.byte * 8).to_be_bytes()[1..]);
    }
    s7_message(1, reference, &p, &[])
}

/// A "read system status list" request (userdata, CPU functions). `more` asks for the next part
/// of an answer that did not fit one PDU.
pub(crate) fn szl_request(reference: u16, id: u16, more: Option<u8>) -> Vec<u8> {
    match more {
        None => {
            let mut data = vec![0xFF, 0x09, 0x00, 0x04];
            data.extend_from_slice(&id.to_be_bytes());
            data.extend_from_slice(&[0, 0]);
            let params = [0, 1, 0x12, 4, 0x11, 0x44, 1, 0];
            s7_message(7, reference, &params, &data)
        }
        Some(sequence) => {
            let params = [0, 1, 0x12, 8, 0x12, 0x44, 1, sequence, 0, 0, 0, 0];
            s7_message(7, reference, &params, &[0x0A, 0, 0, 0])
        }
    }
}

/// One part of a system status list: its bytes, and the sequence number to ask for the next.
pub(crate) fn parse_szl(
    payload: &[u8],
    reference: u16,
) -> Result<(Vec<u8>, Option<u8>), FrameError> {
    if payload.get(..3) != Some(&[2, 0xF0, 0x80]) {
        return bad("not an S7 data frame");
    }
    let s7 = &payload[3..];
    if s7.len() < 10 || s7[0] != 0x32 || s7[1] != 7 {
        return bad("not a userdata answer");
    }
    if u16::from_be_bytes([s7[4], s7[5]]) != reference {
        return bad("the answer belongs to another request");
    }
    let plen = usize::from(u16::from_be_bytes([s7[6], s7[7]]));
    let dlen = usize::from(u16::from_be_bytes([s7[8], s7[9]]));
    let rest = &s7[10..];
    if plen < 12 || plen + dlen > rest.len() || dlen < 4 {
        return bad("the lengths in the S7 header exceed the frame");
    }
    let (params, data) = rest.split_at(plen);
    let (class, code) = (params[10], params[11]);
    if class != 0 || code != 0 || data[0] != 0xFF {
        return Err(FrameError::Refused { class, code });
    }
    let len = usize::from(u16::from_be_bytes([data[2], data[3]]));
    let Some(bytes) = data.get(4..4 + len) else {
        return bad("the data part is short");
    };
    // Byte 9 is zero on the last part.
    let more = (params[9] != 0).then_some(params[7]);
    Ok((bytes.to_vec(), more))
}

/// The records of a list: after its id, index, record length and count.
fn records(list: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    let size = list
        .get(4..6)
        .map_or(0, |b| usize::from(u16::from_be_bytes([b[0], b[1]])));
    list.get(8..)
        .unwrap_or_default()
        .chunks_exact(size.max(2))
        .map(|r| (u16::from_be_bytes([r[0], r[1]]), &r[2..]))
}

/// Module identification (list 0x0011) and component identification (list 0x001C) as one
/// identity. Either may be empty.
pub(crate) fn identity(module: &[u8], component: &[u8]) -> Identity {
    let mut out = Identity {
        vendor: Some("Siemens".to_owned()),
        ..Identity::default()
    };
    for (index, record) in records(module) {
        // 20 characters of order number, module type, then two version words.
        if record.len() < 26 {
            continue;
        }
        match index {
            1 => out.model = Identity::text(&record[..20]),
            7 => out.firmware = Some(format!("V{}.{}.{}", record[23], record[24], record[25])),
            _ => {}
        }
    }
    for (index, record) in records(component) {
        match index {
            1 => out.name = Identity::text(record.split(|b| *b == 0).next().unwrap_or_default()),
            5 => out.serial = Identity::text(record.split(|b| *b == 0).next().unwrap_or_default()),
            7 if out.model.is_none() => {
                out.model = Identity::text(record.split(|b| *b == 0).next().unwrap_or_default());
            }
            _ => {}
        }
    }
    out
}

/// The S7 header of an answer, checked. Returns the parameter and data parts.
fn answer(payload: &[u8], reference: u16, func: Func) -> Result<(&[u8], &[u8]), FrameError> {
    if payload.get(..3) != Some(&[2, 0xF0, 0x80]) {
        return bad("not an S7 data frame");
    }
    let s7 = &payload[3..];
    if s7.len() < 12 || s7[0] != 0x32 {
        return bad("the S7 header is missing or short");
    }
    if u16::from_be_bytes([s7[4], s7[5]]) != reference {
        return bad("the answer belongs to another request");
    }
    let (class, code) = (s7[10], s7[11]);
    if class != 0 || code != 0 {
        return Err(FrameError::Refused { class, code });
    }
    if s7[1] != 3 {
        return bad("not an answer");
    }
    let plen = usize::from(u16::from_be_bytes([s7[6], s7[7]]));
    let dlen = usize::from(u16::from_be_bytes([s7[8], s7[9]]));
    let rest = &s7[12..];
    if plen + dlen > rest.len() {
        return bad("the lengths in the S7 header exceed the frame");
    }
    let (params, data) = rest.split_at(plen);
    if params.first() != Some(&func.code()) {
        return bad("the answer is for another function");
    }
    Ok((params, &data[..dlen]))
}

/// The PDU size the device agreed to.
pub(crate) fn parse_setup_response(payload: &[u8], reference: u16) -> Result<u16, FrameError> {
    let (params, _) = answer(payload, reference, Func::SetupCommunication)?;
    match params.get(6..8) {
        Some(b) => Ok(u16::from_be_bytes([b[0], b[1]])),
        None => bad("the setup answer is short"),
    }
}

/// One result per requested item, in order.
pub(crate) fn parse_read_response(
    payload: &[u8],
    reference: u16,
    items: &[Item],
) -> Result<Vec<ItemResult>, FrameError> {
    let (params, mut data) = answer(payload, reference, Func::ReadVar)?;
    if usize::from(params.get(1).copied().unwrap_or(0)) != items.len() {
        return bad("the answer has another number of items than the request");
    }
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let Some(head) = data.get(..4) else {
            return bad("the data part is short");
        };
        let (rc, size, field) = (
            head[0],
            head[1],
            usize::from(u16::from_be_bytes([head[2], head[3]])),
        );
        data = &data[4..];
        if rc != 0xFF {
            out.push(Err(rc));
            continue;
        }
        // Sizes 3, 4 and 5 count bits, the others bytes.
        let n = match size {
            3 => field.div_ceil(8),
            4 | 5 => field / 8,
            _ => field,
        };
        if n != usize::from(item.len) {
            return bad("an item has another length than requested");
        }
        let Some(bytes) = data.get(..n) else {
            return bad("the data part is short");
        };
        out.push(Ok(bytes.to_vec()));
        data = &data[n..];
        if n % 2 == 1 && i + 1 < items.len() {
            data = data.get(1..).unwrap_or(&[]);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn answer_frame(reference: u16, func: u8, count: u8, data: &[u8]) -> Vec<u8> {
        let p = [func, count];
        let mut v = vec![2, 0xF0, 0x80, 0x32, 3, 0, 0];
        v.extend_from_slice(&reference.to_be_bytes());
        v.extend_from_slice(&2u16.to_be_bytes());
        v.extend_from_slice(&u16::try_from(data.len()).unwrap().to_be_bytes());
        v.extend_from_slice(&[0, 0]);
        v.extend_from_slice(&p);
        v.extend_from_slice(data);
        v
    }

    fn item(len: u16) -> Item {
        Item {
            area: Area::Db(1),
            byte: 0,
            len,
        }
    }

    #[test]
    fn a_read_request_is_the_one_the_spike_sent() {
        let f = read_request(
            2,
            &[Item {
                area: Area::Db(1),
                byte: 0,
                len: 20,
            }],
        );
        assert_eq!(
            f,
            [
                3, 0, 0, 31, 2, 0xF0, 0x80, 0x32, 1, 0, 0, 0, 2, 0, 14, 0, 0, 4, 1, 0x12, 0x0A,
                0x10, 2, 0, 20, 0, 1, 0x84, 0, 0, 0
            ]
        );
    }

    #[test]
    fn answers_split_into_items_with_padding_and_error_codes() {
        // Item 1: 3 bytes (odd, padded), item 2: refused, item 3: 2 bytes.
        let data = [
            0xFF, 4, 0, 24, 1, 2, 3, 0, // 3 bytes + pad
            0x0A, 0, 0, 0, // object does not exist
            0xFF, 4, 0, 16, 9, 8,
        ];
        let r = parse_read_response(
            &answer_frame(5, 4, 3, &data),
            5,
            &[item(3), item(1), item(2)],
        )
        .unwrap();
        assert_eq!(r, vec![Ok(vec![1, 2, 3]), Err(0x0A), Ok(vec![9, 8])]);
    }

    #[test]
    fn mismatches_are_protocol_errors() {
        let data = [0xFF, 4, 0, 16, 1, 2];
        let f = answer_frame(5, 4, 1, &data);
        assert!(parse_read_response(&f, 6, &[item(2)]).is_err(), "reference");
        assert!(parse_read_response(&f, 5, &[item(3)]).is_err(), "length");
        assert!(
            parse_read_response(&f, 5, &[item(2), item(2)]).is_err(),
            "count"
        );
        assert!(parse_read_response(&answer_frame(5, 240, 1, &data), 5, &[item(2)]).is_err());
        assert!(
            parse_read_response(&f[..f.len() - 1], 5, &[item(2)]).is_err(),
            "cut"
        );
    }

    #[test]
    fn a_header_error_is_a_refusal_not_damage() {
        let mut f = answer_frame(5, 4, 1, &[]);
        f[3 + 10] = 0x81;
        f[3 + 11] = 4;
        assert_eq!(
            parse_read_response(&f, 5, &[item(2)]),
            Err(FrameError::Refused {
                class: 0x81,
                code: 4
            })
        );
    }

    #[test]
    fn setup_gives_the_negotiated_size() {
        let mut p = answer_frame(1, 240, 0, &[]);
        // Parameter part: function, reserved, two AMQ counts, PDU size.
        let plen = 8u16;
        p[3 + 6..3 + 8].copy_from_slice(&plen.to_be_bytes());
        p.truncate(3 + 12);
        p.extend_from_slice(&[240, 0, 0, 1, 0, 1, 0x01, 0xE0]);
        assert_eq!(parse_setup_response(&p, 1), Ok(480));
    }

    proptest! {
        #[test]
        fn random_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..200), n in 0usize..4) {
            let items = vec![item(2); n];
            let _ = parse_read_response(&bytes, 1, &items);
            let _ = parse_setup_response(&bytes, 1);
            let _ = parse_connection_confirm(&bytes);
        }

        #[test]
        fn damaged_valid_frames_never_panic(cut in 0usize..40, flip in 0usize..40, v in any::<u8>()) {
            let data = [0xFF, 4, 0, 16, 1, 2];
            let mut f = answer_frame(5, 4, 1, &data);
            if flip < f.len() { f[flip] = v; }
            f.truncate(f.len().saturating_sub(cut));
            let _ = parse_read_response(&f, 5, &[item(2)]);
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
            let _ = parse_szl(&bytes, 1);
            let mut answer = vec![2, 0xF0, 0x80, 0x32, 7, 0, 0, 0, 1];
            answer.extend(&bytes);
            let _ = parse_szl(&answer, 1);
            let _ = identity(&bytes, &bytes);
        }
    }
}
