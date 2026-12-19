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
