//! Secret references and values (FR-M02).
//!
//! A secret is never written in the YAML file. The file holds a reference,
//! `${env:NAME}` or `${file:/absolute/path}`, and the value is read only when a component
//! needs it. `Debug` and `Display` of a resolved secret print `***`.

use std::fmt;
use std::path::PathBuf;

use thiserror::Error;

/// A resolved secret value. It prints as `***` and is never serialised.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wraps a value.
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// The secret text. Call only where it is passed to the system that needs it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// Why a secret reference could not be parsed or resolved. Messages never include the value.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SecretError {
    /// The text is not a `${env:NAME}` or `${file:/path}` reference.
    #[error(
        "expected a reference like ${{env:NAME}} or ${{file:/absolute/path}}; secrets must not be written in the file"
    )]
    NotAReference,
    /// The variable name is empty or has characters outside `[A-Za-z0-9_]`.
    #[error("invalid environment variable name '{name}'")]
    BadEnvName {
        /// The rejected name.
        name: String,
    },
    /// The file path is not absolute.
    #[error("secret file path must be absolute")]
    RelativePath,
    /// The environment variable is not set or is empty.
    #[error("environment variable '{name}' is not set or is empty")]
    EnvMissing {
        /// The variable name.
        name: String,
    },
    /// The file could not be read.
    #[error("cannot read secret file '{path}': {reason}")]
    FileUnreadable {
        /// The path.
        path: String,
        /// The operating system's reason.
        reason: String,
    },
    /// The file can be read by its group or by others.
    #[error(
        "secret file '{path}' has mode {mode:04o}; it must not be readable by group or others (use chmod 600)"
    )]
    FileTooOpen {
        /// The path.
        path: String,
        /// The permission bits.
        mode: u32,
    },
    /// The file is empty.
    #[error("secret file '{path}' is empty")]
    FileEmpty {
        /// The path.
        path: String,
    },
}

/// A reference to a secret, as written in the config file.
#[derive(Clone, PartialEq, Eq)]
pub enum SecretRef {
    /// Read from an environment variable.
    Env(String),
    /// Read from a file. A single trailing newline is removed.
    File(PathBuf),
}

impl fmt::Debug for SecretRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Env(name) => write!(f, "${{env:{name}}}"),
            Self::File(path) => write!(f, "${{file:{}}}", path.display()),
        }
    }
}

impl SecretRef {
    /// Parses `${env:NAME}` or `${file:/absolute/path}`.
    ///
    /// # Errors
    /// Returns an error for anything else, including a plain literal.
    pub fn parse(text: &str) -> Result<Self, SecretError> {
        let inner = text
            .strip_prefix("${")
            .and_then(|rest| rest.strip_suffix('}'))
            .ok_or(SecretError::NotAReference)?;
        if let Some(name) = inner.strip_prefix("env:") {
            let valid = !name.is_empty()
                && !name.starts_with(|c: char| c.is_ascii_digit())
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !valid {
                return Err(SecretError::BadEnvName {
                    name: name.to_owned(),
                });
            }
            Ok(Self::Env(name.to_owned()))
        } else if let Some(path) = inner.strip_prefix("file:") {
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                return Err(SecretError::RelativePath);
            }
            Ok(Self::File(path))
        } else {
            Err(SecretError::NotAReference)
        }
    }

    /// Reads the secret.
    ///
    /// # Errors
    /// Returns an error if the variable or file is missing or empty, or if the file is
    /// readable by group or others.
    pub fn resolve(&self) -> Result<Secret, SecretError> {
        match self {
            Self::Env(name) => match std::env::var(name) {
                Ok(value) if !value.is_empty() => Ok(Secret(value)),
                _ => Err(SecretError::EnvMissing { name: name.clone() }),
            },
            Self::File(path) => read_secret_file(path),
        }
    }
}

fn read_secret_file(path: &std::path::Path) -> Result<Secret, SecretError> {
    use std::os::unix::fs::PermissionsExt;

    let shown = path.display().to_string();
    let unreadable = |e: std::io::Error| SecretError::FileUnreadable {
        path: shown.clone(),
        reason: e.kind().to_string(),
    };
    let meta = std::fs::metadata(path).map_err(unreadable)?;
    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(SecretError::FileTooOpen { path: shown, mode });
    }
    let bytes = crate::read_small_file(path).map_err(unreadable)?;
    let mut text =
        String::from_utf8(bytes).map_err(|_| unreadable(std::io::ErrorKind::InvalidData.into()))?;
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    if text.is_empty() {
        return Err(SecretError::FileEmpty { path: shown });
    }
    Ok(Secret(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;

    fn temp_file(name: &str, mode: u32, content: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("heptgon-secret-{}-{name}", std::process::id()));
        let mut file = std::fs::File::create(&dir).unwrap();
        file.write_all(content.as_bytes()).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
        dir
    }

    #[test]
    fn parses_references() {
        assert_eq!(
            SecretRef::parse("${env:BROKER_PASSWORD}"),
            Ok(SecretRef::Env("BROKER_PASSWORD".into()))
        );
        assert_eq!(
            SecretRef::parse("${file:/run/secrets/pw}"),
            Ok(SecretRef::File("/run/secrets/pw".into()))
        );
    }

    #[test]
    fn rejects_literals_and_bad_references() {
        assert_eq!(SecretRef::parse("hunter2"), Err(SecretError::NotAReference));
        assert_eq!(
            SecretRef::parse("${other:x}"),
            Err(SecretError::NotAReference)
        );
        assert!(matches!(
            SecretRef::parse("${env:}"),
            Err(SecretError::BadEnvName { .. })
        ));
        assert!(matches!(
            SecretRef::parse("${env:1A}"),
            Err(SecretError::BadEnvName { .. })
        ));
        assert!(matches!(
            SecretRef::parse("${env:A-B}"),
            Err(SecretError::BadEnvName { .. })
        ));
        assert_eq!(
            SecretRef::parse("${file:relative/pw}"),
            Err(SecretError::RelativePath)
        );
    }

    #[test]
    fn error_text_never_contains_a_literal() {
        let text = SecretError::NotAReference.to_string();
        assert!(!text.contains("hunter2"));
    }

    #[test]
    fn secret_prints_as_stars() {
        let secret = Secret::new("s3cr3t".into());
        assert_eq!(format!("{secret:?}"), "Secret(***)");
        assert_eq!(format!("{secret}"), "***");
        assert_eq!(secret.expose(), "s3cr3t");
    }

    #[test]
    fn missing_env_is_an_error() {
        let r = SecretRef::Env("HEPTGON_TEST_DEFINITELY_UNSET_VAR".into());
        assert!(matches!(r.resolve(), Err(SecretError::EnvMissing { .. })));
    }

    #[test]
    fn file_secret_is_read_and_trimmed() {
        let path = temp_file("ok", 0o600, "pw-value\n");
        let secret = SecretRef::File(path.clone()).resolve().unwrap();
        assert_eq!(secret.expose(), "pw-value");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn group_or_world_readable_file_is_refused() {
        for mode in [0o640, 0o604, 0o644] {
            let path = temp_file(&format!("open{mode:o}"), mode, "pw\n");
            let err = SecretRef::File(path.clone()).resolve().unwrap_err();
            assert!(
                matches!(err, SecretError::FileTooOpen { .. }),
                "{mode:o}: {err}"
            );
            assert!(!err.to_string().contains("pw\n"));
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn empty_and_missing_files_are_errors() {
        let path = temp_file("empty", 0o600, "\n");
        assert!(matches!(
            SecretRef::File(path.clone()).resolve(),
            Err(SecretError::FileEmpty { .. })
        ));
        std::fs::remove_file(path).unwrap();
        let missing = SecretRef::File("/nonexistent/heptgon-secret".into());
        assert!(matches!(
            missing.resolve(),
            Err(SecretError::FileUnreadable { .. })
        ));
    }
}
