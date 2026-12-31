//! YAML configuration model, secret resolution and validation.
//!
//! Requirements: FR-M01 (YAML config with helpful errors), FR-M02 (secrets never printed),
//! ADR-0008 (parser). Use [`Config::load`] for files and [`Config::parse`] for text.

pub mod api_proof;
pub mod catalogue;
pub mod csv;
mod edit;
mod error;
pub mod expression;
mod load;
pub mod model;
mod raw;
mod refs;
pub mod script;
pub mod secret;
pub mod tia;

pub use edit::{Change, EditError, Item, ItemKind, change, items};
pub use error::{ConfigError, Diagnostic};
pub use load::MAX_CONFIG_BYTES;
pub use model::Config;
pub use refs::{allows_scripts, secret_references};

/// `O_NONBLOCK` on Linux x86_64 and aarch64, the two targets.
#[cfg(target_os = "linux")]
const O_NONBLOCK: i32 = 0o4000;

/// Reads a file that the config names (secret, certificate, key). The config can come from a
/// caller of `POST /v1/config/check`, so only a regular file of at most [`MAX_CONFIG_BYTES`] is
/// read: a device has no end and a FIFO blocks. The type is checked before the file is opened.
///
/// # Errors
/// `IsADirectory`, `InvalidInput` (not a regular file), `FileTooLarge`, or the I/O error.
pub fn read_small_file(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::{Error, ErrorKind, Read as _};
    let meta = std::fs::metadata(path)?;
    if meta.is_dir() {
        return Err(Error::from(ErrorKind::IsADirectory));
    }
    if !meta.is_file() {
        return Err(Error::from(ErrorKind::InvalidInput));
    }
    // The path may have changed since: a FIFO must not block the open, and what was opened is
    // checked again.
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, O_NONBLOCK);
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(Error::from(ErrorKind::InvalidInput));
    }
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(Error::from(ErrorKind::FileTooLarge));
    }
    Ok(bytes)
}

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
    use super::{MAX_CONFIG_BYTES, json_schema, read_small_file};

    #[test]
    fn only_small_regular_files_are_read() {
        use std::io::ErrorKind;
        let dir = std::env::temp_dir().join(format!("heptgon-read-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("f");
        let max = usize::try_from(MAX_CONFIG_BYTES).unwrap();
        std::fs::write(&file, vec![1; max]).unwrap();
        let link = dir.join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert_eq!(read_small_file(&link).unwrap().len(), max);
        std::fs::write(&file, vec![1; max + 1]).unwrap();
        let kind = |p: &std::path::Path| read_small_file(p).unwrap_err().kind();
        assert_eq!(kind(&file), ErrorKind::FileTooLarge);
        assert_eq!(kind(&dir), ErrorKind::IsADirectory);
        assert_eq!(
            kind(std::path::Path::new("/dev/zero")),
            ErrorKind::InvalidInput
        );
        // Opening a FIFO without a writer would block for ever.
        let fifo = dir.join("fifo");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        assert!(made.unwrap().success());
        assert_eq!(kind(&fifo), ErrorKind::InvalidInput);
        std::fs::remove_dir_all(&dir).unwrap();
    }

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
