//! YAML configuration model, secret resolution and validation.
//!
//! Requirements: FR-M01 (YAML config with helpful errors), FR-M02 (secrets never printed),
//! ADR-0008 (parser). Use [`Config::load`] for files and [`Config::parse`] for text.

mod error;
mod load;
pub mod model;
mod raw;
pub mod secret;

pub use error::{ConfigError, Diagnostic};
pub use load::MAX_CONFIG_BYTES;
pub use model::Config;

/// The JSON Schema of the configuration file, pretty-printed, ending in a newline.
///
/// It is for editors and `heptgonctl schema`. It does not replace [`Config::parse`], which also
/// checks cross-field rules (unique ids, asset depth, secret references).
#[must_use]
pub fn json_schema() -> String {
    let schema = schemars::schema_for!(raw::RawConfig);
    // Serialising a schema value cannot fail; fall back to an empty object rather than panic.
    let mut text = serde_json::to_string_pretty(&schema).unwrap_or_else(|_| "{}".to_owned());
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::json_schema;

    const COMMITTED: &str = "../../schemas/config/heptgon.schema.json";

    #[test]
    fn committed_schema_is_current() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(COMMITTED);
        let generated = json_schema();
        if std::env::var_os("UPDATE_SCHEMA").is_some() {
            std::fs::write(&path, &generated).unwrap();
        }
        let committed = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            committed == generated,
            "schemas/config/heptgon.schema.json is stale; run: UPDATE_SCHEMA=1 cargo test -p heptgon-config committed_schema"
        );
    }

    #[test]
    fn schema_rejects_unknown_fields() {
        let v: serde_json::Value = serde_json::from_str(&json_schema()).unwrap();
        assert_eq!(v["additionalProperties"], serde_json::Value::Bool(false));
        assert!(v["properties"]["connections"].is_object());
    }

    #[test]
    fn example_config_is_valid() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/sim-demo.yaml");
        let config = crate::Config::load(&path).unwrap();
        assert_eq!(config.connections[0].points.len(), 4);
    }

    #[test]
    fn dual_sink_example_is_valid() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/sim-both.yaml");
        let config = crate::Config::load(&path).unwrap();
        let kinds: Vec<_> = config.sinks.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            [
                crate::model::SinkKind::MqttJson,
                crate::model::SinkKind::MqttSparkplug
            ]
        );
    }
}
