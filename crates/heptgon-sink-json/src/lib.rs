//! JSON UNS MQTT sink: topic mapping, versioned payload contract, metadata and status topics.
//!
//! Requirements: FR-J01..FR-J06 (see `docs/PRD.md`), ADR-0005, ADR-0006.

pub mod client;
pub mod encode;
pub mod message;
pub mod record;
pub mod sink;
