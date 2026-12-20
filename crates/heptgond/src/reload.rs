//! Reload requests (ADR-0011). This first version validates the file and reports; applying
//! changes arrives with the next commit.

use heptgon_api::{ApiError, ReloadResult};
use heptgon_config::Config;

use crate::control::{Backend, diagnostics, sha256_hex};

/// Reads and validates the config file again.
pub(crate) async fn request(backend: &Backend, actor: &str) -> Result<ReloadResult, ApiError> {
    let path = backend.config_path().clone();
    // A config file is at most 1 MiB; a blocking read is short.
    let bytes = match read_limited(&path) {
        Ok(b) => b,
        Err(e) => {
            backend.status.reload_failed.inc();
            return Err(ApiError::new(
                422,
                "reload_invalid",
                format!("cannot read the config file: {}", e.kind()),
            ));
        }
    };
    let hash = sha256_hex(&bytes);
    let text = String::from_utf8_lossy(&bytes);
    let parsed = Config::parse(&text);
    let result = match parsed {
        Err(e) => {
            backend.status.reload_failed.inc();
            let mut err = ApiError::new(422, "reload_invalid", e.to_string());
            err.diagnostics = diagnostics(&e);
            Err(err)
        }
        Ok(_) => Ok(ReloadResult {
            result: "unchanged".into(),
            config_sha256_before: Some(hash.clone()),
            config_sha256_after: Some(hash),
            ..ReloadResult::default()
        }),
    };
    tracing::info!(
        target: "audit",
        actor = %actor,
        action = "reload",
        result = if result.is_ok() { "validated" } else { "invalid" },
        "audit"
    );
    result
}

fn read_limited(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(heptgon_config::MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > heptgon_config::MAX_CONFIG_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "config file too large",
        ));
    }
    Ok(bytes)
}
