//! Helpers shared by the unit tests.

use heptgon_core::epoch::{Epoch, Seq};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::names::Segment;
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::sample::{Sample, SampleParts, SourceRef};
use heptgon_core::time::UtcTime;
use heptgon_core::value::Value;

/// The time of every test sample, in nanoseconds since the Unix epoch.
pub(crate) const EDGE_NANOS: i128 = 1_700_000_000_123_456_789;

/// A point `asset/point` under a one level hierarchy.
pub(crate) fn point_at(asset: &str, point: &str) -> PointId {
    let h = Hierarchy::new(&[Level::Asset]).unwrap_or_else(|_| unreachable!("hierarchy"));
    let asset = AssetPath::parse(&h, asset).unwrap_or_else(|_| unreachable!("asset"));
    let p = PointPath::parse(point).unwrap_or_else(|_| unreachable!("point"));
    PointId::new(asset, p)
}

/// A sample for `asset/point`.
pub(crate) fn sample_at(
    asset: &str,
    point: &str,
    value: Option<Value>,
    quality: Quality,
    seq: u64,
) -> Sample {
    Sample::new(SampleParts {
        point: point_at(asset, point),
        value,
        quality,
        quality_reason: (quality != Quality::Good).then_some(QualityReason::CommFailure),
        source_ts: None,
        edge_ts: UtcTime::from_unix_nanos(EDGE_NANOS).unwrap_or_else(|_| unreachable!("time")),
        seq: Seq::new(seq).unwrap_or_else(|| unreachable!("seq")),
        epoch: Epoch::from_u64(1),
        source: SourceRef {
            connection: Segment::new("c").unwrap_or_else(|_| unreachable!("segment")),
            address: "a".into(),
        },
    })
    .unwrap_or_else(|_| unreachable!("sample"))
}

/// A sample for `press/speed`.
pub(crate) fn sample(value: Option<Value>, quality: Quality) -> Sample {
    sample_at("press", "speed", value, quality, 1)
}
