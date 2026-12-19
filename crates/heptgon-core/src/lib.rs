//! Canonical data model: typed values, quality, timestamps, per-point sequence, asset hierarchy
//! and validation.
//!
//! Requirements: FR-D01..FR-D04 (see `docs/PRD.md`). Decisions: ADR-0005 (names and topics),
//! ADR-0007 (sequence and epoch).
//!
//! This crate has no I/O. It is the only crate every other Heptgon crate may depend on.

pub mod hierarchy;
pub mod names;
pub mod topic;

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
