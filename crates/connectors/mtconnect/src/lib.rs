//! MTConnect connector: reads the current values of an agent (machine tools and other equipment).
//!
//! Requirements: FR-C09, FR-C05 (bad quality, never a made-up value), FR-M07 (read only). The only
//! request it can make is `GET .../current` (ADR-0027). Redirects are not followed.
//!
//! **Fidelity:** tested against its own test agents. Nothing here shows compatibility with a real
//! machine (`docs/connectors/mtconnect.md`).

mod document;
#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub mod fuzz;

use std::collections::HashMap;
use std::time::Duration;

use heptgon_connector_sdk::{Capabilities, Connector, ConnectorError, PointSpec, Reading};
use heptgon_core::quality::QualityReason;
use heptgon_core::time::UtcTime;
use heptgon_core::value::{DataType, Value};
use http_body_util::{BodyExt as _, Empty, Limited};
use hyper::body::Bytes;
use hyper::header;
use hyper_util::rt::TokioIo;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::net::TcpStream;
use tokio::time::timeout;

use document::{Item, UNAVAILABLE};

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Largest document accepted.
const MAX_BODY: usize = 8 * 1024 * 1024;

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MtconnectOptions {
    /// Host name or IP address of the agent.
    pub host: String,
    /// HTTP port (5000 by default).
    pub port: u16,
    /// Device name, to read one device of the agent.
    pub device: Option<String>,
    /// Longest wait for one request.
    pub timeout: Duration,
}

/// True for a device name that is safe as one URL path segment.
#[must_use]
pub fn device_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// The MTConnect connector.
#[derive(Debug)]
pub struct MtconnectConnector {
    options: MtconnectOptions,
    connected: bool,
}

fn refused(message: impl Into<String>) -> ConnectorError {
    ConnectorError::Protocol(message.into())
}

async fn current(o: &MtconnectOptions) -> Result<HashMap<String, Item>, ConnectorError> {
    let stream = TcpStream::connect((o.host.as_str(), o.port))
        .await
        .map_err(|e| ConnectorError::Connect(e.kind().to_string()))?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| refused("HTTP handshake failed"))?;
    let path = o
        .device
        .as_ref()
        .map_or_else(|| "/current".to_owned(), |d| format!("/{d}/current"));
    let request = hyper::Request::get(path)
        .header(header::HOST, format!("{}:{}", o.host, o.port))
        .header(header::ACCEPT, "text/xml")
        .header(header::CONNECTION, "close")
        .body(Empty::<Bytes>::new())
        .map_err(|_| refused("cannot build the request"))?;
    let exchange = async {
        let response = sender
            .send_request(request)
            .await
            .map_err(|_| refused("no HTTP response"))?;
        if response.status() != hyper::StatusCode::OK {
            return Err(refused(format!(
                "HTTP status {}",
                response.status().as_u16()
            )));
        }
        Limited::new(response.into_body(), MAX_BODY)
            .collect()
            .await
            .map(http_body_util::Collected::to_bytes)
            .map_err(|_| refused("response too large or cut off"))
    };
    // The connection drives the request; dropping it closes the socket.
    tokio::pin!(exchange);
    let body = tokio::select! {
        body = &mut exchange => body?,
        _ = connection => exchange.await?,
    };
    std::str::from_utf8(&body)
        .ok()
        .and_then(document::parse)
        .ok_or_else(|| refused("not an MTConnectStreams document"))
}

async fn fetch(o: &MtconnectOptions) -> Result<HashMap<String, Item>, ConnectorError> {
    timeout(o.timeout, current(o))
        .await
        .map_err(|_| ConnectorError::Timeout("agent did not answer".into()))?
}

fn convert(text: &str, ty: &DataType) -> Result<Value, QualityReason> {
    let number = || QualityReason::TypeMismatch;
    Ok(match ty {
        DataType::Bool => Value::Bool(match text {
            "true" | "ON" => true,
            "false" | "OFF" => false,
            _ => return Err(number()),
        }),
        DataType::Int32 => Value::I32(text.parse().map_err(|_| number())?),
        DataType::Int64 => Value::I64(text.parse().map_err(|_| number())?),
        DataType::UInt32 => Value::U32(text.parse().map_err(|_| number())?),
        DataType::UInt64 => Value::U64(text.parse().map_err(|_| number())?),
        DataType::Float32 => {
            let v: f32 = text.parse().map_err(|_| number())?;
            if !v.is_finite() {
                return Err(QualityReason::NonFinite);
            }
            Value::F32(v)
        }
        DataType::Float64 => {
            let v: f64 = text.parse().map_err(|_| number())?;
            if !v.is_finite() {
                return Err(QualityReason::NonFinite);
            }
            Value::F64(v)
        }
        DataType::String => Value::String(text.to_owned()),
        _ => return Err(number()),
    })
}

fn reading(item: Option<&Item>, ty: &DataType) -> Reading {
    let Some(item) = item.filter(|i| i.value != UNAVAILABLE) else {
        return Reading::bad(QualityReason::SourceReported);
    };
    match convert(&item.value, ty) {
        Ok(value) => {
            let at = OffsetDateTime::parse(&item.timestamp, &Rfc3339)
                .ok()
                .and_then(|t| UtcTime::from_offset_date_time(t).ok());
            Reading::good(value, at)
        }
        Err(reason) => Reading::bad(reason),
    }
}

impl MtconnectConnector {
    /// Builds the connector and checks the device name and point addresses.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the problem.
    pub fn new(options: MtconnectOptions, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        if options.device.as_deref().is_some_and(|d| !device_ok(d)) {
            return Err(ConnectorError::Config("not a valid device name".into()));
        }
        if let Some(p) = points.iter().find(|p| p.address.trim().is_empty()) {
            return Err(ConnectorError::Config(format!(
                "point '{}': the address is the dataItemId",
                p.id
            )));
        }
        Ok(Self {
            options,
            connected: false,
        })
    }
}

impl Connector for MtconnectConnector {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            browse: false,
            read: true,
            subscribe: false,
            batch: true,
            data_types: vec![
                DataType::Bool,
                DataType::Int32,
                DataType::Int64,
                DataType::UInt32,
                DataType::UInt64,
                DataType::Float32,
                DataType::Float64,
                DataType::String,
            ],
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        self.disconnect().await;
        fetch(&self.options).await?;
        self.connected = true;
        Ok(())
    }

    async fn disconnect(&mut self) {
        self.connected = false;
    }

    async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
        if !self.connected {
            return Err(ConnectorError::Connect("not connected".into()));
        }
        // shortcut: one TCP connection per scan; keep it open if short intervals need it.
        let items = fetch(&self.options).await?;
        Ok(points
            .iter()
            .map(|p| reading(items.get(p.address.trim()), &p.data_type))
            .collect())
    }
}
