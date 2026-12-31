//! KNXnet/IP frames and the cEMI telegrams inside them.
//!
//! **This is everything the connector can send**: open, check and close a tunnel, ask for a
//! description, acknowledge, and ask the bus for a value. There is no frame that writes one.

use heptgon_connector_sdk::Identity;

pub(crate) const CONNECT_RESPONSE: u16 = 0x0206;
pub(crate) const STATE_RESPONSE: u16 = 0x0208;
pub(crate) const DISCONNECT_REQUEST: u16 = 0x0209;
pub(crate) const DISCONNECT_RESPONSE: u16 = 0x020A;
pub(crate) const DESCRIPTION_RESPONSE: u16 = 0x0204;
pub(crate) const TUNNEL_REQUEST: u16 = 0x0420;
pub(crate) const TUNNEL_ACK: u16 = 0x0421;

/// "Answer where this came from", which also works behind NAT.
const ROUTE_BACK: [u8; 8] = [8, 1, 0, 0, 0, 0, 0, 0];

fn packet(service: u16, body: &[u8]) -> Vec<u8> {
    let mut p = vec![0x06, 0x10];
    p.extend(service.to_be_bytes());
    // Our bodies are a few bytes long.
    p.extend((6 + body.len() as u16).to_be_bytes());
    p.extend_from_slice(body);
    p
}

/// The service and body of one datagram.
pub(crate) fn unpack(data: &[u8]) -> Option<(u16, &[u8])> {
    let [0x06, 0x10, s0, s1, l0, l1, ..] = *data else {
        return None;
    };
    let body = data.get(6..usize::from(u16::from_be_bytes([l0, l1])))?;
    Some((u16::from_be_bytes([s0, s1]), body))
}

pub(crate) fn connect_request() -> Vec<u8> {
    let mut body = [ROUTE_BACK, ROUTE_BACK].concat();
    // A tunnel on the link layer.
    body.extend([4, 4, 2, 0]);
    packet(0x0205, &body)
}

pub(crate) fn state_request(channel: u8) -> Vec<u8> {
    packet(0x0207, &[&[channel, 0][..], &ROUTE_BACK].concat())
}

pub(crate) fn disconnect_request(channel: u8) -> Vec<u8> {
    packet(
        DISCONNECT_REQUEST,
        &[&[channel, 0][..], &ROUTE_BACK].concat(),
    )
}

pub(crate) fn disconnect_response(channel: u8) -> Vec<u8> {
    packet(DISCONNECT_RESPONSE, &[channel, 0])
}

pub(crate) fn description_request() -> Vec<u8> {
    packet(0x0203, &ROUTE_BACK)
}

pub(crate) fn tunnel_ack(channel: u8, seq: u8) -> Vec<u8> {
    packet(TUNNEL_ACK, &[4, channel, seq, 0])
}

/// A `GroupValueRead`: a question to the bus.
pub(crate) fn group_read(channel: u8, seq: u8, group: u16) -> Vec<u8> {
    let [hi, lo] = group.to_be_bytes();
    let body = [
        4, channel, seq, 0, 0x11, 0, 0xBC, 0xE0, 0, 0, hi, lo, 1, 0, 0,
    ];
    packet(TUNNEL_REQUEST, &body)
}

/// The value part of a telegram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Payload {
    /// Up to six bits, inside the command.
    Short(u8),
    /// Whole bytes.
    Long(Vec<u8>),
}

/// The group and value of a received `L_Data.ind` that writes or answers one. `None` for every
/// other telegram.
pub(crate) fn group_value(cemi: &[u8]) -> Option<(u16, Payload)> {
    let [0x29, extra, rest @ ..] = cemi else {
        return None;
    };
    let [_, ctrl2, _, _, d0, d1, length, tpdu @ ..] = rest.get(usize::from(*extra)..)? else {
        return None;
    };
    let [first, second, data @ ..] = tpdu else {
        return None;
    };
    // To a group, unnumbered data.
    if ctrl2 & 0x80 == 0 || first & 0xC0 != 0 {
        return None;
    }
    let command = u16::from_be_bytes([first & 0x03, *second]) & 0x03C0;
    // GroupValueResponse or GroupValueWrite.
    if command != 0x0040 && command != 0x0080 {
        return None;
    }
    let payload = if *length == 1 {
        Payload::Short(second & 0x3F)
    } else {
        Payload::Long(data.get(..usize::from(*length).checked_sub(1)?)?.to_vec())
    };
    Some((u16::from_be_bytes([*d0, *d1]), payload))
}

/// The device information block of a description response.
pub(crate) fn identity(body: &[u8]) -> Option<Identity> {
    let block = body.get(..54).filter(|b| b[0] == 54 && b[1] == 0x01)?;
    let serial = &block[8..14];
    let name = &block[24..54];
    let name = name.split(|b| *b == 0).next().unwrap_or_default();
    Some(Identity {
        // ISO 8859-1, like every text in KNX.
        name: Identity::text(
            name.iter()
                .map(|b| char::from(*b))
                .collect::<String>()
                .as_bytes(),
        ),
        serial: Some(serial.iter().map(|b| format!("{b:02X}")).collect()),
        ..Identity::default()
    })
}
