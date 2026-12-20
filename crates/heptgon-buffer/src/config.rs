use std::time::Duration;

/// What to do when the queue is full (FR-R01). There is no default: the config must choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overflow {
    /// Delete the oldest records to make room. Keeps the newest state.
    DropOldest,
    /// Reject the new record. Keeps what is already queued.
    DropNewest,
}

/// Queue limits and policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueConfig {
    /// Upper bound of stored bytes, including per-record overhead. At least 64 KiB.
    pub max_bytes: u64,
    /// Records whose timestamp is older than this are dropped by `expire`. At least 1 s.
    pub max_age: Duration,
    /// Overflow policy.
    pub overflow: Overflow,
}

impl QueueConfig {
    /// Smallest allowed `max_bytes`.
    pub const MIN_BYTES: u64 = 64 * 1024;
    /// Smallest allowed `max_age`.
    pub const MIN_AGE: Duration = Duration::from_secs(1);

    /// Check the limits.
    ///
    /// # Errors
    /// Returns the first limit that is out of range.
    pub fn validate(&self) -> Result<(), QueueConfigError> {
        if self.max_bytes < Self::MIN_BYTES {
            return Err(QueueConfigError::MaxBytes(self.max_bytes));
        }
        if self.max_age < Self::MIN_AGE {
            return Err(QueueConfigError::MaxAge(self.max_age));
        }
        Ok(())
    }
}

/// A queue limit is out of range.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QueueConfigError {
    /// `max_bytes` below the minimum.
    #[error("max_bytes {0} is below the minimum of 65536")]
    MaxBytes(u64),
    /// `max_age` below the minimum.
    #[error("max_age {0:?} is below the minimum of 1 s")]
    MaxAge(Duration),
}
