//! Canonical data model: typed values, quality, timestamps, per-point sequence, asset hierarchy
//! and validation.
//!
//! Requirements: FR-D01..FR-D04 (see `docs/PRD.md`). Decisions: ADR-0005 (names and topics),
//! ADR-0007 (sequence and epoch).
//!
//! Modules: [`value`] (types and exact conversion), [`quality`], [`time`] (UTC), [`epoch`]
//! (epoch and sequence numbers), [`sample`] (the canonical sample), [`names`], [`hierarchy`] and
//! [`topic`] (asset hierarchy and topics).
//!
//! This crate has no I/O. It is the only crate every other Heptgon crate may depend on.

pub mod alarm;
pub mod epoch;
pub mod hierarchy;
pub mod names;
pub mod quality;
pub mod sample;
pub mod time;
pub mod topic;
pub mod value;

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_name_is_set() {
        assert_eq!(CRATE_NAME, "heptgon-core");
    }
}
