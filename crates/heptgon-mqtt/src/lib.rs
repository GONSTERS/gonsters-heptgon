//! The MQTT transport shared by the sinks: client, reconnect, last will, tracked publishes.
//!
//! It knows nothing about topics or payload formats (ADR-0013). `heptgon-sink-json` and
//! `heptgon-sink-sparkplug` depend on it and not on each other (FR-S06).

pub mod client;
pub mod message;
