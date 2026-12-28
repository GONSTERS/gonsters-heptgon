//! JSON UNS MQTT sink: topic mapping, versioned payload contract, metadata and status topics.
//!
//! Requirements: FR-J01..FR-J06 (see `docs/PRD.md`), ADR-0005, ADR-0006.

//! The MQTT client and message types live in `heptgon-mqtt` (ADR-0013) and are re-exported
//! here so that paths such as `heptgon_sink_json::client::Publisher` keep working.
pub use heptgon_mqtt::{client, message};

pub mod encode;
pub mod record;
pub mod row;
pub mod sink;
