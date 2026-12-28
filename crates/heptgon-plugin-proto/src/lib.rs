//! The plugin protocol (`heptgon.plugin.v1`, experimental) and both directions of its types.
//!
//! Requirements: FR-C07 (versioned out-of-process plugins), FR-M07 (no write call). ADR-0041.
//! A plugin written in Rust implements [`Connector`](heptgon_connector_sdk::Connector) and calls
//! [`serve`]. One in another language uses `schemas/plugin/heptgon.plugin.v1.proto`.

mod convert;
mod serve;

/// Generated from the `.proto` file.
#[allow(
    missing_docs,
    clippy::all,
    clippy::pedantic,
    clippy::unwrap_used,
    clippy::panic
)]
pub mod v1 {
    tonic::include_proto!("heptgon.plugin.v1");
}

pub use convert::{error, input, reading, status, to_reading};
pub use serve::{Process, Setup, serve, serve_processor};

/// Version of the protocol.
pub const PROTOCOL: u32 = 1;
/// Environment variable with the socket path the daemon listens on.
pub const SOCKET_ENV: &str = "HEPTGON_PLUGIN_SOCKET";
/// Largest message either side accepts.
pub const MAX_MESSAGE: usize = 1 << 20;
