//! The canonical sample (FR-D02, FR-D03, FR-C05).
//!
//! Every connector read becomes a [`Sample`]. Its invariants are checked when it is built, so the
//! sinks never see an inconsistent one: a `bad` sample has no value, a `good` sample has one and
//! no reason, and a non-finite float is never `good`.

use thiserror::Error;

use crate::epoch::{Epoch, Seq};
use crate::hierarchy::PointId;
use crate::names::Segment;
use crate::quality::{Quality, QualityReason, TimestampSource};
use crate::time::UtcTime;
use crate::value::Value;

/// Where a sample came from: provenance (FR-D02).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRef {
    /// The connection that produced the sample.
    pub connection: Segment,
    /// The source address as configured (for example `DB10.DBD4`). Never published unless the
    /// sink option `include_source_mapping` is on (ADR-0005).
    pub address: String,
}

/// Everything needed to build a [`Sample`].
#[derive(Debug, Clone)]
pub struct SampleParts {
    /// The point.
    pub point: PointId,
    /// The value, if there is one.
    pub value: Option<Value>,
    /// How far the value can be trusted.
    pub quality: Quality,
    /// Why the quality is not `good`.
    pub quality_reason: Option<QualityReason>,
    /// The time the source gave, if any.
    pub source_ts: Option<UtcTime>,
    /// The time Heptgon received the value.
    pub edge_ts: UtcTime,
    /// The per-point sequence number.
    pub seq: Seq,
    /// The daemon epoch the sequence number belongs to.
    pub epoch: Epoch,
    /// Provenance.
    pub source: SourceRef,
}

/// Why a sample was rejected.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SampleError {
    /// A `good` sample has no value.
    #[error("a good sample must carry a value")]
    GoodWithoutValue,
    /// A `good` sample has a quality reason.
    #[error("a good sample must not carry a quality reason")]
    GoodWithReason,
    /// A `bad` sample has a value. FR-C05: no fabricated data.
    #[error("a bad sample must not carry a value")]
    BadWithValue,
    /// A sample that is not `good` has no reason.
    #[error("a {quality} sample must carry a quality reason")]
    MissingReason {
        /// The quality that needs a reason.
        quality: Quality,
    },
    /// A float value is NaN or infinite but the sample is `good`.
    #[error("a non-finite number must be 'uncertain' with reason 'non_finite', not 'good'")]
    NonFiniteGood,
}

/// One reading of one point.
#[derive(Debug, Clone)]
pub struct Sample {
    parts: SampleParts,
}

impl Sample {
    /// Builds a sample after checking its invariants.
    ///
    /// # Errors
    /// Returns a [`SampleError`] if quality, value and reason do not fit together.
    pub fn new(parts: SampleParts) -> Result<Self, SampleError> {
        match parts.quality {
            Quality::Good => {
                let Some(value) = parts.value.as_ref() else {
                    return Err(SampleError::GoodWithoutValue);
                };
                if parts.quality_reason.is_some() {
                    return Err(SampleError::GoodWithReason);
                }
                if value.has_non_finite() {
                    return Err(SampleError::NonFiniteGood);
                }
            }
            Quality::Uncertain => {
                if parts.quality_reason.is_none() {
                    return Err(SampleError::MissingReason {
                        quality: Quality::Uncertain,
                    });
                }
            }
            Quality::Bad => {
                if parts.value.is_some() {
                    return Err(SampleError::BadWithValue);
                }
                if parts.quality_reason.is_none() {
                    return Err(SampleError::MissingReason {
                        quality: Quality::Bad,
                    });
                }
            }
        }
        Ok(Self { parts })
    }

    /// The point.
    #[must_use]
    pub fn point(&self) -> &PointId {
        &self.parts.point
    }

    /// The value. `None` for a `bad` sample.
    #[must_use]
    pub fn value(&self) -> Option<&Value> {
        self.parts.value.as_ref()
    }

    /// The quality.
    #[must_use]
    pub fn quality(&self) -> Quality {
        self.parts.quality
    }

    /// Why the quality is not `good`.
    #[must_use]
    pub fn quality_reason(&self) -> Option<QualityReason> {
        self.parts.quality_reason
    }

    /// The time the source supplied, if any.
    #[must_use]
    pub fn source_ts(&self) -> Option<UtcTime> {
        self.parts.source_ts
    }

    /// The time Heptgon received the value.
    #[must_use]
    pub fn edge_ts(&self) -> UtcTime {
        self.parts.edge_ts
    }

    /// The sample time: the source time if there is one, otherwise the edge time (FR-D03).
    #[must_use]
    pub fn ts(&self) -> UtcTime {
        self.parts.source_ts.unwrap_or(self.parts.edge_ts)
    }

    /// Which clock [`Self::ts`] comes from.
    #[must_use]
    pub fn ts_source(&self) -> TimestampSource {
        if self.parts.source_ts.is_some() {
            TimestampSource::Source
        } else {
            TimestampSource::Edge
        }
    }

    /// The per-point sequence number.
    #[must_use]
    pub fn seq(&self) -> Seq {
        self.parts.seq
    }

    /// The daemon epoch of the sequence number.
    #[must_use]
    pub fn epoch(&self) -> Epoch {
        self.parts.epoch
    }

    /// Provenance.
    #[must_use]
    pub fn source(&self) -> &SourceRef {
        &self.parts.source
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hierarchy::{AssetPath, Hierarchy, Level, PointPath};
    use crate::value::{ArrayValue, DataType};

    fn parts(quality: Quality, value: Option<Value>, reason: Option<QualityReason>) -> SampleParts {
        let h = Hierarchy::new(&[Level::Asset]).unwrap();
        SampleParts {
            point: PointId::new(
                AssetPath::parse(&h, "plc01").unwrap(),
                PointPath::parse("counter/parts").unwrap(),
            ),
            value,
            quality,
            quality_reason: reason,
            source_ts: None,
            edge_ts: UtcTime::parse_rfc3339("2026-12-12T08:10:01.140Z").unwrap(),
            seq: Seq::new(1).unwrap(),
            epoch: Epoch::from_u64(1),
            source: SourceRef {
                connection: Segment::new("plc01").unwrap(),
                address: "DB10.DBD4".to_owned(),
            },
        }
    }

    #[test]
    fn a_good_sample_has_a_value_and_no_reason() {
        let s = Sample::new(parts(Quality::Good, Some(Value::I32(5)), None)).unwrap();
        assert_eq!(s.quality(), Quality::Good);
        assert_eq!(s.value(), Some(&Value::I32(5)));
        assert_eq!(s.quality_reason(), None);
        assert_eq!(s.seq().get(), 1);
    }

    #[test]
    fn good_samples_are_checked() {
        assert_eq!(
            Sample::new(parts(Quality::Good, None, None)).unwrap_err(),
            SampleError::GoodWithoutValue
        );
        assert_eq!(
            Sample::new(parts(
                Quality::Good,
                Some(Value::I32(1)),
                Some(QualityReason::Unknown)
            ))
            .unwrap_err(),
            SampleError::GoodWithReason
        );
    }

    #[test]
    fn bad_samples_never_carry_a_value() {
        let ok = Sample::new(parts(Quality::Bad, None, Some(QualityReason::CommFailure))).unwrap();
        assert!(ok.value().is_none());
        assert_eq!(ok.quality_reason(), Some(QualityReason::CommFailure));
        assert_eq!(
            Sample::new(parts(
                Quality::Bad,
                Some(Value::I32(1)),
                Some(QualityReason::Stale)
            ))
            .unwrap_err(),
            SampleError::BadWithValue
        );
        assert_eq!(
            Sample::new(parts(Quality::Bad, None, None)).unwrap_err(),
            SampleError::MissingReason {
                quality: Quality::Bad
            }
        );
    }

    #[test]
    fn uncertain_needs_a_reason_and_may_keep_the_last_value() {
        assert!(
            Sample::new(parts(
                Quality::Uncertain,
                Some(Value::I32(1)),
                Some(QualityReason::Stale)
            ))
            .is_ok()
        );
        assert!(
            Sample::new(parts(
                Quality::Uncertain,
                None,
                Some(QualityReason::Unknown)
            ))
            .is_ok()
        );
        assert_eq!(
            Sample::new(parts(Quality::Uncertain, Some(Value::I32(1)), None)).unwrap_err(),
            SampleError::MissingReason {
                quality: Quality::Uncertain
            }
        );
    }

    #[test]
    fn non_finite_numbers_cannot_be_good() {
        for v in [Value::F64(f64::NAN), Value::F32(f32::INFINITY)] {
            assert_eq!(
                Sample::new(parts(Quality::Good, Some(v.clone()), None)).unwrap_err(),
                SampleError::NonFiniteGood
            );
            assert!(
                Sample::new(parts(
                    Quality::Uncertain,
                    Some(v),
                    Some(QualityReason::NonFinite)
                ))
                .is_ok()
            );
        }
        let arr = Value::Array(
            ArrayValue::new(DataType::Float64, vec![Value::F64(f64::NEG_INFINITY)]).unwrap(),
        );
        assert_eq!(
            Sample::new(parts(Quality::Good, Some(arr), None)).unwrap_err(),
            SampleError::NonFiniteGood
        );
    }

    #[test]
    fn ts_prefers_the_source_time_and_says_which_one_it_used() {
        let mut p = parts(Quality::Good, Some(Value::Bool(true)), None);
        let edge = p.edge_ts;
        let s = Sample::new(p.clone()).unwrap();
        assert_eq!((s.ts(), s.ts_source()), (edge, TimestampSource::Edge));

        let src = UtcTime::parse_rfc3339("2026-12-12T08:10:01.123Z").unwrap();
        p.source_ts = Some(src);
        let s = Sample::new(p).unwrap();
        assert_eq!((s.ts(), s.ts_source()), (src, TimestampSource::Source));
        assert_eq!(s.edge_ts(), edge);
    }
}
