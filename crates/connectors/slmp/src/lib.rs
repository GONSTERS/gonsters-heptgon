//! Mitsubishi MELSEC connector: SLMP (MC protocol) 3E frames over TCP, batch reads only.
//!
//! Requirements: FR-C09, FR-C05 (bad quality, never a made-up value), FR-M07 (no write, no PLC
//! control). The crate has its own small client (ADR-0019) that can build a batch read and
//! nothing else. See `frame`.
//!
//! Addresses: see `address` (`D100`, `M20`, `X1F`, `D100.3`, `D200/16`).
//!
//! **Fidelity:** tested against test servers written for this project. Nothing here shows
//! compatibility with a real Mitsubishi or Keyence device (`docs/connectors/slmp.md`).

mod address;
mod frame;
#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub mod fuzz;
mod link;

use std::collections::HashMap;
use std::time::Duration;

use heptgon_connector_sdk::{
    Capabilities, Connector, ConnectorError, Identity, PointSpec, Reading,
};
use heptgon_connector_words::{Block, Span, blocks};
use heptgon_core::quality::QualityReason;
use heptgon_core::value::DataType;
use tokio::sync::Mutex;

pub use address::XyRadix;
use address::{Target, parse};
use frame::{MAX_BITS, MAX_WORDS, Request, Route};
use link::{Link, LinkError};

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlmpOptions {
    /// Host name or IP address.
    pub host: String,
    /// TCP port, as opened in the device's Ethernet settings.
    pub port: u16,
    /// Network number (0 for the directly connected station).
    pub network: u8,
    /// Station number, called PC number in MC protocol (255 for the connected station).
    pub station: u8,
    /// Destination module I/O number (0x03FF for the CPU).
    pub module_io: u16,
    /// Numbering of `X` and `Y` devices.
    pub xy_radix: XyRadix,
    /// Longest wait for connect and for one answer.
    pub timeout: Duration,
}

/// The SLMP connector.
#[derive(Debug)]
pub struct SlmpConnector {
    options: SlmpOptions,
    /// Parsed targets of the configured points, by `(address, type)`; checked at build time.
    targets: HashMap<(String, DataType), Target>,
    link: Mutex<Option<Link>>,
}

impl SlmpConnector {
    /// Builds the connector and checks every point's address and type.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the point and the problem.
    pub fn new(options: SlmpOptions, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        let mut targets = HashMap::new();
        for p in points {
            let t = parse(&p.address, &p.data_type, options.xy_radix)
                .map_err(|m| ConnectorError::Config(format!("point '{}': {m}", p.id)))?;
            targets.insert((p.address.clone(), p.data_type.clone()), t);
        }
        Ok(Self {
            options,
            targets,
            link: Mutex::new(None),
        })
    }
}

fn to_error(e: LinkError) -> ConnectorError {
    match e {
        LinkError::Timeout => ConnectorError::Timeout("no response from the PLC".into()),
        LinkError::Io(m) => ConnectorError::Connect(m),
        LinkError::Protocol(m) => ConnectorError::Protocol(m),
        LinkError::Refused(code) => ConnectorError::Protocol(format!(
            "the PLC refused the request (end code {code:#06x})"
        )),
    }
}

impl Connector for SlmpConnector {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            browse: false,
            read: true,
            subscribe: false,
            batch: true,
            data_types: vec![
                DataType::Bool,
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
        let o = &self.options;
        let route = Route {
            network: o.network,
            station: o.station,
            module_io: o.module_io,
        };
        let link = Link::connect(&o.host, o.port, route, o.timeout)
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

    async fn identify(&mut self) -> Result<Identity, ConnectorError> {
        let guard = self.link.get_mut();
        let Some(mut link) = guard.take() else {
            return Err(ConnectorError::Connect("not connected".into()));
        };
        let out = link.identify().await;
        // A refusal leaves the link good; anything else drops it.
        if matches!(out, Ok(_) | Err(LinkError::Refused(_))) {
            *guard = Some(link);
        }
        out.map_err(to_error)
    }

    async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
        let mut out: Vec<Option<Reading>> = vec![None; points.len()];
        let mut targets: Vec<(usize, Target)> = Vec::new();
        for (i, p) in points.iter().enumerate() {
            let known = self
                .targets
                .get(&(p.address.clone(), p.data_type.clone()))
                .copied();
            match known.map_or_else(
                || parse(&p.address, &p.data_type, self.options.xy_radix),
                Ok,
            ) {
                Ok(t) => targets.push((i, t)),
                Err(_) => out[i] = Some(Reading::bad(QualityReason::ConfigError)),
            }
        }
        let mut guard = self.link.lock().await;
        // The link is out of its slot while it works: if this call fails or is cancelled midway,
        // it is dropped, because a late answer would be taken for the next one.
        let Some(mut link) = guard.take() else {
            return Err(ConnectorError::Connect("not connected".into()));
        };
        let spans: Vec<_> = targets.iter().map(|(i, t)| (*i, span(t))).collect();
        let by_index: HashMap<usize, Target> = targets.into_iter().collect();
        // Unused points that may be read to join two, and the most in one batch read.
        let limit = |space: u32| {
            if space >> 8 == 1 {
                (32, MAX_BITS)
            } else {
                (8, MAX_WORDS)
            }
        };
        for block in blocks(&spans, limit) {
            read_block(&mut link, &block, &by_index, &mut out)
                .await
                .map_err(to_error)?;
        }
        *guard = Some(link);
        Ok(out
            .into_iter()
            .map(|r| r.unwrap_or_else(|| Reading::bad(QualityReason::Unknown)))
            .collect())
    }
}

/// The span of a target: the space is the device code, with bit devices marked.
fn span(t: &Target) -> Span {
    Span {
        space: u32::from(t.device.bit) << 8 | u32::from(t.device.code),
        head: t.head,
        len: t.len,
    }
}

fn request(span: Span) -> Request {
    Request {
        code: u8::try_from(span.space & 0xFF).unwrap_or(0),
        bit: span.space >> 8 == 1,
        head: span.head,
        points: span.len,
    }
}

/// Reads one block. When the PLC refuses a block that joined several points, asks for each alone
/// so one bad point does not make its neighbours bad.
async fn read_block(
    link: &mut Link,
    block: &Block,
    targets: &HashMap<usize, Target>,
    out: &mut [Option<Reading>],
) -> Result<(), LinkError> {
    let refused = || Some(Reading::bad(QualityReason::SourceReported));
    match link.read(request(block.span)).await {
        Ok(data) => {
            for (index, offset) in &block.members {
                let data = data
                    .get(usize::try_from(*offset).unwrap_or(usize::MAX)..)
                    .unwrap_or_default();
                out[*index] = targets.get(index).map(|t| value(t, data));
            }
        }
        Err(LinkError::Refused(_)) if block.members.len() > 1 => {
            for (index, _) in &block.members {
                let Some(t) = targets.get(index) else {
                    continue;
                };
                out[*index] = match link.read(request(span(t))).await {
                    Ok(data) => Some(value(t, &data)),
                    Err(LinkError::Refused(_)) => refused(),
                    Err(e) => return Err(e),
                };
            }
        }
        Err(LinkError::Refused(_)) => {
            for (index, _) in &block.members {
                out[*index] = refused();
            }
        }
        Err(e) => return Err(e),
    }
    Ok(())
}

fn value(t: &Target, data: &[u16]) -> Reading {
    t.kind.decode(data, false).map_or_else(
        || Reading::bad(QualityReason::TypeMismatch),
        |v| Reading::good(v, None),
    )
}
