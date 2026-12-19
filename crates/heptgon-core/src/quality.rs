//! Quality, quality reasons and the origin of a timestamp (FR-D02, FR-D03, FR-C05).

use std::fmt;

use serde::{Deserialize, Serialize};

/// How far a value can be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    /// The value was read successfully and is trustworthy.
    Good,
    /// The value exists but should be treated with care (for example a non-finite number).
    Uncertain,
    /// There is no trustworthy value. The sample carries none.
    Bad,
}

impl Quality {
    /// The name used in the JSON payload (`q`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Uncertain => "uncertain",
            Self::Bad => "bad",
        }
    }
}

impl fmt::Display for Quality {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a sample is not `good`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityReason {
    /// The connection to the source is down.
    CommFailure,
    /// A read did not finish in time.
    Timeout,
    /// No fresh value arrived within the stale timeout.
    Stale,
    /// The point or connection is misconfigured.
    ConfigError,
    /// The source value does not fit the declared type.
    TypeMismatch,
    /// The source itself reported a non-good status.
    SourceReported,
    /// A floating point value is NaN or infinite.
    NonFinite,
    /// A fault injected by the simulator.
    SimulatedFault,
    /// The cause is not known.
    Unknown,
}

impl QualityReason {
    /// The name used in the JSON payload (`qr`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CommFailure => "comm_failure",
            Self::Timeout => "timeout",
            Self::Stale => "stale",
            Self::ConfigError => "config_error",
            Self::TypeMismatch => "type_mismatch",
            Self::SourceReported => "source_reported",
            Self::NonFinite => "non_finite",
            Self::SimulatedFault => "simulated_fault",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for QualityReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Which clock a sample's `ts` comes from (`tsrc`, decision C8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimestampSource {
    /// The source device supplied the timestamp.
    Source,
    /// The source gave none, so the edge receipt time is used.
    Edge,
}

impl TimestampSource {
    /// The name used in the JSON payload (`tsrc`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Edge => "edge",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_the_contract() {
        assert_eq!(Quality::Good.as_str(), "good");
        assert_eq!(Quality::Uncertain.as_str(), "uncertain");
        assert_eq!(Quality::Bad.as_str(), "bad");
        assert_eq!(QualityReason::CommFailure.as_str(), "comm_failure");
        assert_eq!(QualityReason::NonFinite.as_str(), "non_finite");
        assert_eq!(TimestampSource::Edge.as_str(), "edge");
    }

    #[test]
    fn serde_names_equal_as_str() {
        let all = [
            QualityReason::CommFailure,
            QualityReason::Timeout,
            QualityReason::Stale,
            QualityReason::ConfigError,
            QualityReason::TypeMismatch,
            QualityReason::SourceReported,
            QualityReason::NonFinite,
            QualityReason::SimulatedFault,
            QualityReason::Unknown,
        ];
        for r in all {
            assert_eq!(
                serde_json::to_string(&r).unwrap(),
                format!("\"{}\"", r.as_str())
            );
        }
        for q in [Quality::Good, Quality::Uncertain, Quality::Bad] {
            assert_eq!(
                serde_json::to_string(&q).unwrap(),
                format!("\"{}\"", q.as_str())
            );
        }
        for t in [TimestampSource::Source, TimestampSource::Edge] {
            assert_eq!(
                serde_json::to_string(&t).unwrap(),
                format!("\"{}\"", t.as_str())
            );
        }
    }
}
