//! Daemon epoch and per-point sequence numbers (ADR-0007).
//!
//! The epoch is a random 64-bit id chosen when the daemon starts. A sequence number counts the
//! samples of one point within one epoch, starting at 1. Together `(epoch, seq)` identify a
//! sample, so a consumer can detect gaps (a jump in `seq`), duplicates (a repeat) and restarts
//! (a new epoch).

use std::fmt;
use std::num::NonZeroU64;
use std::str::FromStr;

use thiserror::Error;

/// The highest sequence number: 2^53 - 1, the largest integer a JavaScript consumer reads exactly.
pub const MAX_SEQ: u64 = (1 << 53) - 1;

/// Why an epoch could not be created.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EpochError {
    /// The operating system's random source failed. The daemon must not fall back to the clock.
    #[error("the operating system random source failed: {0}")]
    RandomSource(String),
    /// The text is not 16 lowercase hexadecimal digits.
    #[error("'{text}' is not 16 lowercase hexadecimal digits")]
    Parse {
        /// The rejected text.
        text: String,
    },
}

/// A random 64-bit id for one run of the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Epoch(u64);

impl Epoch {
    /// Draws a new epoch from the operating system's secure random source.
    ///
    /// # Errors
    /// Returns [`EpochError::RandomSource`] if the source fails.
    pub fn generate() -> Result<Self, EpochError> {
        let mut bytes = [0_u8; 8];
        getrandom::fill(&mut bytes).map_err(|e| EpochError::RandomSource(e.to_string()))?;
        Ok(Self(u64::from_be_bytes(bytes)))
    }

    /// Wraps a known value, for tests and for reading stored samples.
    #[must_use]
    pub const fn from_u64(value: u64) -> Self {
        Self(value)
    }

    /// The raw value.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

impl fmt::Display for Epoch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

impl FromStr for Epoch {
    type Err = EpochError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let valid = s.len() == 16
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !valid {
            return Err(EpochError::Parse { text: s.to_owned() });
        }
        u64::from_str_radix(s, 16)
            .map(Self)
            .map_err(|_| EpochError::Parse { text: s.to_owned() })
    }
}

/// A sequence number of at least 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Seq(NonZeroU64);

impl Seq {
    /// Wraps `value`, which must be between 1 and [`MAX_SEQ`].
    #[must_use]
    pub fn new(value: u64) -> Option<Self> {
        if value > MAX_SEQ {
            return None;
        }
        NonZeroU64::new(value).map(Self)
    }

    /// The raw value.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

impl fmt::Display for Seq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Why a sequence number could not be assigned.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SequencerError {
    /// The point index is not known to this sequencer.
    #[error("point index {index} is not registered (the sequencer has {points} points)")]
    UnknownPoint {
        /// The index that was used.
        index: usize,
        /// How many points the sequencer was created for.
        points: usize,
    },
    /// A new epoch was needed and the random source failed.
    #[error(transparent)]
    Epoch(#[from] EpochError),
    /// The counter produced a value outside 1..=[`MAX_SEQ`]. This cannot happen unless the
    /// limit logic is broken, and is reported instead of panicking.
    #[error("internal error: sequence number {value} is outside 1..={MAX_SEQ}")]
    OutOfRange {
        /// The invalid value.
        value: u64,
    },
}

/// The epoch and sequence number given to one sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Assigned {
    /// The epoch the sample belongs to.
    pub epoch: Epoch,
    /// The sequence number of the sample within the epoch.
    pub seq: Seq,
    /// True if this call started a new epoch because a counter reached [`MAX_SEQ`]. The caller
    /// must log it and announce the new epoch in the node status.
    pub epoch_rotated: bool,
}

/// Hands out sequence numbers, one counter per point, all within the current epoch.
///
/// Points are numbered `0..n` by the pipeline. Counters are plain integers in a vector, so the
/// cost is 8 bytes per point and no persistence (ADR-0007).
#[derive(Debug)]
pub struct Sequencer {
    epoch: Epoch,
    counters: Vec<u64>,
    max_seq: u64,
}

impl Sequencer {
    /// Starts a sequencer for `points` points in a freshly generated epoch.
    ///
    /// # Errors
    /// Returns an error if the random source fails.
    pub fn new(points: usize) -> Result<Self, EpochError> {
        Ok(Self::with_epoch(Epoch::generate()?, points))
    }

    /// Starts a sequencer in a known epoch.
    #[must_use]
    pub fn with_epoch(epoch: Epoch, points: usize) -> Self {
        Self {
            epoch,
            counters: vec![0; points],
            max_seq: MAX_SEQ,
        }
    }

    /// Lowers the counter limit. Only for tests of the rotation path.
    #[doc(hidden)]
    #[must_use]
    pub fn with_max_seq(mut self, max_seq: u64) -> Self {
        self.max_seq = max_seq.min(MAX_SEQ);
        self
    }

    /// Adds a point (counter at 0) and returns its index. Used when a reload adds points; the
    /// epoch is kept, so existing points continue their numbering (ADR-0011).
    pub fn add_point(&mut self) -> usize {
        self.counters.push(0);
        self.counters.len() - 1
    }

    /// The current epoch.
    #[must_use]
    pub fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// Gives the next sequence number to the point at `index`.
    ///
    /// # Errors
    /// Returns an error if `index` is out of range, or if a new epoch was needed and the random
    /// source failed.
    pub fn next(&mut self, index: usize) -> Result<Assigned, SequencerError> {
        let points = self.counters.len();
        let current = *self
            .counters
            .get(index)
            .ok_or(SequencerError::UnknownPoint { index, points })?;
        let mut rotated = false;
        let base = if current >= self.max_seq {
            let mut fresh = Epoch::generate()?;
            if fresh == self.epoch {
                fresh = Epoch::generate()?;
            }
            self.epoch = fresh;
            self.counters.fill(0);
            rotated = true;
            0
        } else {
            current
        };
        let next = base + 1;
        // `index` was checked above, so this slot exists.
        if let Some(slot) = self.counters.get_mut(index) {
            *slot = next;
        }
        let seq = Seq::new(next).ok_or(SequencerError::OutOfRange { value: next })?;
        Ok(Assigned {
            epoch: self.epoch,
            seq,
            epoch_rotated: rotated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::collections::HashSet;

    #[test]
    fn epoch_prints_as_16_lowercase_hex_digits() {
        assert_eq!(
            Epoch::from_u64(0x9f3c_2a1b_4d5e_6f70).to_string(),
            "9f3c2a1b4d5e6f70"
        );
        assert_eq!(Epoch::from_u64(1).to_string(), "0000000000000001");
        assert_eq!(Epoch::from_u64(u64::MAX).to_string(), "ffffffffffffffff");
    }

    #[test]
    fn epoch_parses_only_the_printed_form() {
        let e: Epoch = "9f3c2a1b4d5e6f70".parse().unwrap();
        assert_eq!(e.as_u64(), 0x9f3c_2a1b_4d5e_6f70);
        for bad in [
            "",
            "9F3C2A1B4D5E6F70",
            "9f3c2a1b4d5e6f7",
            "9f3c2a1b4d5e6f700",
            "gggggggggggggggg",
            "+f3c2a1b4d5e6f70",
        ] {
            assert!(bad.parse::<Epoch>().is_err(), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn generated_epochs_are_distinct_across_100k_starts() {
        let mut seen = HashSet::new();
        for _ in 0..100_000 {
            assert!(seen.insert(Epoch::generate().unwrap()), "epoch collision");
        }
    }

    #[test]
    fn seq_range_is_one_to_two_to_the_53_minus_one() {
        assert!(Seq::new(0).is_none());
        assert_eq!(Seq::new(1).unwrap().get(), 1);
        assert_eq!(Seq::new(MAX_SEQ).unwrap().get(), 9_007_199_254_740_991);
        assert!(Seq::new(MAX_SEQ + 1).is_none());
    }

    #[test]
    fn each_point_counts_from_one_independently() {
        let mut s = Sequencer::with_epoch(Epoch::from_u64(7), 3);
        let a = |s: &mut Sequencer, i| s.next(i).unwrap().seq.get();
        assert_eq!(
            [
                a(&mut s, 0),
                a(&mut s, 0),
                a(&mut s, 1),
                a(&mut s, 0),
                a(&mut s, 2),
                a(&mut s, 1)
            ],
            [1, 2, 1, 3, 1, 2]
        );
        assert_eq!(s.epoch(), Epoch::from_u64(7));
    }

    #[test]
    fn unknown_points_are_an_error_not_a_panic() {
        let mut s = Sequencer::with_epoch(Epoch::from_u64(7), 2);
        assert_eq!(
            s.next(2),
            Err(SequencerError::UnknownPoint {
                index: 2,
                points: 2
            })
        );
        assert_eq!(
            Sequencer::with_epoch(Epoch::from_u64(7), 0).next(0),
            Err(SequencerError::UnknownPoint {
                index: 0,
                points: 0
            })
        );
    }

    #[test]
    fn reaching_the_limit_starts_a_new_epoch_and_restarts_every_counter() {
        let mut s = Sequencer::with_epoch(Epoch::from_u64(7), 2).with_max_seq(3);
        for expected in 1..=3 {
            let got = s.next(0).unwrap();
            assert_eq!(
                (got.seq.get(), got.epoch, got.epoch_rotated),
                (expected, Epoch::from_u64(7), false)
            );
        }
        assert_eq!(s.next(1).unwrap().seq.get(), 1);
        let rotated = s.next(0).unwrap();
        assert!(rotated.epoch_rotated);
        assert_ne!(rotated.epoch, Epoch::from_u64(7));
        assert_eq!(
            rotated.seq.get(),
            1,
            "the sample after the limit is number 1 of the new epoch"
        );
        // The other point restarts too, in the new epoch.
        let other = s.next(1).unwrap();
        assert_eq!(
            (other.seq.get(), other.epoch, other.epoch_rotated),
            (1, rotated.epoch, false)
        );
    }

    #[test]
    fn the_real_limit_never_publishes_a_number_above_2_pow_53() {
        let mut s = Sequencer::with_epoch(Epoch::from_u64(7), 1);
        s.counters[0] = MAX_SEQ - 1;
        assert_eq!(s.next(0).unwrap().seq.get(), MAX_SEQ);
        let after = s.next(0).unwrap();
        assert!(after.epoch_rotated);
        assert_eq!(after.seq.get(), 1);
    }

    proptest! {
        #[test]
        fn any_interleaving_gives_each_point_1_2_3(order in proptest::collection::vec(0_usize..5, 0..200)) {
            let mut s = Sequencer::with_epoch(Epoch::from_u64(1), 5);
            let mut expected = [0_u64; 5];
            for i in order {
                expected[i] += 1;
                let got = s.next(i).unwrap();
                prop_assert_eq!(got.seq.get(), expected[i]);
                prop_assert!(!got.epoch_rotated);
            }
        }
    }
}
