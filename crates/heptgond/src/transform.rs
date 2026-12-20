//! Per-point value transforms (FR-D05, FR-D06): scale, bit extraction, deadband, heartbeat
//! and stale detection.
//!
//! The rules:
//! - `scale` and `bit` run on the raw value, before it is converted to the declared type.
//! - A suppressed sample never consumes a `seq` (no false gap): the decision is made before
//!   the sequence number is assigned.
//! - Quality is never improved: a `bad` or `uncertain` reading is not scaled into `good`, and
//!   only `good` readings are suppressed by the deadband. A change of quality always passes.
//! - `heartbeat_s` republishes an unchanged good value; `stale_after_s` publishes
//!   `uncertain/stale` once while the source is silent. Both only run while the connection is
//!   online, because a down source is already reported `bad`.

use std::time::Instant;

use heptgon_config::model::{Deadband, TransformSettings};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::Value;

/// What was last published for a point.
#[derive(Debug, Clone)]
struct Published {
    value: Option<Value>,
    quality: Quality,
    at: Instant,
}

/// Transform state of one point.
#[derive(Debug)]
pub(crate) struct PointTransform {
    cfg: TransformSettings,
    last: Option<Published>,
    last_input: Option<Instant>,
    stale_sent: bool,
}

/// A value to publish without a new reading.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Synthetic {
    pub(crate) value: Option<Value>,
    pub(crate) quality: Quality,
    pub(crate) reason: Option<QualityReason>,
}

impl PointTransform {
    pub(crate) fn new(cfg: TransformSettings) -> Self {
        Self {
            cfg,
            last: None,
            last_input: None,
            stale_sent: false,
        }
    }

    /// `true` if the point has heartbeat or stale handling and needs ticks.
    pub(crate) fn needs_ticks(&self) -> bool {
        self.cfg.heartbeat.is_some() || self.cfg.stale_after.is_some()
    }

    /// Applies `bit` or `scale` to a raw value. Returns the reason if the value cannot be
    /// transformed (then the sample is `bad`).
    pub(crate) fn pre(&self, raw: Value) -> Result<Value, QualityReason> {
        if let Some(bit) = self.cfg.bit {
            let n = raw.as_integer().ok_or(QualityReason::TypeMismatch)?;
            return Ok(Value::Bool((n >> bit) & 1 == 1));
        }
        if let Some(scale) = self.cfg.scale {
            let x = raw.to_f64().ok_or(QualityReason::TypeMismatch)?;
            return Ok(Value::F64(x * scale.factor + scale.offset));
        }
        Ok(raw)
    }

    /// Decides whether a finished reading is published, and remembers it if so. `now` is the
    /// receive time. Call once per reading, after type conversion.
    pub(crate) fn admit(&mut self, value: Option<&Value>, quality: Quality, now: Instant) -> bool {
        self.last_input = Some(now);
        let came_back_from_stale = self.stale_sent;
        self.stale_sent = false;
        let pass = match (&self.last, self.cfg.deadband, value) {
            (Some(last), Some(band), Some(v))
                if quality == Quality::Good
                    && last.quality == Quality::Good
                    && !came_back_from_stale =>
            {
                last.value
                    .as_ref()
                    .and_then(Value::to_f64)
                    .zip(v.to_f64())
                    .is_none_or(|(old, new)| !within(band, old, new))
            }
            _ => true,
        };
        if pass {
            self.last = Some(Published {
                value: value.cloned(),
                quality,
                at: now,
            });
        }
        pass
    }

    /// A heartbeat or stale sample that is due, if any.
    pub(crate) fn tick(&mut self, now: Instant, online: bool) -> Option<Synthetic> {
        if !online {
            return None;
        }
        let last = self.last.as_ref()?;
        if let (Some(after), Some(seen)) = (self.cfg.stale_after, self.last_input)
            && !self.stale_sent
            && now.saturating_duration_since(seen) >= after
        {
            self.stale_sent = true;
            let value = last.value.clone();
            self.last = Some(Published {
                value: value.clone(),
                quality: Quality::Uncertain,
                at: now,
            });
            return Some(Synthetic {
                value,
                quality: Quality::Uncertain,
                reason: Some(QualityReason::Stale),
            });
        }
        if let Some(every) = self.cfg.heartbeat
            && last.quality == Quality::Good
            && now.saturating_duration_since(last.at) >= every
        {
            let value = last.value.clone();
            self.last = Some(Published {
                value: value.clone(),
                quality: Quality::Good,
                at: now,
            });
            return Some(Synthetic {
                value,
                quality: Quality::Good,
                reason: None,
            });
        }
        None
    }

    /// The source was just (re)connected: silence before this does not count as stale.
    pub(crate) fn reset_input(&mut self, now: Instant) {
        self.last_input = Some(now);
    }
}

/// `true` if the change from `old` to `new` is inside the band.
fn within(band: Deadband, old: f64, new: f64) -> bool {
    if !old.is_finite() || !new.is_finite() {
        return false;
    }
    let diff = (new - old).abs();
    if diff == 0.0 {
        return true;
    }
    match band {
        Deadband::Abs(a) => diff < a,
        Deadband::Percent(p) => diff < old.abs() * p / 100.0,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use heptgon_config::model::Scale;

    use super::*;

    fn cfg() -> TransformSettings {
        TransformSettings::default()
    }

    fn t0() -> Instant {
        Instant::now()
    }

    #[test]
    fn scale_and_bit_apply_to_the_raw_value() {
        let t = PointTransform::new(TransformSettings {
            scale: Some(Scale {
                factor: 0.1,
                offset: -5.0,
            }),
            ..cfg()
        });
        assert_eq!(t.pre(Value::I16(100)), Ok(Value::F64(5.0)));
        assert_eq!(
            t.pre(Value::String("x".into())),
            Err(QualityReason::TypeMismatch)
        );
        let b = PointTransform::new(TransformSettings {
            bit: Some(3),
            ..cfg()
        });
        assert_eq!(b.pre(Value::U16(0b1000)), Ok(Value::Bool(true)));
        assert_eq!(b.pre(Value::U16(0b0111)), Ok(Value::Bool(false)));
        assert_eq!(b.pre(Value::I8(-1)), Ok(Value::Bool(true)));
        assert_eq!(
            b.pre(Value::F64(1.0)),
            Err(QualityReason::TypeMismatch),
            "only integers have bits"
        );
    }

    #[test]
    fn deadband_abs_suppresses_small_moves_from_the_last_published_value() {
        let mut t = PointTransform::new(TransformSettings {
            deadband: Some(Deadband::Abs(5.0)),
            ..cfg()
        });
        let n = t0();
        assert!(
            t.admit(Some(&Value::F64(100.0)), Quality::Good, n),
            "first passes"
        );
        assert!(!t.admit(Some(&Value::F64(103.0)), Quality::Good, n));
        assert!(!t.admit(Some(&Value::F64(96.0)), Quality::Good, n));
        // 104 is within 5 of 100 (the last published), not of 96: measured from published.
        assert!(!t.admit(Some(&Value::F64(104.0)), Quality::Good, n));
        assert!(t.admit(Some(&Value::F64(105.0)), Quality::Good, n));
        assert!(
            !t.admit(Some(&Value::F64(105.0)), Quality::Good, n),
            "no change"
        );
    }

    #[test]
    fn deadband_percent_is_relative_to_the_last_published_value() {
        let mut t = PointTransform::new(TransformSettings {
            deadband: Some(Deadband::Percent(10.0)),
            ..cfg()
        });
        let n = t0();
        assert!(t.admit(Some(&Value::F64(200.0)), Quality::Good, n));
        assert!(!t.admit(Some(&Value::F64(219.0)), Quality::Good, n));
        assert!(t.admit(Some(&Value::F64(221.0)), Quality::Good, n));
    }

    #[test]
    fn quality_changes_always_pass_and_bad_is_never_suppressed() {
        let mut t = PointTransform::new(TransformSettings {
            deadband: Some(Deadband::Abs(1000.0)),
            ..cfg()
        });
        let n = t0();
        assert!(t.admit(Some(&Value::F64(1.0)), Quality::Good, n));
        assert!(t.admit(None, Quality::Bad, n), "bad passes");
        assert!(
            t.admit(Some(&Value::F64(1.0)), Quality::Good, n),
            "back to good passes"
        );
        assert!(!t.admit(Some(&Value::F64(1.5)), Quality::Good, n));
        assert!(t.admit(Some(&Value::F64(1.5)), Quality::Uncertain, n));
        assert!(t.admit(Some(&Value::F64(1.5)), Quality::Good, n));
    }

    #[test]
    fn non_finite_values_are_never_suppressed() {
        let mut t = PointTransform::new(TransformSettings {
            deadband: Some(Deadband::Abs(10.0)),
            ..cfg()
        });
        let n = t0();
        assert!(t.admit(Some(&Value::F64(1.0)), Quality::Good, n));
        assert!(t.admit(Some(&Value::F64(f64::NAN)), Quality::Good, n));
    }

    #[test]
    fn heartbeat_republishes_an_unchanged_good_value_only_while_online() {
        let mut t = PointTransform::new(TransformSettings {
            deadband: Some(Deadband::Abs(5.0)),
            heartbeat: Some(Duration::from_secs(60)),
            ..cfg()
        });
        let n = t0();
        assert!(t.tick(n, true).is_none(), "nothing published yet");
        assert!(t.admit(Some(&Value::F64(7.0)), Quality::Good, n));
        assert!(t.tick(n + Duration::from_secs(59), true).is_none());
        assert!(
            t.tick(n + Duration::from_secs(61), false).is_none(),
            "offline"
        );
        let hb = t.tick(n + Duration::from_secs(61), true).unwrap();
        assert_eq!(
            (hb.value, hb.quality, hb.reason),
            (Some(Value::F64(7.0)), Quality::Good, None)
        );
        assert!(
            t.tick(n + Duration::from_secs(100), true).is_none(),
            "next one a full period after the last publish"
        );
        assert!(t.tick(n + Duration::from_secs(122), true).is_some());
    }

    #[test]
    fn no_heartbeat_after_bad() {
        let mut t = PointTransform::new(TransformSettings {
            heartbeat: Some(Duration::from_secs(10)),
            ..cfg()
        });
        let n = t0();
        assert!(t.admit(None, Quality::Bad, n));
        assert!(t.tick(n + Duration::from_secs(30), true).is_none());
    }

    #[test]
    fn stale_is_published_once_and_cleared_by_the_next_update() {
        let mut t = PointTransform::new(TransformSettings {
            stale_after: Some(Duration::from_secs(10)),
            deadband: Some(Deadband::Abs(5.0)),
            ..cfg()
        });
        let n = t0();
        assert!(t.admit(Some(&Value::F64(3.0)), Quality::Good, n));
        assert!(t.tick(n + Duration::from_secs(9), true).is_none());
        let s = t.tick(n + Duration::from_secs(11), true).unwrap();
        assert_eq!(
            (s.value, s.quality, s.reason),
            (
                Some(Value::F64(3.0)),
                Quality::Uncertain,
                Some(QualityReason::Stale)
            )
        );
        assert!(
            t.tick(n + Duration::from_secs(60), true).is_none(),
            "only once"
        );
        // The same value again is back to good, even inside the deadband.
        assert!(t.admit(
            Some(&Value::F64(3.0)),
            Quality::Good,
            n + Duration::from_secs(61)
        ));
        assert!(t.tick(n + Duration::from_secs(65), true).is_none());
    }

    proptest::proptest! {
        /// Deadband (abs): every published good value is at least the band away from the one
        /// published before it, every suppressed value is inside the band of the last
        /// published one, and the first value always passes.
        #[test]
        fn deadband_abs_invariants(
            band in 0.0_f64..50.0,
            xs in proptest::collection::vec(-1000.0_f64..1000.0, 1..200),
        ) {
            let mut t = PointTransform::new(TransformSettings {
                deadband: Some(Deadband::Abs(band)),
                ..cfg()
            });
            let n = t0();
            let mut last: Option<f64> = None;
            for (i, x) in xs.iter().enumerate() {
                let passed = t.admit(Some(&Value::F64(*x)), Quality::Good, n);
                match last {
                    None => {
                        proptest::prop_assert!(passed, "first value passes");
                        last = Some(*x);
                    }
                    Some(prev) => {
                        let diff = (x - prev).abs();
                        if passed {
                            proptest::prop_assert!(diff >= band && diff > 0.0, "{i}: {diff} vs {band}");
                            last = Some(*x);
                        } else {
                            proptest::prop_assert!(diff < band || diff == 0.0, "{i}: {diff} vs {band}");
                        }
                    }
                }
            }
        }

        /// Bit extraction agrees with the integer for every bit.
        #[test]
        fn bit_extraction_matches_the_integer(n in proptest::num::i64::ANY, bit in 0_u8..64) {
            let t = PointTransform::new(TransformSettings { bit: Some(bit), ..cfg() });
            let want = (n >> bit) & 1 == 1;
            proptest::prop_assert_eq!(t.pre(Value::I64(n)), Ok(Value::Bool(want)));
        }

        /// A non-good reading is always published and never turned into good.
        #[test]
        fn quality_is_never_improved_or_hidden(
            xs in proptest::collection::vec((0.0_f64..10.0, 0_u8..3), 1..100),
        ) {
            let mut t = PointTransform::new(TransformSettings {
                deadband: Some(Deadband::Abs(100.0)),
                ..cfg()
            });
            let n = t0();
            for (x, q) in xs {
                let quality = match q { 0 => Quality::Good, 1 => Quality::Uncertain, _ => Quality::Bad };
                let value = (quality != Quality::Bad).then_some(Value::F64(x));
                let passed = t.admit(value.as_ref(), quality, n);
                if quality != Quality::Good {
                    proptest::prop_assert!(passed);
                }
            }
        }
    }
}
