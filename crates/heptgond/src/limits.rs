//! High and low limit alarms that the gateway raises itself, for sources that report none
//! (FR-C10). A limit is passed above `high` or below `low`, and the alarm ends only when the
//! value is back by `hysteresis`, so that a value on the limit does not flap.

use heptgon_config::model::LimitSettings;

/// The limits of one point and which of them it is past.
#[derive(Debug, Clone)]
pub(crate) struct LimitState {
    cfg: LimitSettings,
    high: bool,
    low: bool,
}

impl LimitState {
    pub(crate) fn new(cfg: LimitSettings) -> Self {
        Self {
            cfg,
            high: false,
            low: false,
        }
    }

    pub(crate) fn settings(&self) -> LimitSettings {
        self.cfg
    }

    /// The limits that `value` passes or comes back within: the condition and whether it holds.
    /// A new alarm comes before the end of the other one.
    pub(crate) fn check(&mut self, value: f64) -> Vec<(&'static str, bool)> {
        let back = self.cfg.hysteresis;
        let high = self
            .cfg
            .high
            .is_some_and(|limit| value > limit || (self.high && value > limit - back));
        let low = self
            .cfg
            .low
            .is_some_and(|limit| value < limit || (self.low && value < limit + back));
        if value.is_nan() {
            return Vec::new();
        }
        let mut changes = Vec::new();
        if high != self.high {
            changes.push(("high", high));
        }
        if low != self.low {
            changes.push(("low", low));
        }
        changes.sort_by_key(|(_, active)| !active);
        (self.high, self.low) = (high, low);
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(high: Option<f64>, low: Option<f64>, hysteresis: f64) -> LimitState {
        LimitState::new(LimitSettings {
            high,
            low,
            hysteresis,
            severity: 500,
        })
    }

    #[test]
    fn the_high_alarm_starts_above_the_limit_and_ends_below_the_hysteresis() {
        let mut l = limits(Some(80.0), None, 2.0);
        assert!(l.check(80.0).is_empty(), "the limit itself is inside");
        assert_eq!(l.check(80.5), [("high", true)]);
        assert!(l.check(90.0).is_empty(), "reported once");
        assert!(l.check(78.5).is_empty(), "still within the hysteresis");
        assert_eq!(l.check(78.0), [("high", false)]);
    }

    #[test]
    fn the_low_alarm_works_the_other_way() {
        let mut l = limits(None, Some(10.0), 1.0);
        assert_eq!(l.check(9.0), [("low", true)]);
        assert!(l.check(10.5).is_empty());
        assert_eq!(l.check(11.0), [("low", false)]);
    }

    #[test]
    fn a_jump_from_one_side_to_the_other_ends_one_and_starts_the_other() {
        let mut l = limits(Some(80.0), Some(10.0), 0.0);
        assert_eq!(l.check(5.0), [("low", true)]);
        assert_eq!(l.check(85.0), [("high", true), ("low", false)]);
    }

    #[test]
    fn a_value_that_is_not_a_number_changes_nothing() {
        let mut l = limits(Some(80.0), Some(10.0), 0.0);
        assert!(l.check(f64::NAN).is_empty());
    }
}
