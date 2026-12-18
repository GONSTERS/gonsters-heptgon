//! Sparkplug B v3.0 MQTT sink: birth/death lifecycle, bdSeq, sequence, aliases and rebirth.
//!
//! Requirements: FR-S01..FR-S07 (see `docs/PRD.md`).
//!
//! **Status:** Phase 0 stub. No behaviour is implemented yet.

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_name_is_set() {
        assert_eq!(CRATE_NAME, "heptgon-sink-sparkplug");
    }
}
