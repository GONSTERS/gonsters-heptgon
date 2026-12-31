//! Omron FINS connector (CS, CJ, CP memory areas) over TCP or UDP, memory area reads only.
//!
//! Requirements: FR-C09, FR-C05 (bad quality, never a made-up value), FR-M07 (no write, no PLC
//! control). The crate has its own small client (ADR-0020) that can build a Memory Area Read and
//! nothing else. See `frame`.
//!
//! **Fidelity:** tested against test servers written for this project. Nothing here shows
//! compatibility with a real Omron device (`docs/connectors/fins.md`).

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

use address::{Target, parse};
use frame::{MAX_WORDS, Request};
use link::{Link, LinkError};

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Unused words that may be read to join two points.
const GAP: u32 = 8;

/// Which transport carries FINS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Transport {
    /// FINS/TCP.
    #[default]
    Tcp,
    /// FINS/UDP.
    Udp,
}

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinsOptions {
    /// Host name or IP address.
    pub host: String,
    /// Port (9600 by default).
    pub port: u16,
    /// TCP or UDP.
    pub transport: Transport,
    /// Destination network number (0 is the local network).
    pub dest_network: u8,
    /// Destination node; from the handshake (TCP) or the IP address (UDP) when not set.
    pub dest_node: Option<u8>,
    /// Destination unit (0 is the CPU).
    pub dest_unit: u8,
    /// Own node; assigned by the PLC (TCP) or from the IP address (UDP) when not set.
    pub source_node: Option<u8>,
    /// Longest wait for connect and for one answer.
    pub timeout: Duration,
}

/// The FINS connector.
#[derive(Debug)]
pub struct FinsConnector {
    options: FinsOptions,
    targets: HashMap<(String, DataType), Target>,
    link: Mutex<Option<Link>>,
}

impl FinsConnector {
    /// Builds the connector and checks every point's address and type.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the point and the problem.
    pub fn new(options: FinsOptions, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        let mut targets = HashMap::new();
        for p in points {
            let t = parse(&p.address, &p.data_type)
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

impl Connector for FinsConnector {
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
        let link = Link::connect(&self.options).await.map_err(to_error)?;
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
        let mut targets: HashMap<usize, Target> = HashMap::new();
        let mut spans = Vec::new();
        for (i, p) in points.iter().enumerate() {
            let known = self
                .targets
                .get(&(p.address.clone(), p.data_type.clone()))
                .copied();
            match known.map_or_else(|| parse(&p.address, &p.data_type), Ok) {
                Ok(t) => {
                    // A bit is read on its own: its "space" includes word and bit.
                    let (space, head) = if t.kind == heptgon_connector_words::Kind::Bit {
                        (u32::from(t.area), u32::from(t.word) * 16 + u32::from(t.bit))
                    } else {
                        (u32::from(t.area), u32::from(t.word))
                    };
                    let len = t.kind.width();
                    spans.push((i, Span { space, head, len }));
                    targets.insert(i, t);
                }
                Err(_) => out[i] = Some(Reading::bad(QualityReason::ConfigError)),
            }
        }
        let mut guard = self.link.lock().await;
        // Out of its slot while it works: a failed or cancelled exchange drops the link.
        let Some(mut link) = guard.take() else {
            return Err(ConnectorError::Connect("not connected".into()));
        };
        let bit_areas: std::collections::HashSet<u32> = targets
            .values()
            .filter(|t| t.kind == heptgon_connector_words::Kind::Bit)
            .map(|t| u32::from(t.area))
            .collect();
        let limit = |space| {
            if bit_areas.contains(&space) {
                (16, MAX_WORDS)
            } else {
                (GAP, MAX_WORDS)
            }
        };
        for block in blocks(&spans, limit) {
            read_block(&mut link, &block, &targets, &mut out)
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

fn request(span: Span) -> Request {
    let area = u8::try_from(span.space).unwrap_or(0);
    // Word area codes have the top bit set; bit area codes do not.
    let bits = area < 0x80;
    let (word, bit) = if bits {
        (span.head / 16, span.head % 16)
    } else {
        (span.head, 0)
    };
    Request {
        area,
        word: u16::try_from(word).unwrap_or(u16::MAX),
        bit: u8::try_from(bit).unwrap_or(0),
        count: span.len,
        bits,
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
            for (index, offset) in &block.members {
                let Some(t) = targets.get(index) else {
                    continue;
                };
                let span = Span {
                    head: block.span.head + offset,
                    len: t.kind.width(),
                    ..block.span
                };
                out[*index] = match link.read(request(span)).await {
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
    t.kind.decode(data, true).map_or_else(
        || Reading::bad(QualityReason::TypeMismatch),
        |v| Reading::good(v, None),
    )
}
