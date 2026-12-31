//! KNX connector over KNXnet/IP tunnelling.
//!
//! Requirements: FR-C09, FR-C05 (bad quality, never a made-up value), FR-M07 (no writes). The
//! crate has its own small client (ADR-0062). It listens to the group telegrams on the bus and,
//! with `read_at_start`, asks once for each configured group. It cannot write one; see `frame`.
//!
//! Addresses are group addresses (`1/2/3`, `1/515` or the number). The point type and the length
//! of the value choose the decoding: `bool` (DPT 1), `uint8` and `int8` (5, 6), `uint16` and
//! `int16` (7, 8), `uint32` and `int32` (12, 13), `float32` from two bytes (9) or four (14),
//! `string` from 14 bytes (16).
//!
//! **Fidelity:** tested against a test interface. Nothing here shows compatibility with a real
//! KNX installation (`docs/connectors/knx.md`). KNX Secure is not supported.

mod address;
mod frame;
#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub mod fuzz;
mod link;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use heptgon_connector_sdk::push::{self, Subscription};
use heptgon_connector_sdk::{
    Capabilities, Connector, ConnectorError, Identity, PointSpec, Reading,
};
use heptgon_core::quality::QualityReason;
use heptgon_core::value::{DataType, Value};

use frame::Payload;
use link::{Command, Entry, Link, Shared};

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnxOptions {
    /// Host name or IP address of the KNXnet/IP interface.
    pub host: String,
    /// UDP port (3671 by default).
    pub port: u16,
    /// Ask the bus once for each configured group after connecting.
    pub read_at_start: bool,
    /// Longest wait for an answer of the interface.
    pub timeout: Duration,
}

/// The KNX connector.
#[derive(Debug)]
pub struct KnxConnector {
    options: KnxOptions,
    /// The configured groups, each once, in the order of the points.
    groups: Vec<u16>,
    shared: Arc<Shared>,
    link: Option<Link>,
}

fn supported(ty: &DataType) -> bool {
    matches!(
        ty,
        DataType::Bool
            | DataType::Int8
            | DataType::UInt8
            | DataType::Int16
            | DataType::UInt16
            | DataType::Int32
            | DataType::UInt32
            | DataType::Float32
            | DataType::String
    )
}

/// The two-byte float of DPT 9: sign, 4 bits of exponent, 11 bits of mantissa, in hundredths.
/// `None` for the pattern that means "no value".
fn float16(raw: u16) -> Option<f32> {
    if raw == 0x7FFF {
        return None;
    }
    let mut mantissa = i32::from(raw & 0x07FF);
    if raw & 0x8000 != 0 {
        mantissa -= 2048;
    }
    let exponent = (raw >> 11) & 0x0F;
    // At most 2047 * 2^15, which an f32 holds exactly.
    Some((mantissa << exponent) as f32 / 100.0)
}

fn reading(payload: &Payload, ty: &DataType) -> Reading {
    let value = match (ty, payload) {
        (DataType::Bool, Payload::Short(v)) if *v <= 1 => Value::Bool(*v == 1),
        (DataType::UInt8, Payload::Long(d)) if d.len() == 1 => Value::U8(d[0]),
        (DataType::Int8, Payload::Long(d)) if d.len() == 1 => Value::I8(i8::from_be_bytes([d[0]])),
        (ty, Payload::Long(d)) => match (ty, d.as_slice()) {
            (DataType::UInt16, &[a, b]) => Value::U16(u16::from_be_bytes([a, b])),
            (DataType::Int16, &[a, b]) => Value::I16(i16::from_be_bytes([a, b])),
            (DataType::Float32, &[a, b]) => match float16(u16::from_be_bytes([a, b])) {
                Some(v) => Value::F32(v),
                None => return Reading::bad(QualityReason::SourceReported),
            },
            (DataType::UInt32, &[a, b, c, d]) => Value::U32(u32::from_be_bytes([a, b, c, d])),
            (DataType::Int32, &[a, b, c, d]) => Value::I32(i32::from_be_bytes([a, b, c, d])),
            (DataType::Float32, &[a, b, c, d]) => {
                let v = f32::from_be_bytes([a, b, c, d]);
                if !v.is_finite() {
                    return Reading::bad(QualityReason::NonFinite);
                }
                Value::F32(v)
            }
            (DataType::String, text) if text.len() == 14 => Value::String(
                // ISO 8859-1, padded with zeros.
                text.iter()
                    .take_while(|b| **b != 0)
                    .map(|b| char::from(*b))
                    .collect(),
            ),
            _ => return Reading::bad(QualityReason::TypeMismatch),
        },
        _ => return Reading::bad(QualityReason::TypeMismatch),
    };
    Reading::good(value, None)
}

impl KnxConnector {
    /// Builds the connector and checks every point's address and type.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the point and the problem.
    pub fn new(options: KnxOptions, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        let mut groups = Vec::new();
        for p in points {
            let Some(group) = address::group(&p.address).filter(|_| supported(&p.data_type)) else {
                return Err(ConnectorError::Config(format!(
                    "point '{}': needs a group address like 1/2/3 and type bool, int8, uint8, int16, uint16, int32, uint32, float32 or string",
                    p.id
                )));
            };
            if !groups.contains(&group) {
                groups.push(group);
            }
        }
        Ok(Self {
            options,
            groups,
            shared: Arc::default(),
            link: None,
        })
    }

    fn live(&self) -> Result<&Link, ConnectorError> {
        self.link
            .as_ref()
            .filter(|_| !self.shared.lost.load(Ordering::SeqCst))
            .ok_or_else(|| ConnectorError::Connect("not connected".into()))
    }

    /// The point of a value, for those that have a group.
    fn group_of(point: &PointSpec) -> Option<u16> {
        address::group(&point.address)
    }
}

impl Connector for KnxConnector {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            browse: false,
            read: true,
            subscribe: true,
            batch: true,
            data_types: vec![
                DataType::Bool,
                DataType::Int8,
                DataType::UInt8,
                DataType::Int16,
                DataType::UInt16,
                DataType::Int32,
                DataType::UInt32,
                DataType::Float32,
                DataType::String,
            ],
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        self.disconnect().await;
        // A new one: the values of an old tunnel may be stale.
        self.shared = Arc::default();
        let o = &self.options;
        self.link = Some(
            link::open(
                &o.host,
                o.port,
                o.timeout,
                self.groups.clone(),
                o.read_at_start,
                Arc::clone(&self.shared),
            )
            .await?,
        );
        Ok(())
    }

    async fn disconnect(&mut self) {
        if let Some(link) = self.link.take() {
            // The task says goodbye and ends; if it is gone already, there is nobody to tell.
            if link.commands.send(Command::Stop).await.is_ok() {
                let _ = tokio::time::timeout(self.options.timeout, link.task).await;
            }
        }
    }

    async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
        self.live()?;
        let values = self.shared.values();
        Ok(points
            .iter()
            .map(|p| match Self::group_of(p) {
                None => Reading::bad(QualityReason::ConfigError),
                Some(group) => values.get(&group).map_or_else(
                    // Nothing has been heard of this group yet.
                    || Reading::bad(QualityReason::Stale),
                    |v| reading(v, &p.data_type),
                ),
            })
            .collect())
    }

    async fn subscribe(&self, points: &[PointSpec]) -> Result<Subscription, ConnectorError> {
        let link = self.live()?;
        let (tx, subscription) = push::channel(points.len());
        let entries = points
            .iter()
            .enumerate()
            .filter_map(|(index, p)| {
                Some(Entry {
                    group: Self::group_of(p)?,
                    index,
                    ty: p.data_type.clone(),
                })
            })
            .collect();
        link.commands
            .send(Command::Subscribe(entries, tx))
            .await
            .map_err(|_| ConnectorError::Connect("the tunnel ended".into()))?;
        Ok(subscription)
    }

    async fn identify(&mut self) -> Result<Identity, ConnectorError> {
        let o = &self.options;
        let socket = link::socket(&o.host, o.port).await?;
        let body = link::ask(
            &socket,
            &frame::description_request(),
            frame::DESCRIPTION_RESPONSE,
            o.timeout,
        )
        .await?;
        frame::identity(&body)
            .ok_or_else(|| ConnectorError::Protocol("no device information".into()))
    }
}
