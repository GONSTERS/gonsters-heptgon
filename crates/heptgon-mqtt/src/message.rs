//! What the sink hands to the MQTT client.

/// An MQTT publish, independent of the client library.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Message {
    /// The topic.
    pub topic: String,
    /// The payload: UTF-8 JSON for the JSON sink (ADR-0005), protobuf for Sparkplug B.
    pub payload: Vec<u8>,
    /// Retain flag.
    pub retain: bool,
    /// QoS 0 or 1.
    pub qos: u8,
}

/// Content type set on MQTT 5 publishes.
pub const CONTENT_TYPE: &str = "application/json";
