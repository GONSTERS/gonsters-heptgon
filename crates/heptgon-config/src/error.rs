//! Configuration errors with YAML path, line and column (FR-M01).

use std::fmt;

/// One problem found in a configuration file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// YAML path of the offending value, for example `connections[1].points[3].path`.
    /// Empty when the problem concerns the whole file.
    pub path: String,
    /// 1-based line, when known.
    pub line: Option<u64>,
    /// 1-based column, when known.
    pub column: Option<u64>,
    /// What is wrong and what was expected. Never contains secret values.
    pub message: String,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            f.write_str("(file)")?;
        } else {
            f.write_str(&self.path)?;
        }
        if let (Some(line), Some(column)) = (self.line, self.column) {
            write!(f, " (line {line}, column {column})")?;
        }
        write!(f, ": {}", self.message)
    }
}

/// A configuration file could not be loaded. Holds every problem found, not only the first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    /// The file name as given by the caller, when the config came from a file.
    pub file: Option<String>,
    /// The problems, in file order. Never empty.
    pub diagnostics: Vec<Diagnostic>,
}

impl ConfigError {
    pub(crate) fn single(path: &str, message: impl Into<String>) -> Self {
        Self {
            file: None,
            diagnostics: vec![Diagnostic {
                path: path.to_owned(),
                line: None,
                column: None,
                message: message.into(),
            }],
        }
    }

    /// Attaches the file name used in the report.
    #[must_use]
    pub fn in_file(mut self, file: &str) -> Self {
        self.file = Some(file.to_owned());
        self
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.diagnostics.len();
        let noun = if count == 1 { "problem" } else { "problems" };
        match &self.file {
            Some(file) => write!(f, "{file}: {count} {noun}")?,
            None => write!(f, "configuration: {count} {noun}")?,
        }
        for diagnostic in &self.diagnostics {
            write!(f, "\n  - {diagnostic}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ConfigError {}
