//! EtherNet/IP encapsulation and the CIP messages of a tag read.
//!
//! The only CIP services that can be built are Read Tag (`0x4C`) and the two envelopes that carry
//! it: Multiple Service Packet (`0x0A`) and Unconnected Send (`0x52`). There is no builder for
//! Write Tag, reset, run, stop or any other service (FR-M07).

use heptgon_connector_sdk::Identity;

const READ_TAG: u8 = 0x4C;
/// Get Instance Attribute List, of the Symbol class: the names and types of the tags.
const LIST_SYMBOLS: u8 = 0x55;
const MULTIPLE_SERVICE: u8 = 0x0A;
const UNCONNECTED_SEND: u8 = 0x52;
/// Encapsulation commands.
pub(crate) const REGISTER_SESSION: u16 = 0x65;
pub(crate) const UNREGISTER_SESSION: u16 = 0x66;
pub(crate) const SEND_RR_DATA: u16 = 0x6F;
/// Asks a device what it is. Needs no session.
pub(crate) const LIST_IDENTITY: u16 = 0x63;
/// Bytes of the encapsulation header.
pub(crate) const HEADER: usize = 24;
/// Largest encapsulation data accepted.
pub(crate) const MAX_DATA: usize = 4096;

/// Why a response was not usable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FrameError {
    /// The controller refused the request with this CIP general status. The session is good.
    Status(u8),
    /// Not a valid response.
    Malformed(String),
}

fn bad(m: &str) -> FrameError {
    FrameError::Malformed(m.into())
}

/// One encapsulation message. `context` is echoed by the target.
pub(crate) fn encapsulate(command: u16, session: u32, context: u64, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + data.len());
    out.extend(command.to_le_bytes());
    out.extend(u16::try_from(data.len()).unwrap_or(0).to_le_bytes());
    out.extend(session.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(context.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(data);
    out
}

/// Parsed encapsulation header: command, data length, session.
pub(crate) fn header(
    head: &[u8; HEADER],
    command: u16,
    context: u64,
) -> Result<(usize, u32), FrameError> {
    let u16_at = |i: usize| u16::from_le_bytes([head[i], head[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
    if u16_at(0) != command || head[12..20] != context.to_le_bytes() {
        return Err(bad("answer to another request"));
    }
    if u32_at(8) != 0 {
        return Err(FrameError::Malformed(format!(
            "encapsulation status {:#x}",
            u32_at(8)
        )));
    }
    let len = usize::from(u16_at(2));
    if len > MAX_DATA {
        return Err(bad("encapsulation length is out of range"));
    }
    Ok((len, u32_at(4)))
}

/// Data of `RegisterSession`: protocol version 1, no options.
pub(crate) const REGISTER_DATA: [u8; 4] = [1, 0, 0, 0];

/// The identity item of a `ListIdentity` answer (CIP Identity object).
pub(crate) fn parse_identity(data: &[u8]) -> Result<Identity, FrameError> {
    // Item count, item type, length, encapsulation version and socket address come first.
    let item = data.get(..4).filter(|h| h[2..4] == [0x0C, 0x00]);
    let body = item.and_then(|_| data.get(24..));
    let Some(fixed) = body.and_then(|b| b.first_chunk::<15>()) else {
        return Err(bad("no identity in the answer"));
    };
    let vendor = u16::from_le_bytes([fixed[0], fixed[1]]);
    let serial = u32::from_le_bytes([fixed[10], fixed[11], fixed[12], fixed[13]]);
    let name = body.and_then(|b| b.get(15..15 + usize::from(fixed[14])));
    Ok(Identity {
        vendor: Some(match vendor {
            1 => "Rockwell Automation / Allen-Bradley".to_owned(),
            other => format!("CIP vendor {other}"),
        }),
        model: name.and_then(Identity::text),
        firmware: Some(format!("{}.{}", fixed[6], fixed[7])),
        serial: Some(format!("{serial:08X}")),
        name: None,
    })
}

fn read_tag(path: &[u8]) -> Vec<u8> {
    let mut m = vec![READ_TAG, u8::try_from(path.len() / 2).unwrap_or(0)];
    m.extend(path);
    m.extend(1u16.to_le_bytes()); // one element
    m
}

/// The CIP message that reads the tags with these paths: a single Read Tag, or several in one
/// Multiple Service Packet.
pub(crate) fn read_message(paths: &[&[u8]]) -> Vec<u8> {
    if let [path] = paths {
        return read_tag(path);
    }
    // Message router: class 2, instance 1.
    let mut m = vec![MULTIPLE_SERVICE, 2, 0x20, 0x02, 0x24, 0x01];
    let services: Vec<Vec<u8>> = paths.iter().map(|p| read_tag(p)).collect();
    let count = u16::try_from(services.len()).unwrap_or(0);
    m.extend(count.to_le_bytes());
    let mut offset = 2 + 2 * services.len();
    for s in &services {
        m.extend(u16::try_from(offset).unwrap_or(0).to_le_bytes());
        offset += s.len();
    }
    m.extend(services.concat());
    m
}

/// `SendRRData` data carrying `message`; with a `slot` it is routed over the backplane (port 1)
/// by Unconnected Send.
pub(crate) fn send_rr_data(message: &[u8], slot: Option<u8>) -> Vec<u8> {
    let routed;
    let message = match slot {
        None => message,
        Some(slot) => {
            // Connection manager: class 6, instance 1. Tick time and count: about 2 s.
            let mut m = vec![UNCONNECTED_SEND, 2, 0x20, 0x06, 0x24, 0x01, 0x0A, 0xC8];
            m.extend(u16::try_from(message.len()).unwrap_or(0).to_le_bytes());
            m.extend(message);
            if message.len() % 2 == 1 {
                m.push(0);
            }
            m.extend([1, 0, 1, slot]);
            routed = m;
            &routed
        }
    };
    let mut d = vec![0, 0, 0, 0, 10, 0]; // interface handle, timeout in seconds
    d.extend([2, 0, 0, 0, 0, 0]); // two items: a null address
    d.extend([0xB2, 0x00]); // and unconnected data
    d.extend(u16::try_from(message.len()).unwrap_or(0).to_le_bytes());
    d.extend(message);
    d
}

/// The CIP reply inside `SendRRData` data.
fn cip_reply(data: &[u8]) -> Result<&[u8], FrameError> {
    let count = data.get(6..8).ok_or_else(|| bad("short reply"))?;
    let mut rest = data.get(8..).ok_or_else(|| bad("short reply"))?;
    for _ in 0..u16::from_le_bytes([count[0], count[1]]).min(4) {
        let (head, tail) = rest
            .split_first_chunk::<4>()
            .ok_or_else(|| bad("short item"))?;
        let len = usize::from(u16::from_le_bytes([head[2], head[3]]));
        let body = tail.get(..len).ok_or_else(|| bad("short item"))?;
        if head[0] == 0xB2 {
            return Ok(body);
        }
        rest = &tail[len..];
    }
    Err(bad("no data item"))
}

/// Splits one CIP response into general status and data.
fn service_reply(reply: &[u8], service: u8) -> Result<(u8, &[u8]), FrameError> {
    let [got, _, status, extra, rest @ ..] = reply else {
        return Err(bad("short CIP reply"));
    };
    // A refusal by the router comes back as the reply of the envelope service.
    if *got != service | 0x80 && !(*status != 0 && *got == UNCONNECTED_SEND | 0x80) {
        return Err(bad("reply to another service"));
    }
    let data = rest
        .get(usize::from(*extra) * 2..)
        .ok_or_else(|| bad("short CIP status"))?;
    Ok((*status, data))
}

/// Parses the answer to [`read_message`] of `n` tags: per tag, the type and data, or the status.
pub(crate) fn parse_read(data: &[u8], n: usize) -> Result<Vec<Result<&[u8], u8>>, FrameError> {
    let reply = cip_reply(data)?;
    let one = |r| -> Result<Result<&[u8], u8>, FrameError> {
        let (status, data) = service_reply(r, READ_TAG)?;
        Ok(if status == 0 { Ok(data) } else { Err(status) })
    };
    if n == 1 {
        return Ok(vec![one(reply)?]);
    }
    let (status, body) = service_reply(reply, MULTIPLE_SERVICE)?;
    // 0x1E: some of the embedded services failed; each reply carries its own status.
    if status != 0 && status != 0x1E {
        return Err(FrameError::Status(status));
    }
    let (count, offsets) = body
        .split_first_chunk::<2>()
        .ok_or_else(|| bad("short service packet"))?;
    if usize::from(u16::from_le_bytes(*count)) != n || offsets.len() < 2 * n {
        return Err(bad("wrong number of replies"));
    }
    let at = |i: usize| usize::from(u16::from_le_bytes([offsets[2 * i], offsets[2 * i + 1]]));
    (0..n)
        .map(|i| {
            let end = if i + 1 < n { at(i + 1) } else { body.len() };
            one(body
                .get(at(i)..end)
                .ok_or_else(|| bad("reply offset out of range"))?)
        })
        .collect()
}

/// Asks for the symbols from instance `start` on, of the controller or of one program
/// (`Program:Name`): attributes 1 (name) and 2 (type).
pub(crate) fn list_symbols(program: Option<&[u8]>, start: u32) -> Vec<u8> {
    let mut path = program.map(<[u8]>::to_vec).unwrap_or_default();
    path.extend([0x20, 0x6B, 0x25, 0x00]);
    path.extend(u16::try_from(start).unwrap_or(u16::MAX).to_le_bytes());
    let mut m = vec![LIST_SYMBOLS, u8::try_from(path.len() / 2).unwrap_or(0)];
    m.extend(path);
    m.extend([2, 0, 1, 0, 2, 0]);
    m
}

/// One entry of the symbol list.
pub(crate) struct Listed {
    pub(crate) instance: u32,
    pub(crate) name: String,
    pub(crate) kind: u16,
}

/// The symbols of one answer, and `true` if there are more (status 6).
pub(crate) fn parse_symbols(data: &[u8]) -> Result<(Vec<Listed>, bool), FrameError> {
    let (status, mut rest) = service_reply(cip_reply(data)?, LIST_SYMBOLS)?;
    if status != 0 && status != 6 {
        return Err(FrameError::Status(status));
    }
    let mut out = Vec::new();
    while !rest.is_empty() {
        let (head, tail) = rest
            .split_first_chunk::<6>()
            .ok_or_else(|| bad("short symbol"))?;
        let instance = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
        let len = usize::from(u16::from_le_bytes([head[4], head[5]]));
        let name = tail.get(..len).ok_or_else(|| bad("short symbol name"))?;
        let kind = tail
            .get(len..len + 2)
            .ok_or_else(|| bad("short symbol type"))?;
        out.push(Listed {
            instance,
            name: String::from_utf8_lossy(name).into_owned(),
            kind: u16::from_le_bytes([kind[0], kind[1]]),
        });
        rest = &tail[len + 2..];
    }
    Ok((out, status == 6))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_routed_read_has_the_documented_layout() {
        let path = [0x91, 1, b'A', 0];
        let m = read_message(&[&path]);
        assert_eq!(m, [0x4C, 2, 0x91, 1, b'A', 0, 1, 0]);
        let d = send_rr_data(&m, Some(3));
        assert_eq!(&d[16..24], [0x52, 2, 0x20, 0x06, 0x24, 0x01, 0x0A, 0xC8]);
        assert_eq!(&d[d.len() - 4..], [1, 0, 1, 3]);
        assert_eq!(send_rr_data(&m, None)[16], 0x4C);
    }

    #[test]
    fn replies_are_checked() {
        let wrap = |cip: &[u8]| {
            let mut d = vec![0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0xB2, 0];
            d.extend((cip.len() as u16).to_le_bytes());
            d.extend(cip);
            d
        };
        let ok = wrap(&[0xCC, 0, 0, 0, 0xC3, 0, 5, 0]);
        assert_eq!(parse_read(&ok, 1), Ok(vec![Ok(&[0xC3, 0, 5, 0][..])]));
        let missing = wrap(&[0xCC, 0, 4, 1, 0, 0]);
        assert_eq!(parse_read(&missing, 1), Ok(vec![Err(4)]));
        assert!(parse_read(&wrap(&[0xCD, 0, 0, 0]), 1).is_err());
        assert!(parse_read(&wrap(&[0x8A, 0, 0, 0, 9, 0]), 2).is_err());
        assert!(header(&[0; HEADER], SEND_RR_DATA, 1).is_err());
    }

    proptest! {
        #[test]
        fn random_bytes_never_panic(
            data in proptest::collection::vec(any::<u8>(), 0..96),
            head in proptest::collection::vec(any::<u8>(), HEADER),
            n in 1usize..8,
        ) {
            let _ = parse_read(&data, n);
            let mut h = [0u8; HEADER];
            h.copy_from_slice(&head);
            let _ = header(&h, SEND_RR_DATA, 0);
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
            let _ = parse_identity(&bytes);
            let mut answer = vec![1, 0, 0x0C, 0];
            answer.extend(&bytes);
            let _ = parse_identity(&answer);
        }
    }
}
