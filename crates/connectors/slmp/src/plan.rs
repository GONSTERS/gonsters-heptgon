//! Groups point reads into batch reads: one contiguous range of one device each.

use crate::address::Target;
use crate::frame::{MAX_BITS, MAX_WORDS, Request};

/// Unused device points that may be read to join two targets.
const WORD_GAP: u32 = 8;
const BIT_GAP: u32 = 32;

/// A point inside a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Member {
    /// Index into the points of this read.
    pub(crate) index: usize,
    pub(crate) target: Target,
}

/// One batch read and the points it serves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Block {
    pub(crate) request: Request,
    pub(crate) members: Vec<Member>,
}

/// The batch read for one target alone.
pub(crate) fn single(t: &Target) -> Request {
    Request {
        code: t.device.code,
        bit: t.device.bit,
        head: t.head,
        points: t.len,
    }
}

/// Merges targets into as few batch reads as the gap and size limits allow.
pub(crate) fn blocks(targets: &[(usize, Target)]) -> Vec<Block> {
    let mut sorted: Vec<&(usize, Target)> = targets.iter().collect();
    sorted.sort_by_key(|(_, t)| (t.device, t.head));
    let mut out: Vec<Block> = Vec::new();
    for (index, t) in sorted {
        let member = Member {
            index: *index,
            target: *t,
        };
        let (gap, max) = if t.device.bit {
            (BIT_GAP, MAX_BITS)
        } else {
            (WORD_GAP, MAX_WORDS)
        };
        if let Some(b) = out.last_mut() {
            let r = &mut b.request;
            let end = r.head + u32::from(r.points);
            let new_len = end.max(t.head + u32::from(t.len)) - r.head;
            if r.code == t.device.code && t.head <= end + gap && new_len <= u32::from(max) {
                r.points = u16::try_from(new_len).unwrap_or(max);
                b.members.push(member);
                continue;
            }
        }
        out.push(Block {
            request: single(t),
            members: vec![member],
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::{XyRadix, parse};
    use heptgon_core::value::DataType;

    fn t(a: &str, ty: DataType) -> Target {
        parse(a, &ty, XyRadix::Hex).unwrap_or_else(|e| unreachable!("{a}: {e}"))
    }

    #[test]
    fn neighbours_merge_and_devices_stay_apart() {
        let targets = vec![
            (0, t("D0", DataType::Float32)),
            (1, t("D6", DataType::Int16)),
            (2, t("D100", DataType::Int16)),
            (3, t("M0", DataType::Bool)),
            (4, t("W0", DataType::Int16)),
        ];
        let b = blocks(&targets);
        let shape: Vec<_> = b
            .iter()
            .map(|b| (b.request.code, b.request.head, b.request.points))
            .collect();
        assert_eq!(
            shape,
            [(0x90, 0, 1), (0xA8, 0, 7), (0xA8, 100, 1), (0xB4, 0, 1)]
        );
    }

    #[test]
    fn a_block_never_exceeds_the_protocol_limit() {
        let targets: Vec<_> = (0..600)
            .map(|i| (i, t(&format!("D{}", i * 4), DataType::Float32)))
            .collect();
        let b = blocks(&targets);
        assert!(b.len() > 1);
        for b in &b {
            assert!(b.request.points <= MAX_WORDS);
            for m in &b.members {
                let end = m.target.head + u32::from(m.target.len);
                assert!(end <= b.request.head + u32::from(b.request.points));
            }
        }
    }
}
