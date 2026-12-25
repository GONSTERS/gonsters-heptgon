//! Sparkplug B v3.0 MQTT sink: birth/death lifecycle, bdSeq, sequence, aliases and rebirth.
//!
//! Requirements: FR-S01..FR-S07 (see `docs/PRD.md`). Decisions: ADR-0013, ADR-0014.
//!
//! Modules: [`proto`] (payload messages), [`mapping`] (canonical sample to metric), [`topic`]
//! (topic names and device ids), [`session`] (node session state: `bdSeq`, `seq`, aliases, births).

pub mod mapping;
pub use heptgon_sparkplug_proto as proto;
pub mod record;
pub mod session;
pub mod sink;
pub mod topic;

#[cfg(test)]
mod testutil;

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
