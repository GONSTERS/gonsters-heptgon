//! Connector interface, connection lifecycle, supervisor and conformance checks.
//!
//! Requirements: FR-C01 (interface and capabilities), FR-C02 (connection states),
//! FR-C05 (bad on disconnect, no fabricated data), FR-M07 (read-only).
//!
//! **There is no write method anywhere in this crate.** [`Capabilities::write`] is reserved
//! and always `false`.

pub mod conformance;
mod connector;
pub mod limits;
pub mod push;
mod state;
mod supervisor;

pub use connector::{
    BrowseNode, Capabilities, Connector, ConnectorError, Health, Identity, PointSpec, Reading,
};
pub use state::{ConnectionState, StateChange};
pub use supervisor::{AlarmReport, Event, PointReading, ReadMetrics, Settings, supervise};
