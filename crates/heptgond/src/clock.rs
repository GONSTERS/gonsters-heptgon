//! Watches the gateway clock (FR-R08): every edge time, and many sample times, come from it.

use std::time::Instant;

/// A difference between wall clock and monotonic clock above this is a step.
const STEP_SECONDS: f64 = 2.0;

/// 2026-01-01T00:00:00Z. A clock before it was never set, for example after a dead RTC battery.
const EARLIEST_NANOS: i128 = 1_767_225_600 * 1_000_000_000;

/// `true` if the wall clock can be right.
pub(crate) fn plausible(wall_ns: i128) -> bool {
    wall_ns >= EARLIEST_NANOS
}

/// The last pair of clock readings.
pub(crate) struct ClockWatch {
    wall_ns: i128,
    mono: Instant,
}

impl ClockWatch {
    pub(crate) fn new(wall_ns: i128, mono: Instant) -> Self {
        Self { wall_ns, mono }
    }

    /// The seconds the wall clock was stepped since the last call, if it was.
    pub(crate) fn observe(&mut self, wall_ns: i128, mono: Instant) -> Option<f64> {
        let wall = (wall_ns - self.wall_ns) as f64 / 1e9;
        let step = wall - mono.saturating_duration_since(self.mono).as_secs_f64();
        *self = Self::new(wall_ns, mono);
        (step.abs() > STEP_SECONDS).then_some(step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn only_a_step_over_two_seconds_is_reported_once() {
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let ns = |s: i128| EARLIEST_NANOS + s * 1_000_000_000;
        let mut watch = ClockWatch::new(ns(0), at(0));
        assert_eq!(watch.observe(ns(10), at(10)), None);
        assert_eq!(watch.observe(ns(12), at(11)), None, "1 s of drift");
        assert_eq!(watch.observe(ns(3613), at(12)), Some(3600.0));
        assert_eq!(watch.observe(ns(3614), at(13)), None);
        assert_eq!(watch.observe(ns(3605), at(14)), Some(-10.0));
    }

    #[test]
    fn a_clock_before_2026_is_not_set() {
        assert!(plausible(EARLIEST_NANOS));
        assert!(!plausible(EARLIEST_NANOS - 1));
        assert!(!plausible(0));
    }
}
