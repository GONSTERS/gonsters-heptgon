//! Bounded, persistent per-sink store-and-forward queue with crash recovery and replay.
//!
//! Requirements: FR-R01..FR-R05 (see `docs/PRD.md`). Semantics: ADR-0010. Storage: ADR-0009.
//!
//! The queue is a FIFO of opaque byte records. Each record gets a dense, increasing **id**
//! (its position in the queue) and carries a caller-supplied timestamp in milliseconds, which
//! is used only for the age limit. The delivery loop reads from the head, publishes, and acks
//! the contiguous prefix it got broker acknowledgements for.
//!
//! [`MemQueue`] is the reference model and keeps everything in memory. The durable engine
//! implements the same [`Queue`] trait and runs the same conformance tests.

mod config;
mod disk;
mod mem;
mod queue;
mod storage;

#[cfg(test)]
mod conformance;
#[cfg(test)]
mod crash;
#[cfg(test)]
mod sim;

pub use config::{Overflow, QueueConfig, QueueConfigError};
pub use disk::{DiskOptions, DiskQueue, Fsync};
pub use mem::MemQueue;
pub use queue::{AppendOutcome, DropReason, Queue, QueueError, Record, Stats, record_cost};
pub use storage::{FsStorage, Storage};

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");
