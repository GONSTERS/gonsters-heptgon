/// A stored record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// Position in the queue. Dense and increasing for stored records.
    pub id: u64,
    /// Timestamp supplied at append, milliseconds. Used for the age limit.
    pub ts_ms: i64,
    /// The payload.
    pub data: Vec<u8>,
}

/// Why records were dropped (ADR-0010 section 7 and 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DropReason {
    /// Oldest records deleted to stay under `max_bytes` (`drop_oldest`).
    Size,
    /// Records older than `max_age`.
    Age,
    /// New record rejected because the queue is full (`drop_newest`), or larger than the queue.
    Full,
    /// New record lost to a storage write error.
    IoError,
    /// The in-memory buffer in front of the writer was full.
    MemoryFull,
}

impl DropReason {
    /// Every reason, in a fixed order that matches [`Stats::dropped`].
    pub const ALL: [DropReason; 5] = [
        Self::Size,
        Self::Age,
        Self::Full,
        Self::IoError,
        Self::MemoryFull,
    ];

    /// Index into [`Stats::dropped`].
    #[must_use]
    pub fn index(self) -> usize {
        match self {
            Self::Size => 0,
            Self::Age => 1,
            Self::Full => 2,
            Self::IoError => 3,
            Self::MemoryFull => 4,
        }
    }

    /// Metric label value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Size => "size",
            Self::Age => "age",
            Self::Full => "full",
            Self::IoError => "io_error",
            Self::MemoryFull => "memory_full",
        }
    }
}

/// Result of an append.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppendOutcome {
    /// Stored under this id.
    Stored(u64),
    /// Not stored, counted under this reason.
    Rejected(DropReason),
}

/// A snapshot of the queue for metrics and the status API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stats {
    /// Records stored and not yet acked.
    pub depth: u64,
    /// Bytes stored, including per-record overhead.
    pub bytes: u64,
    /// Id of the oldest stored record, or the next id when empty.
    pub head_id: u64,
    /// Id the next stored record will get.
    pub next_id: u64,
    /// Timestamp of the oldest stored record, if any.
    pub oldest_ts_ms: Option<i64>,
    /// Records dropped, by [`DropReason::index`].
    pub dropped: [u64; 5],
    /// Corrupt records skipped on read or recovery (durable engine).
    pub corrupt_records: u64,
    /// The last write failed (disk full, I/O error). Clears with the next successful write.
    pub degraded: bool,
}

impl Stats {
    /// Records dropped for one reason.
    #[must_use]
    pub fn dropped_for(&self, reason: DropReason) -> u64 {
        self.dropped[reason.index()]
    }
}

/// A queue operation failed.
#[derive(Debug, thiserror::Error)]
pub enum QueueError {
    /// Storage I/O failed.
    #[error("queue I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// `ack` named a record that was never stored.
    #[error("ack up to {upto} is beyond the last stored record (next id is {next})")]
    AckBeyondTail {
        /// Id given to `ack`.
        upto: u64,
        /// Id the next record would get.
        next: u64,
    },
}

/// Bytes a record of `len` payload bytes counts against `max_bytes`: payload plus a fixed
/// overhead for the record header (length, checksum, id, timestamp).
#[must_use]
pub const fn record_cost(len: usize) -> u64 {
    len as u64 + 24
}

/// A bounded FIFO of byte records with at-least-once delivery semantics (ADR-0010).
pub trait Queue {
    /// Append a record. Applies the overflow policy; never blocks on a full queue.
    ///
    /// # Errors
    /// Returns an error only for storage failures the engine cannot turn into a counted drop.
    fn append(&mut self, ts_ms: i64, data: &[u8]) -> Result<AppendOutcome, QueueError>;

    /// Read up to `max` records with id at least `from`, without removing them. A `from`
    /// below the head is moved up to the head (the records in between were acked or dropped).
    ///
    /// # Errors
    /// Returns an error if storage cannot be read.
    fn read(&mut self, from: u64, max: usize) -> Result<Vec<Record>, QueueError>;

    /// Acknowledge every record with id up to and including `upto`, removing them. An `upto`
    /// below the head is a no-op.
    ///
    /// # Errors
    /// [`QueueError::AckBeyondTail`] if `upto` was never stored; I/O errors from the engine.
    fn ack(&mut self, upto: u64) -> Result<(), QueueError>;

    /// Drop records older than `max_age` relative to `now_ms`.
    ///
    /// # Errors
    /// Returns an error if storage cannot be updated.
    fn expire(&mut self, now_ms: i64) -> Result<(), QueueError>;

    /// Push buffered data to stable storage according to the fsync policy. A no-op for
    /// engines that keep everything in memory.
    ///
    /// # Errors
    /// Returns an error if the sync fails.
    fn sync(&mut self) -> Result<(), QueueError>;

    /// Current counters.
    fn stats(&self) -> Stats;
}
