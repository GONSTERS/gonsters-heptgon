//! What the JSON sink stores in its queue (ADR-0010).
//!
//! The queue belongs to this sink alone (FR-S06), so a record holds what the sink needs and
//! nothing more: the data topic, the payload as it is published for a live sample, and the
//! `ep` and `seq` that identify the sample (ADR-0007). Whether the message is a replay, and so
//! whether it is retained, is decided when it is sent, because the same record can be live on
//! one attempt and a replay on the next.
//!
//! ```text
//! version u8 | ep u64 | seq u64 | topic_len u16 | topic | payload
//! ```
//!
//! Version 2 is an event, such as an alarm: the same layout with `seq` 0, never retained.
//! all big-endian. The payload is the compact JSON of ADR-0005 ending in `"replay":false}`.

use heptgon_core::sample::Sample;
use heptgon_core::topic::Namespace;

use crate::encode::{EncodeError, Options, data_message};
use crate::message::Message;

const VERSION: u8 = 1;
const VERSION_EVENT: u8 = 2;
const LIVE_TAIL: &[u8] = br#","replay":false}"#;
const REPLAY_TAIL: &[u8] = br#","replay":true}"#;

/// A decoded queue record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record<'a> {
    /// The data topic.
    pub topic: &'a str,
    /// The payload with `"replay":false`.
    pub live_payload: &'a [u8],
    /// The daemon epoch of the sample.
    pub ep: u64,
    /// The per-point sequence number.
    pub seq: u64,
    /// An event: never retained, and no state of a point.
    pub event: bool,
}

/// Encode a sample for the queue.
///
/// # Errors
/// Returns an error if the topic cannot be built.
pub fn encode(ns: &Namespace, sample: &Sample, options: &Options) -> Result<Vec<u8>, EncodeError> {
    let m = data_message(ns, sample, false, options)?;
    Ok(layout(
        VERSION,
        sample.epoch().as_u64(),
        sample.seq().get(),
        &m,
    ))
}

/// Encode an event message for the queue. Its payload ends like that of a sample.
#[must_use]
pub fn encode_event(m: &Message, ep: u64) -> Vec<u8> {
    layout(VERSION_EVENT, ep, 0, m)
}

fn layout(version: u8, ep: u64, seq: u64, m: &Message) -> Vec<u8> {
    let topic = m.topic.as_bytes();
    let mut out = Vec::with_capacity(19 + topic.len() + m.payload.len());
    out.push(version);
    out.extend_from_slice(&ep.to_be_bytes());
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&u16::try_from(topic.len()).unwrap_or(u16::MAX).to_be_bytes());
    out.extend_from_slice(topic);
    out.extend_from_slice(&m.payload);
    out
}

/// Decode a record. `None` for anything that is not a version 1 or 2 record.
#[must_use]
pub fn decode(bytes: &[u8]) -> Option<Record<'_>> {
    if bytes.len() < 19 || !matches!(bytes[0], VERSION | VERSION_EVENT) {
        return None;
    }
    let ep = u64::from_be_bytes(bytes[1..9].try_into().ok()?);
    let seq = u64::from_be_bytes(bytes[9..17].try_into().ok()?);
    let topic_len = usize::from(u16::from_be_bytes(bytes[17..19].try_into().ok()?));
    let topic = std::str::from_utf8(bytes.get(19..19 + topic_len)?).ok()?;
    let live_payload = bytes.get(19 + topic_len..)?;
    live_payload.ends_with(LIVE_TAIL).then_some(Record {
        topic,
        live_payload,
        ep,
        seq,
        event: bytes[0] == VERSION_EVENT,
    })
}

/// The payload as it is sent: unchanged for a live sample, with `"replay":true` for a replay.
#[must_use]
pub fn payload(record: &Record<'_>, replay: bool) -> Vec<u8> {
    if !replay {
        return record.live_payload.to_vec();
    }
    let keep = record.live_payload.len() - LIVE_TAIL.len();
    let mut out = Vec::with_capacity(keep + REPLAY_TAIL.len());
    out.extend_from_slice(&record.live_payload[..keep]);
    out.extend_from_slice(REPLAY_TAIL);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(payload: &str) -> Vec<u8> {
        let topic = "e/s/line/asset/data/speed";
        let mut v = vec![VERSION];
        v.extend_from_slice(&7u64.to_be_bytes());
        v.extend_from_slice(&9u64.to_be_bytes());
        v.extend_from_slice(&u16::try_from(topic.len()).unwrap_or(0).to_be_bytes());
        v.extend_from_slice(topic.as_bytes());
        v.extend_from_slice(payload.as_bytes());
        v
    }

    #[test]
    fn decodes_and_flips_the_replay_flag() {
        let bytes = rec(r#"{"v":1,"q":"good","seq":9,"replay":false}"#);
        let r = decode(&bytes).unwrap_or_else(|| unreachable!("valid record"));
        assert_eq!((r.ep, r.seq, r.topic), (7, 9, "e/s/line/asset/data/speed"));
        assert_eq!(payload(&r, false), r.live_payload);
        assert_eq!(
            String::from_utf8(payload(&r, true)).unwrap_or_default(),
            r#"{"v":1,"q":"good","seq":9,"replay":true}"#
        );
    }

    #[test]
    fn an_event_is_marked_and_replays_like_a_sample() {
        let m = Message {
            topic: "e/s/a/event/alarm".into(),
            payload: br#"{"type":"alarm","replay":false}"#.to_vec(),
            retain: false,
            qos: 1,
        };
        let bytes = encode_event(&m, 7);
        let record = decode(&bytes).unwrap();
        assert!(record.event);
        assert_eq!(payload(&record, false), m.payload);
        assert_eq!(payload(&record, true), br#"{"type":"alarm","replay":true}"#);
    }

    #[test]
    fn rejects_anything_else() {
        assert!(decode(&[]).is_none());
        assert!(decode(&[3; 40]).is_none(), "unknown version");
        assert!(decode(&rec("not json")).is_none(), "no replay tail");
        let mut cut = rec(r#"{"replay":false}"#);
        cut.truncate(21);
        assert!(decode(&cut).is_none(), "topic cut short");
    }
}
