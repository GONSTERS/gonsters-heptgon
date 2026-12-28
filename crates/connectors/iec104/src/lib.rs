//! IEC 60870-5-104 connector: reads a controlled station by general interrogation.
//!
//! Requirements: FR-C09, FR-C05 (bad quality, never a made-up value), FR-M07 (no commands). The
//! crate has its own small client (ADR-0023) that can start data transfer, ask for all values and
//! acknowledge, and nothing else. See `frame`.
//!
//! Addresses are information object addresses (`1001`). The point type must fit the object:
//! single and double points `bool`, step and scaled values `int16`, normalised and short floats
//! `float32`, bitstrings `uint32`, counters `int32`.
//!
//! **Fidelity:** tested against test servers. Nothing here shows compatibility with a real station
//! (`docs/connectors/iec104.md`).

mod frame;
#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub mod fuzz;
mod link;

use std::time::Duration;

use heptgon_connector_sdk::{Capabilities, Connector, ConnectorError, PointSpec, Reading};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};
use tokio::sync::Mutex;

use frame::{Element, Object};
use link::{Link, LinkError};

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Iec104Options {
    /// Host name or IP address.
    pub host: String,
    /// TCP port (2404 by default).
    pub port: u16,
    /// Common address of the station (ASDU address).
    pub common_address: u16,
    /// Longest wait for connect and for a whole interrogation.
    pub timeout: Duration,
}

/// The IEC 104 connector.
#[derive(Debug)]
pub struct Iec104Connector {
    options: Iec104Options,
    link: Mutex<Option<Link>>,
}

fn object_address(address: &str) -> Option<u32> {
    address
        .trim()
        .parse()
        .ok()
        .filter(|a| (1..=0x00FF_FFFF).contains(a))
}

fn supported(ty: &DataType) -> bool {
    matches!(
        ty,
        DataType::Bool | DataType::Int16 | DataType::Int32 | DataType::UInt32 | DataType::Float32
    )
}

impl Iec104Connector {
    /// Builds the connector and checks every point's address and type.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the point and the problem.
    pub fn new(options: Iec104Options, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        for p in points {
            if object_address(&p.address).is_none() || !supported(&p.data_type) {
                return Err(ConnectorError::Config(format!(
                    "point '{}': needs an object address from 1 to 16777215 and type bool, int16, int32, uint32 or float32",
                    p.id
                )));
            }
        }
        Ok(Self {
            options,
            link: Mutex::new(None),
        })
    }
}

fn to_error(e: LinkError) -> ConnectorError {
    match e {
        LinkError::Timeout => ConnectorError::Timeout("no answer from the station".into()),
        LinkError::Io(m) => ConnectorError::Connect(m),
        LinkError::Protocol(m) => ConnectorError::Protocol(m),
        LinkError::Refused => ConnectorError::Protocol("the station refused interrogation".into()),
    }
}

/// The reading of one object for a point of type `ty`.
fn reading(object: Object, ty: &DataType) -> Reading {
    let value = match (ty, object.element) {
        (DataType::Bool, Element::Single(v)) => Value::Bool(v),
        (DataType::Bool, Element::Double(1)) => Value::Bool(false),
        (DataType::Bool, Element::Double(2)) => Value::Bool(true),
        (DataType::Bool, Element::Double(_)) => {
            return Reading::bad(QualityReason::SourceReported);
        }
        (DataType::Int16, Element::Integer(v)) => Value::I16(v),
        (DataType::Float32, Element::Float(v)) => Value::F32(v),
        (DataType::UInt32, Element::Bits(v)) => Value::U32(v),
        (DataType::Int32, Element::Counter(v)) => Value::I32(v),
        _ => return Reading::bad(QualityReason::TypeMismatch),
    };
    // Invalid: no value. Not topical, substituted or blocked: the value is uncertain.
    if object.quality & 0x80 != 0 {
        return Reading::bad(QualityReason::SourceReported);
    }
    let mut r = Reading::good(value, None);
    if object.quality & 0x70 != 0 {
        r.quality = Quality::Uncertain;
        r.reason = Some(QualityReason::SourceReported);
    }
    r
}

impl Connector for Iec104Connector {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            browse: false,
            read: true,
            subscribe: false,
            batch: true,
            data_types: vec![
                DataType::Bool,
                DataType::Int16,
                DataType::Int32,
                DataType::UInt32,
                DataType::Float32,
            ],
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        self.disconnect().await;
        let o = &self.options;
        let link = Link::connect(&o.host, o.port, o.timeout)
            .await
            .map_err(to_error)?;
        *self.link.get_mut() = Some(link);
        Ok(())
    }

    async fn disconnect(&mut self) {
        if let Some(link) = self.link.get_mut().take() {
            link.close().await;
        }
    }

    async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
        let mut guard = self.link.lock().await;
        // Out of its slot while it works: a failed or cancelled exchange drops the link.
        let Some(mut link) = guard.take() else {
            return Err(ConnectorError::Connect("not connected".into()));
        };
        let objects = match link.interrogate(self.options.common_address).await {
            Ok(o) => o,
            Err(e) => return Err(to_error(e)),
        };
        *guard = Some(link);
        Ok(points
            .iter()
            .map(|p| match object_address(&p.address) {
                None => Reading::bad(QualityReason::ConfigError),
                Some(a) => objects.get(&a).map_or_else(
                    || Reading::bad(QualityReason::SourceReported),
                    |o| reading(*o, &p.data_type),
                ),
            })
            .collect())
    }
}
