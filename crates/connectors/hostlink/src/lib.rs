//! Keyence KV Host Link (upper link) connector over TCP, consecutive reads only.
//!
//! Requirements: FR-C09, FR-C05 (bad quality, never a made-up value), FR-M07 (no write, no PLC
//! control). The crate has its own small client (ADR-0035) that can build `RDS` and nothing else.
//!
//! **Fidelity:** tested against test servers written for this project. Nothing here shows
//! compatibility with a real Keyence device (`docs/connectors/hostlink.md`).

mod address;
mod frame;
#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub mod fuzz;
mod link;

use std::collections::HashMap;
use std::time::Duration;

use heptgon_connector_sdk::{Capabilities, Connector, ConnectorError, PointSpec, Reading};
use heptgon_connector_words::{Block, Span, blocks};
use heptgon_core::quality::QualityReason;
use heptgon_core::value::DataType;
use tokio::sync::Mutex;

use address::{DEVICES, Target, parse, text};
use link::{Link, LinkError};

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostlinkOptions {
    /// Host name or IP address.
    pub host: String,
    /// Port (8501 by default).
    pub port: u16,
    /// Longest wait for connect and for one answer.
    pub timeout: Duration,
    /// `Some`: a serial line; `host` and `port` are then not used.
    pub serial: Option<heptgon_serial::Line>,
}

/// The Host Link connector.
#[derive(Debug)]
pub struct HostlinkConnector {
    options: HostlinkOptions,
    targets: HashMap<(String, DataType), Target>,
    link: Mutex<Option<Link>>,
}

impl HostlinkConnector {
    /// Builds the connector and checks every point's address and type.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the point and the problem.
    pub fn new(options: HostlinkOptions, points: &[PointSpec]) -> Result<Self, ConnectorError> {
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
        LinkError::Refused(code) => {
            ConnectorError::Protocol(format!("the PLC refused the request (E{code})"))
        }
    }
}

impl Connector for HostlinkConnector {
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
            ],
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        self.disconnect().await;
        let o = &self.options;
        let link = Link::connect(o.serial.as_ref(), &o.host, o.port, o.timeout)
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
                    let space = u32::try_from(t.device).unwrap_or(u32::MAX);
                    let len = t.kind.width();
                    spans.push((
                        i,
                        Span {
                            space,
                            head: t.head,
                            len,
                        },
                    ));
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
        // Unused points that may be read to join two, and the most in one read.
        let limit = |space: u32| {
            DEVICES
                .get(space as usize)
                .map_or((0, 1), |d| (if d.bit { 32 } else { 8 }, d.max))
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

async fn read_span(link: &mut Link, span: Span) -> Result<Vec<u16>, LinkError> {
    let Some(d) = DEVICES.get(span.space as usize) else {
        return Err(LinkError::Protocol("unknown device".into()));
    };
    link.read(d.name, &text(d.number, span.head), d.bit, span.len)
        .await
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
    match read_span(link, block.span).await {
        Ok(data) => {
            for (index, offset) in &block.members {
                let data = data.get(*offset as usize..).unwrap_or_default();
                out[*index] = targets.get(index).map(|t| value(t, data));
            }
        }
        Err(LinkError::Refused(_)) if block.members.len() > 1 => {
            for (index, _) in &block.members {
                let Some(t) = targets.get(index) else {
                    continue;
                };
                let span = Span {
                    head: t.head,
                    len: t.kind.width(),
                    ..block.span
                };
                out[*index] = match read_span(link, span).await {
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
