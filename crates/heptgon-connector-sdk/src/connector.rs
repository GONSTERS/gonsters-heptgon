//! The connector trait (FR-C01).

use std::future::Future;
use std::time::Duration;

use heptgon_core::hierarchy::PointId;
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::time::UtcTime;
use heptgon_core::value::{DataType, Value};
use thiserror::Error;

/// What a connector can do. Used by the supervisor and, later, by the management API.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Capabilities {
    /// The connector can list the nodes of the source.
    pub browse: bool,
    /// The connector can read points on request.
    pub read: bool,
    /// The connector can push changes (Phase 3; not used by the Phase 1 supervisor).
    pub subscribe: bool,
    /// One `read` call can fetch many points at once.
    pub batch: bool,
    /// The data types the connector can produce.
    pub data_types: Vec<DataType>,
}

impl Capabilities {
    /// Reserved. Heptgon v1.0 never writes to a source (FR-M07), so this is always `false`.
    #[must_use]
    pub const fn write(&self) -> bool {
        false
    }
}

/// A point to read, as the connector sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointSpec {
    /// The point's identity.
    pub id: PointId,
    /// Connector-specific address, for example `DB10.DBD4`.
    pub address: String,
    /// The type the point is declared as.
    pub data_type: DataType,
    /// How often to read it.
    pub interval: Duration,
}

/// One value read from a source, with the quality the source reported.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// The value. `None` when `quality` is `Bad`.
    pub value: Option<Value>,
    /// Quality as reported or determined by the connector.
    pub quality: Quality,
    /// Why the quality is not `Good`.
    pub reason: Option<QualityReason>,
    /// The timestamp given by the source, if any.
    pub source_ts: Option<UtcTime>,
}

impl Reading {
    /// A good reading.
    #[must_use]
    pub fn good(value: Value, source_ts: Option<UtcTime>) -> Self {
        Self {
            value: Some(value),
            quality: Quality::Good,
            reason: None,
            source_ts,
        }
    }

    /// A bad reading: no value, with the reason.
    #[must_use]
    pub fn bad(reason: QualityReason) -> Self {
        Self {
            value: None,
            quality: Quality::Bad,
            reason: Some(reason),
            source_ts: None,
        }
    }
}

/// Why a connector call failed. Each kind maps to a quality reason for the affected points.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ConnectorError {
    /// The source could not be reached or the link dropped.
    #[error("connection failed: {0}")]
    Connect(String),
    /// The source did not answer in time.
    #[error("timed out: {0}")]
    Timeout(String),
    /// The source answered with something the connector could not understand.
    #[error("protocol error: {0}")]
    Protocol(String),
    /// The configuration of a point or connection is wrong. Retrying will not help.
    #[error("configuration error: {0}")]
    Config(String),
    /// The connector does not support the operation.
    #[error("unsupported: {0}")]
    Unsupported(String),
}

impl ConnectorError {
    /// The quality reason for points affected by this error.
    #[must_use]
    pub const fn quality_reason(&self) -> QualityReason {
        match self {
            Self::Connect(_) | Self::Protocol(_) => QualityReason::CommFailure,
            Self::Timeout(_) => QualityReason::Timeout,
            Self::Config(_) | Self::Unsupported(_) => QualityReason::ConfigError,
        }
    }

    /// A stable code for status topics. Free text is never published (ADR-0005).
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Connect(_) => "connect_failed",
            Self::Timeout(_) => "timeout",
            Self::Protocol(_) => "protocol",
            Self::Config(_) | Self::Unsupported(_) => "config",
        }
    }

    /// `true` if retrying cannot succeed.
    #[must_use]
    pub const fn is_permanent(&self) -> bool {
        matches!(self, Self::Config(_) | Self::Unsupported(_))
    }
}

/// A node found by `browse`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowseNode {
    /// The address to put in a point's `address`.
    pub address: String,
    /// A human-readable name.
    pub name: String,
    /// The data type, if known.
    pub data_type: Option<DataType>,
}

/// What a device says it is. Every field comes from the device and is untrusted text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Identity {
    /// Manufacturer.
    pub vendor: Option<String>,
    /// Model, product name or order number.
    pub model: Option<String>,
    /// Firmware or software version.
    pub firmware: Option<String>,
    /// Serial number.
    pub serial: Option<String>,
    /// The name somebody gave the device.
    pub name: Option<String>,
}

impl Identity {
    /// The longest text kept of one field.
    pub const MAX_FIELD: usize = 128;

    /// One field as a device sent it: control characters out, spaces trimmed, length capped.
    /// `None` when nothing is left.
    #[must_use]
    pub fn text(raw: &[u8]) -> Option<String> {
        let kept: String = String::from_utf8_lossy(raw)
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        let kept: String = kept.trim().chars().take(Self::MAX_FIELD).collect();
        (!kept.is_empty()).then_some(kept)
    }
}

/// Connector health, for the status API.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Health {
    /// Working normally.
    #[default]
    Healthy,
    /// Working with problems. The text is for logs, never for topics.
    Degraded(String),
}

/// A source of values. Implementations only read: the trait has no write method (FR-M07).
///
/// `connect` and `disconnect` take `&mut self` and run while no read is in flight. `read` takes
/// `&self` because the scheduler may run several reads of one connection at once
/// (`max_inflight`); keep mutable state behind a lock or an atomic.
pub trait Connector: Send + Sync + 'static {
    /// What this connector can do.
    fn capabilities(&self) -> Capabilities;

    /// Opens the connection.
    ///
    /// # Errors
    /// Returns an error if the source cannot be reached or the configuration is wrong.
    fn connect(&mut self) -> impl Future<Output = Result<(), ConnectorError>> + Send;

    /// Closes the connection. Must be safe to call when not connected.
    fn disconnect(&mut self) -> impl Future<Output = ()> + Send;

    /// Reads `points` and returns exactly one [`Reading`] per point, in the same order.
    ///
    /// A failure of a single point is a `bad` reading. An error means the whole call failed.
    ///
    /// # Errors
    /// Returns an error if the call as a whole failed.
    fn read(
        &self,
        points: &[PointSpec],
    ) -> impl Future<Output = Result<Vec<Reading>, ConnectorError>> + Send;

    /// Starts a subscription for `points` (FR-C04, ADR-0015). Only called when
    /// `capabilities().subscribe` is `true`; the supervisor then uses it instead of polling.
    /// `PointSpec.interval` is a sampling hint. The first value of every point should follow the
    /// subscription, and the connector ends the stream with [`crate::push::PushSender::close`] when
    /// the source is lost.
    ///
    /// # Errors
    /// The default returns [`ConnectorError::Unsupported`].
    fn subscribe(
        &self,
        points: &[PointSpec],
    ) -> impl Future<Output = Result<crate::push::Subscription, ConnectorError>> + Send {
        let _ = points;
        async { Err(ConnectorError::Unsupported("subscribe".into())) }
    }

    /// Lists nodes of the source. Optional.
    ///
    /// # Errors
    /// The default returns [`ConnectorError::Unsupported`].
    fn browse(&mut self) -> impl Future<Output = Result<Vec<BrowseNode>, ConnectorError>> + Send {
        async { Err(ConnectorError::Unsupported("browse".into())) }
    }

    /// Asks the connected device what it is. Optional, and only a read.
    ///
    /// # Errors
    /// The default returns [`ConnectorError::Unsupported`].
    fn identify(&mut self) -> impl Future<Output = Result<Identity, ConnectorError>> + Send {
        async { Err(ConnectorError::Unsupported("identify".into())) }
    }

    /// Current health.
    fn health(&self) -> Health {
        Health::Healthy
    }
}
