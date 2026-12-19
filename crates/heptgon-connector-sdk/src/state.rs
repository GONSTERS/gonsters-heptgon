//! Connection states (FR-C02).

use std::fmt;

use heptgon_core::names::Segment;
use heptgon_core::time::UtcTime;

/// The state of one connection.
///
/// `Disconnected -> Connecting -> Online <-> Degraded -> Retrying -> Connecting ...`, and
/// `Stopped` at the end (clean shutdown or a permanent error).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectionState {
    /// Not started yet.
    Disconnected,
    /// Opening the connection.
    Connecting,
    /// Reading normally.
    Online,
    /// Connected, but some reads fail.
    Degraded,
    /// Waiting before the next connect attempt.
    Retrying,
    /// Finished. No more reads.
    Stopped,
}

impl ConnectionState {
    /// The lower-case name used in status topics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disconnected => "disconnected",
            Self::Connecting => "connecting",
            Self::Online => "online",
            Self::Degraded => "degraded",
            Self::Retrying => "retrying",
            Self::Stopped => "stopped",
        }
    }
}

impl fmt::Display for ConnectionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A state change of a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateChange {
    /// The connection.
    pub connection: Segment,
    /// The new state.
    pub state: ConnectionState,
    /// When the state was entered.
    pub since: UtcTime,
    /// A stable error code, for states entered because of an error.
    pub error_code: Option<&'static str>,
}
