//! Groups point reads into byte blocks and blocks into requests that fit the PDU.
//!
//! A read answer is `14` bytes of header plus, per item, `4` bytes of item header, the data and
//! one pad byte for odd lengths. The request is `12` bytes plus `12` per item. A request carries
//! at most 20 items (the S7 limit). Neighbouring points within [`MAX_GAP`] bytes share one block.

use crate::address::{Area, Target};
use crate::frame::Item;

/// Unused bytes that may be read to join two points.
pub(crate) const MAX_GAP: u32 = 4;
/// Most items in one request.
pub(crate) const MAX_ITEMS: usize = 20;
/// Bytes of an answer that are not item data, and per item.
const ANSWER_HEAD: usize = 14;
const ITEM_HEAD: usize = 4;

/// The longest block a PDU of this size can carry.
pub(crate) fn max_block(pdu: usize) -> usize {
    pdu.saturating_sub(ANSWER_HEAD + ITEM_HEAD)
}

/// A point inside a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Member {
    /// Index into the points of this read.
    pub(crate) index: usize,
    /// Byte offset inside the block.
    pub(crate) offset: usize,
}

/// One contiguous byte range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Block {
    pub(crate) area: Area,
    pub(crate) start: u32,
    pub(crate) len: u16,
    pub(crate) members: Vec<Member>,
}

impl Block {
    pub(crate) fn item(&self) -> Item {
        Item {
            area: self.area,
            byte: self.start,
            len: self.len,
        }
    }
}

fn span(t: &Target) -> u32 {
    u32::from(t.len)
}

/// Merges targets into blocks of at most `max_len` bytes. A target longer than `max_len` gets
/// its own block (the caller refuses such points when the PDU size is known).
pub(crate) fn blocks(targets: &[(usize, Target)], max_len: usize) -> Vec<Block> {
    let mut sorted: Vec<&(usize, Target)> = targets.iter().collect();
    sorted.sort_by_key(|(_, t)| (t.area, t.byte));
    let mut out: Vec<Block> = Vec::new();
    for (index, t) in sorted {
        let end = t.byte + span(t);
        if let Some(b) = out.last_mut() {
            let b_end = b.start + u32::from(b.len);
            let new_end = b_end.max(end);
            if b.area == t.area
                && t.byte <= b_end + MAX_GAP
                && usize::try_from(new_end - b.start).is_ok_and(|n| n <= max_len)
            {
                b.len = u16::try_from(new_end - b.start).unwrap_or(u16::MAX);
                b.members.push(Member {
                    index: *index,
                    offset: usize::try_from(t.byte - b.start).unwrap_or(0),
                });
                continue;
            }
        }
        out.push(Block {
            area: t.area,
            start: t.byte,
            len: t.len,
            members: vec![Member {
                index: *index,
                offset: 0,
            }],
        });
    }
    out
}

/// Splits blocks (by index) into requests that fit `pdu` bytes both ways.
pub(crate) fn requests(blocks: &[Block], pdu: usize) -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = Vec::new();
    let (mut request, mut answer) = (12usize, ANSWER_HEAD);
    for (i, b) in blocks.iter().enumerate() {
        let need = ITEM_HEAD + usize::from(b.len) + usize::from(b.len % 2);
        let full = out
            .last()
            .is_none_or(|r| r.len() >= MAX_ITEMS || request + 12 > pdu || answer + need > pdu);
        if full {
            out.push(Vec::new());
            (request, answer) = (12, ANSWER_HEAD);
        }
        request += 12;
        answer += need;
        if let Some(r) = out.last_mut() {
            r.push(i);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::Kind;

    fn t(area: Area, byte: u32, len: u16) -> Target {
        Target {
            area,
            byte,
            bit: 0,
            len,
            kind: Kind::U8,
        }
    }

    #[test]
    fn neighbours_merge_and_far_points_do_not() {
        let db = Area::Db(1);
        let targets = vec![
            (0, t(db, 0, 4)),
            (1, t(db, 6, 2)),
            (2, t(db, 100, 2)),
            (3, t(Area::M, 0, 2)),
        ];
        let b = blocks(&targets, 222);
        assert_eq!(b.len(), 3);
        assert_eq!((b[0].start, b[0].len, b[0].members.len()), (0, 8, 2));
        assert_eq!(b[0].members[1].offset, 6);
        assert_eq!((b[1].start, b[1].len), (100, 2));
        assert_eq!(b[2].area, Area::M);
    }

    #[test]
    fn a_block_never_exceeds_the_limit_and_keeps_points_whole() {
        let db = Area::Db(1);
        let targets: Vec<_> = (0..40).map(|i| (i, t(db, i as u32 * 4, 4))).collect();
        for b in blocks(&targets, 50) {
            assert!(b.len <= 50);
            for m in &b.members {
                assert!(m.offset + 4 <= usize::from(b.len));
            }
        }
    }

    #[test]
    fn requests_fit_the_pdu_and_the_item_limit() {
        let db = Area::Db(1);
        let targets: Vec<_> = (0..60).map(|i| (i, t(db, i as u32 * 100, 10))).collect();
        let b = blocks(&targets, 222);
        let r = requests(&b, 240);
        assert!(r.iter().all(|x| x.len() <= MAX_ITEMS));
        for req in &r {
            let answer = 14
                + req
                    .iter()
                    .map(|i| 4 + usize::from(b[*i].len))
                    .sum::<usize>();
            assert!(answer <= 240, "{answer}");
            assert!(12 + 12 * req.len() <= 240);
        }
        assert_eq!(r.iter().map(Vec::len).sum::<usize>(), b.len());
    }
}
