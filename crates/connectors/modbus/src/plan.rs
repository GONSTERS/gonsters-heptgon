//! The block planner: merges neighbouring points into as few read requests as the device allows.
//!
//! Rules: one block never mixes areas; a block holds at most `max_count` units; two points join a
//! block when the gap between them is at most `max_gap` units (the unused units are read and
//! thrown away). Every point lies completely inside one block. If a block fails, the connector
//! reads its members one by one (see `ModbusConnector::read`), so one bad point does not make
//! its neighbours bad.

use crate::address::{Area, Target};

/// A point inside a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Member {
    /// Index into the points of the call.
    pub(crate) index: usize,
    /// Offset of the point's first unit from the block start.
    pub(crate) offset: u16,
    pub(crate) width: u16,
}

/// One read request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Block {
    pub(crate) area: Area,
    pub(crate) start: u16,
    pub(crate) count: u16,
    pub(crate) members: Vec<Member>,
}

/// Limits of the device and the user's gap tolerance.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub(crate) max_registers: u16,
    pub(crate) max_coils: u16,
    pub(crate) max_gap: u16,
}

/// Plans the blocks for `targets` (`index` is the caller's index of each target).
pub(crate) fn plan(targets: &[(usize, Target)], limits: Limits) -> Vec<Block> {
    let mut order: Vec<&(usize, Target)> = targets.iter().collect();
    order.sort_by_key(|(i, t)| (t.area, t.start, *i));
    let mut blocks: Vec<Block> = Vec::new();
    for (index, t) in order {
        let max = if t.area.is_bit() {
            limits.max_coils
        } else {
            limits.max_registers
        };
        let end = u32::from(t.start) + u32::from(t.width);
        if let Some(b) = blocks.last_mut()
            && b.area == t.area
        {
            let b_end = u32::from(b.start) + u32::from(b.count);
            let new_end = b_end.max(end);
            if u32::from(t.start) <= b_end + u32::from(limits.max_gap)
                && new_end - u32::from(b.start) <= u32::from(max)
            {
                b.count = u16::try_from(new_end - u32::from(b.start)).unwrap_or(max);
                b.members.push(Member {
                    index: *index,
                    offset: t.start - b.start,
                    width: t.width,
                });
                continue;
            }
        }
        blocks.push(Block {
            area: t.area,
            start: t.start,
            count: t.width,
            members: vec![Member {
                index: *index,
                offset: 0,
                width: t.width,
            }],
        });
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::Shape;
    use heptgon_core::value::DataType;
    use proptest::prelude::*;

    fn t(area: Area, start: u16, width: u16) -> Target {
        Target {
            area,
            start,
            width,
            shape: Shape::Number(DataType::UInt16),
        }
    }

    const L: Limits = Limits {
        max_registers: 125,
        max_coils: 2000,
        max_gap: 0,
    };

    #[test]
    fn neighbours_merge_and_gaps_split() {
        let b = plan(
            &[
                (0, t(Area::Holding, 0, 2)),
                (1, t(Area::Holding, 2, 1)),
                (2, t(Area::Holding, 4, 1)),
            ],
            L,
        );
        assert_eq!(b.len(), 2);
        assert_eq!((b[0].start, b[0].count, b[0].members.len()), (0, 3, 2));
        let b = plan(
            &[(0, t(Area::Holding, 0, 2)), (1, t(Area::Holding, 4, 1))],
            Limits { max_gap: 2, ..L },
        );
        assert_eq!((b.len(), b[0].count), (1, 5));
    }

    #[test]
    fn areas_never_mix_and_limit_splits() {
        let b = plan(&[(0, t(Area::Holding, 0, 1)), (1, t(Area::Input, 1, 1))], L);
        assert_eq!(b.len(), 2);
        let pts: Vec<_> = (0..200)
            .map(|i| (i as usize, t(Area::Holding, i, 1)))
            .collect();
        let b = plan(&pts, L);
        assert_eq!(b.iter().map(|b| b.count).collect::<Vec<_>>(), vec![125, 75]);
    }

    #[test]
    fn overlapping_points_share_registers() {
        let b = plan(
            &[(0, t(Area::Holding, 10, 2)), (1, t(Area::Holding, 11, 2))],
            L,
        );
        assert_eq!((b.len(), b[0].start, b[0].count), (1, 10, 3));
    }

    proptest! {
        // The merged plan reads exactly the requested points: every point sits fully inside one
        // block, no block exceeds the limit, and every requested point appears once.
        #[test]
        fn plan_covers_every_point_once(
            pts in proptest::collection::vec((0u8..4, 0u16..400, 1u16..5), 0..60),
            gap in 0u16..10,
            max in 5u16..126,
        ) {
            let areas = [Area::Coil, Area::Discrete, Area::Holding, Area::Input];
            let targets: Vec<(usize, Target)> = pts.iter().enumerate()
                .map(|(i, (a, s, w))| (i, t(areas[*a as usize], *s, if areas[*a as usize].is_bit() { 1 } else { *w }))).collect();
            let limits = Limits { max_registers: max, max_coils: max, max_gap: gap };
            let blocks = plan(&targets, limits);
            let mut seen = vec![0u32; targets.len()];
            for b in &blocks {
                prop_assert!(b.count <= max.max(b.members.iter().map(|m| m.width).max().unwrap_or(0)));
                for m in &b.members {
                    seen[m.index] += 1;
                    let (_, tg) = &targets[m.index];
                    prop_assert_eq!(tg.area, b.area);
                    prop_assert_eq!(tg.start, b.start + m.offset);
                    prop_assert!(m.offset + m.width <= b.count);
                }
            }
            prop_assert!(seen.iter().all(|n| *n == 1));
        }
    }
}
