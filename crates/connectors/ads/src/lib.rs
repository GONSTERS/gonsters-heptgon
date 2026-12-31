//! Beckhoff TwinCAT connector over ADS (AMS/TCP): reads PLC variables by symbol name.
//!
//! Requirements: FR-C09, FR-C05 (bad quality, never a made-up value), FR-M07 (no write, no control).
//! The crate has its own small client (ADR-0022) that can look up a symbol and read, and nothing
//! else. See `frame`.
//!
//! **Fidelity:** tested against test servers. Nothing here shows compatibility with a real
//! TwinCAT system (`docs/connectors/ads.md`).

mod frame;
#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub mod fuzz;
mod link;

use std::time::Duration;

use heptgon_connector_sdk::{
    BrowseNode, Capabilities, Connector, ConnectorError, Identity, PointSpec, Reading,
};
use heptgon_core::quality::QualityReason;
use heptgon_core::value::DataType;
use tokio::sync::Mutex;

use frame::{Symbol, decode, parse_sum};
use link::{Link, LinkError};

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Most symbols in one sum read (ADS advises at most 500).
const MAX_ITEMS: usize = 200;
/// Most value bytes in one sum read.
const MAX_BYTES: u32 = 16 * 1024;
/// Largest single variable we read.
const MAX_SIZE: u32 = 256;
/// ADS codes that say a looked-up address is no longer valid (symbol not found, version changed).
const STALE: [u32; 3] = [0x702, 0x710, 0x711];

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdsOptions {
    /// Host name or IP address.
    pub host: String,
    /// TCP port (48898 by default).
    pub port: u16,
    /// AMS net id of the PLC.
    pub target_net_id: [u8; 6],
    /// ADS port of the PLC runtime (851 `TwinCAT` 3, 801 `TwinCAT` 2).
    pub target_port: u16,
    /// Own AMS net id, as entered in the PLC's route; from the IP address when not set.
    pub source_net_id: Option<[u8; 6]>,
    /// Longest wait for connect and for one answer.
    pub timeout: Duration,
}

/// The ADS connector.
#[derive(Debug)]
pub struct AdsConnector {
    options: AdsOptions,
    link: Mutex<Option<Link>>,
}

/// Most symbols a browse reports.
const MAX_NODES: usize = 2000;

fn name_ok(name: &str) -> bool {
    (1..=255).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.[],".contains(c))
}

impl AdsConnector {
    /// Builds the connector and checks every point's symbol name.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the point and the problem.
    pub fn new(options: AdsOptions, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        if let Some(p) = points.iter().find(|p| !name_ok(&p.address)) {
            return Err(ConnectorError::Config(format!(
                "point '{}': '{}' is not a symbol name such as MAIN.speed",
                p.id, p.address
            )));
        }
        Ok(Self {
            options,
            link: Mutex::new(None),
        })
    }
}

fn to_error(e: LinkError) -> ConnectorError {
    match e {
        LinkError::Timeout => ConnectorError::Timeout("no response from the PLC".into()),
        LinkError::Io(m) => ConnectorError::Connect(m),
        LinkError::Protocol(m) => ConnectorError::Protocol(m),
        LinkError::Refused(c) => {
            ConnectorError::Protocol(format!("the PLC refused the request (ADS error {c:#x})"))
        }
    }
}

impl Connector for AdsConnector {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            browse: true,
            read: true,
            subscribe: false,
            batch: true,
            data_types: vec![
                DataType::Bool,
                DataType::Int8,
                DataType::UInt8,
                DataType::Int16,
                DataType::UInt16,
                DataType::Int32,
                DataType::UInt32,
                DataType::Int64,
                DataType::UInt64,
                DataType::Float32,
                DataType::Float64,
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

    async fn browse(&mut self) -> Result<Vec<BrowseNode>, ConnectorError> {
        let guard = self.link.get_mut();
        let Some(mut link) = guard.take() else {
            return Err(ConnectorError::Connect("not connected".into()));
        };
        let listed = link.upload().await.map_err(to_error)?;
        *guard = Some(link);
        let symbols = frame::parse_upload(&listed).map_err(|e| to_error(e.into()))?;
        Ok(symbols
            .into_iter()
            .filter(|s| s.size <= MAX_SIZE && name_ok(&s.name))
            .filter_map(|s| {
                Some(BrowseNode {
                    data_type: Some(frame::point_type(s.kind)?),
                    address: s.name.clone(),
                    name: s.name,
                })
            })
            .take(MAX_NODES)
            .collect())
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
        let mut guard = self.link.lock().await;
        // Out of its slot while it works: a failed or cancelled exchange drops the link.
        let Some(mut link) = guard.take() else {
            return Err(ConnectorError::Connect("not connected".into()));
        };
        let out = read_all(&mut link, points).await.map_err(to_error)?;
        *guard = Some(link);
        Ok(out)
    }
}

async fn read_all(link: &mut Link, points: &[PointSpec]) -> Result<Vec<Reading>, LinkError> {
    let mut out = vec![Reading::bad(QualityReason::Unknown); points.len()];
    let mut known: Vec<(usize, Symbol)> = Vec::new();
    for (i, p) in points.iter().enumerate() {
        if !name_ok(&p.address) {
            out[i] = Reading::bad(QualityReason::ConfigError);
            continue;
        }
        match link.lookup(&p.address).await {
            Ok(s) if s.size <= MAX_SIZE => known.push((i, s)),
            Ok(_) => out[i] = Reading::bad(QualityReason::TypeMismatch),
            Err(LinkError::Refused(_)) => out[i] = Reading::bad(QualityReason::SourceReported),
            Err(e) => return Err(e),
        }
    }
    let mut start = 0;
    while start < known.len() {
        let mut bytes = 0;
        let count = known[start..]
            .iter()
            .take(MAX_ITEMS)
            .take_while(|(_, s)| {
                bytes += s.size;
                bytes <= MAX_BYTES
            })
            .count()
            .max(1);
        let chunk = &known[start..start + count];
        start += count;
        let symbols: Vec<Symbol> = chunk.iter().map(|(_, s)| *s).collect();
        let payload = match link.sum_read(&symbols).await {
            Ok(p) => p,
            Err(LinkError::Refused(_)) => {
                link.symbols.clear();
                for (i, _) in chunk {
                    out[*i] = Reading::bad(QualityReason::SourceReported);
                }
                continue;
            }
            Err(e) => return Err(e),
        };
        for ((i, s), value) in chunk.iter().zip(parse_sum(&payload, &symbols)?) {
            out[*i] = match value {
                Ok(data) => decode(s.kind, &points[*i].data_type, data).map_or_else(
                    || Reading::bad(QualityReason::TypeMismatch),
                    |v| Reading::good(v, None),
                ),
                Err(code) => {
                    // The PLC program changed: look the symbol up again next time.
                    if STALE.contains(&code) {
                        link.symbols.remove(&points[*i].address);
                    }
                    Reading::bad(QualityReason::SourceReported)
                }
            };
        }
    }
    Ok(out)
}
