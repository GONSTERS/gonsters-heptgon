//! UTC timestamps (FR-D03).
//!
//! All timestamps are UTC. Precision is kept to the nanosecond internally; the JSON payload
//! truncates to milliseconds (ADR-0005, a documented lossy mapping).

use std::fmt;

use thiserror::Error;
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

/// Why a timestamp could not be created.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TimeError {
    /// The value is outside the supported range (years 0 to 9999).
    #[error("timestamp is outside the supported range (years 0000 to 9999)")]
    OutOfRange,
    /// The text is not a valid RFC 3339 timestamp.
    #[error("'{text}' is not a valid RFC 3339 timestamp")]
    Parse {
        /// The rejected text.
        text: String,
    },
}

/// A point in time in UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UtcTime(OffsetDateTime);

impl UtcTime {
    /// The current time from the system clock.
    #[must_use]
    pub fn now() -> Self {
        Self(OffsetDateTime::now_utc())
    }

    /// Nanoseconds since 1970-01-01T00:00:00Z.
    ///
    /// # Errors
    /// Returns [`TimeError::OutOfRange`] outside years 0 to 9999.
    pub fn from_unix_nanos(nanos: i128) -> Result<Self, TimeError> {
        let dt =
            OffsetDateTime::from_unix_timestamp_nanos(nanos).map_err(|_| TimeError::OutOfRange)?;
        Self::from_offset_date_time(dt)
    }

    /// Converts any offset date-time to UTC.
    ///
    /// # Errors
    /// Returns [`TimeError::OutOfRange`] outside years 0 to 9999.
    pub fn from_offset_date_time(dt: OffsetDateTime) -> Result<Self, TimeError> {
        let utc = dt
            .checked_to_offset(UtcOffset::UTC)
            .ok_or(TimeError::OutOfRange)?;
        if !(0..=9999).contains(&utc.year()) {
            return Err(TimeError::OutOfRange);
        }
        Ok(Self(utc))
    }

    /// Parses an RFC 3339 timestamp with any offset and converts it to UTC.
    ///
    /// # Errors
    /// Returns an error if the text is not valid RFC 3339 or is out of range.
    pub fn parse_rfc3339(text: &str) -> Result<Self, TimeError> {
        let dt = OffsetDateTime::parse(text, &Rfc3339).map_err(|_| TimeError::Parse {
            text: text.to_owned(),
        })?;
        Self::from_offset_date_time(dt)
    }

    /// Nanoseconds since the Unix epoch.
    #[must_use]
    pub fn unix_nanos(&self) -> i128 {
        self.0.unix_timestamp_nanos()
    }

    /// `YYYY-MM-DDTHH:MM:SS.mmmZ`. Sub-millisecond digits are **truncated**, not rounded.
    #[must_use]
    pub fn to_rfc3339_millis(&self) -> String {
        let t = &self.0;
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            t.year(),
            u8::from(t.month()),
            t.day(),
            t.hour(),
            t.minute(),
            t.second(),
            t.millisecond()
        )
    }
}

impl fmt::Display for UtcTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_rfc3339_millis())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_that_leaves_the_years_in_utc_is_refused() {
        assert!(UtcTime::parse_rfc3339("9999-12-31T23:59:59-01:00").is_err());
    }

    #[test]
    fn formats_with_millisecond_truncation() {
        // 2026-12-12T08:10:01.123999999Z must print .123, not .124.
        let t = UtcTime::parse_rfc3339("2026-12-12T08:10:01.123999999Z").unwrap();
        assert_eq!(t.to_rfc3339_millis(), "2026-12-12T08:10:01.123Z");
        let t = UtcTime::parse_rfc3339("2026-12-12T08:10:01Z").unwrap();
        assert_eq!(t.to_rfc3339_millis(), "2026-12-12T08:10:01.000Z");
    }

    #[test]
    fn converts_offsets_to_utc() {
        let t = UtcTime::parse_rfc3339("2026-12-12T10:10:01.5+02:00").unwrap();
        assert_eq!(t.to_string(), "2026-12-12T08:10:01.500Z");
    }

    #[test]
    fn unix_epoch_round_trip() {
        let t = UtcTime::from_unix_nanos(0).unwrap();
        assert_eq!(t.to_string(), "1970-01-01T00:00:00.000Z");
        assert_eq!(t.unix_nanos(), 0);
        let t = UtcTime::from_unix_nanos(1_765_527_001_123_456_789).unwrap();
        assert_eq!(t.unix_nanos(), 1_765_527_001_123_456_789);
        assert_eq!(t.to_string(), "2025-12-12T08:10:01.123Z");
    }

    #[test]
    fn rejects_out_of_range_and_garbage() {
        assert_eq!(
            UtcTime::from_unix_nanos(i128::MAX),
            Err(TimeError::OutOfRange)
        );
        assert_eq!(
            UtcTime::from_unix_nanos(-62_167_219_201_000_000_000),
            Err(TimeError::OutOfRange),
            "year -1 is not representable in the payload"
        );
        assert!(matches!(
            UtcTime::parse_rfc3339("yesterday"),
            Err(TimeError::Parse { .. })
        ));
        assert!(matches!(
            UtcTime::parse_rfc3339("2026-12-12 08:10:01"),
            Err(TimeError::Parse { .. })
        ));
    }

    #[test]
    fn ordering_follows_time() {
        let a = UtcTime::parse_rfc3339("2026-12-12T08:10:01.000Z").unwrap();
        let b = UtcTime::parse_rfc3339("2026-12-12T08:10:01.001Z").unwrap();
        assert!(a < b);
        assert!(UtcTime::now() > a);
    }
}
