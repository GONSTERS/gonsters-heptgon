//! Modbus TCP/RTU connector: coils, discrete inputs, input/holding registers, byte and word order (read-only).
//!
//! Requirements: FR-C06 (see `docs/PRD.md`).
//!
//! **Status:** Phase 0 stub. No behaviour is implemented yet.

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_name_is_set() {
        assert_eq!(CRATE_NAME, "heptgon-connector-modbus");
    }
}
