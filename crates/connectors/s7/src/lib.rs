//! Siemens S7comm connector: DB, M, I and Q reads with PDU-aware block planning (read-only).
//!
//! Requirements: FR-C06 (see `docs/PRD.md`), FR-C05 (bad quality, never a made-up value), FR-M07
//! (no write, no PLC control). The crate has its own small client (ADR-0018): it can build a COTP
//! connection request, S7 setup communication and S7 read variable, and nothing else. See `frame`.
//!
//! Addresses: see `address` (`DB10.DBD4`, `M20.0`, `IW4`, `DB2.DBB10/16` for a text).
//!
//! **Fidelity:** tested against the Snap7 server and an in-process server. S7-1200/1500 with
//! optimised block access, or without PUT/GET enabled, cannot be read by absolute address; nothing
//! here shows compatibility with a real PLC (`docs/connectors/s7.md`).

mod address;
mod frame;
#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub mod fuzz;
mod link;
mod plan;

use std::collections::HashMap;
use std::time::Duration;

use heptgon_connector_sdk::{
    Capabilities, Connector, ConnectorError, Identity, PointSpec, Reading,
};
use heptgon_core::quality::QualityReason;
use heptgon_core::value::DataType;
use tokio::sync::Mutex;

use address::{Target, decode, parse};
use link::{Link, LinkError};
use plan::{Block, blocks, max_block, requests};

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S7Options {
    /// Host name or IP address.
    pub host: String,
    /// TCP port (102 by default).
    pub port: u16,
    /// Rack, 0 to 7.
    pub rack: u8,
    /// Slot, 0 to 31.
    pub slot: u8,
    /// PDU size to ask for (the device may lower it).
    pub pdu_size: u16,
    /// Longest wait for connect and for one answer.
    pub timeout: Duration,
}

/// The S7 connector.
#[derive(Debug)]
pub struct S7Connector {
    options: S7Options,
    /// Parsed targets of the configured points, by `(address, type)`; checked at build time.
    targets: HashMap<(String, DataType), Target>,
    link: Mutex<Option<Link>>,
}

impl S7Connector {
    /// Builds the connector and checks the settings and every point's address and type.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the point and the problem.
    pub fn new(options: S7Options, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        if options.rack > 7 || options.slot > 31 {
            return Err(ConnectorError::Config(
                "rack is 0 to 7, slot 0 to 31".into(),
            ));
        }
        if !(240..=960).contains(&options.pdu_size) {
            return Err(ConnectorError::Config("pdu_size is 240 to 960".into()));
        }
        let mut targets = HashMap::new();
        for p in points {
            let t = parse(&p.address, &p.data_type)
                .map_err(|m| ConnectorError::Config(format!("point '{}': {m}", p.id)))?;
            if usize::from(t.len) > max_block(usize::from(options.pdu_size)) {
                return Err(ConnectorError::Config(format!(
                    "point '{}' needs {} bytes but a PDU of {} carries {}",
                    p.id,
                    t.len,
                    options.pdu_size,
                    max_block(usize::from(options.pdu_size))
                )));
            }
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
        LinkError::Refused { class, code } => ConnectorError::Protocol(format!(
            "the PLC refused the request ({class:#04x}/{code:#04x})"
        )),
    }
}

impl Connector for S7Connector {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            browse: false,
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
                DataType::Float32,
                DataType::String,
            ],
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        self.disconnect().await;
        let o = &self.options;
        let link = Link::connect(&o.host, o.port, o.rack, o.slot, o.pdu_size, o.timeout)
            .await
            .map_err(to_error)?;
        // A point that does not fit the PDU the device agreed to can never be read: say so now.
        let limit = max_block(link.pdu());
        if let Some(((address, _), t)) = self
            .targets
            .iter()
            .find(|(_, t)| usize::from(t.len) > limit)
        {
            let message = format!(
                "point at '{address}' needs {} bytes but the PLC agreed to a PDU of {} (room for {limit})",
                t.len,
                link.pdu()
            );
            link.close().await;
            // Not a permanent error: whoever answers once in place of the PLC could stop the
            // connection for good with it.
            return Err(ConnectorError::Protocol(message));
        }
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
        if matches!(out, Ok(_) | Err(LinkError::Refused { .. })) {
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
                .cloned();
            match known.map_or_else(|| parse(&p.address, &p.data_type), Ok) {
                Ok(t) => targets.push((i, t)),
                Err(_) => out[i] = Some(Reading::bad(QualityReason::ConfigError)),
            }
        }
        let mut guard = self.link.lock().await;
        let Some(link) = guard.as_mut() else {
            return Err(ConnectorError::Connect("not connected".into()));
        };
        let by_index: HashMap<usize, &Target> = targets.iter().map(|(i, t)| (*i, t)).collect();
        let result = read_all(link, &targets, &by_index, &mut out).await;
        if let Err(e) = result {
            // Timeout, socket error or a broken frame: the stream may be out of step.
            if let Some(l) = guard.take() {
                l.close().await;
            }
            return Err(to_error(e));
        }
        Ok(out
            .into_iter()
            .map(|r| r.unwrap_or_else(|| Reading::bad(QualityReason::Unknown)))
            .collect())
    }
}

async fn read_all(
    link: &mut Link,
    targets: &[(usize, Target)],
    by_index: &HashMap<usize, &Target>,
    out: &mut [Option<Reading>],
) -> Result<(), LinkError> {
    let limit = max_block(link.pdu());
    let (fit, too_long): (Vec<_>, Vec<_>) = targets
        .iter()
        .cloned()
        .partition(|(_, t)| usize::from(t.len) <= limit);
    for (i, _) in too_long {
        out[i] = Some(Reading::bad(QualityReason::ConfigError));
    }
    let blocks = blocks(&fit, limit);
    for request in requests(&blocks, link.pdu()) {
        let items: Vec<_> = request.iter().map(|i| blocks[*i].item()).collect();
        match link.read(&items).await {
            Ok(results) => {
                for (bi, result) in request.iter().zip(results) {
                    match result {
                        Ok(bytes) => fill(&blocks[*bi], &bytes, by_index, out),
                        Err(_) => refuse(link, &blocks[*bi], by_index, out).await?,
                    }
                }
            }
            Err(LinkError::Refused { .. }) => {
                for bi in &request {
                    for m in &blocks[*bi].members {
                        out[m.index] = Some(Reading::bad(QualityReason::SourceReported));
                    }
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// An item the PLC refused. When the block joined several points, ask for each alone so one bad
/// point does not make its neighbours bad.
async fn refuse(
    link: &mut Link,
    block: &Block,
    by_index: &HashMap<usize, &Target>,
    out: &mut [Option<Reading>],
) -> Result<(), LinkError> {
    for m in &block.members {
        let Some(t) = by_index.get(&m.index) else {
            continue;
        };
        if block.members.len() == 1 {
            out[m.index] = Some(Reading::bad(QualityReason::SourceReported));
            continue;
        }
        let item = frame::Item {
            area: t.area,
            byte: t.byte,
            len: t.len,
        };
        match link.read(&[item]).await {
            Ok(mut r) => match r.pop() {
                Some(Ok(bytes)) => out[m.index] = Some(value(t, &bytes)),
                _ => out[m.index] = Some(Reading::bad(QualityReason::SourceReported)),
            },
            Err(LinkError::Refused { .. }) => {
                out[m.index] = Some(Reading::bad(QualityReason::SourceReported));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn value(t: &Target, bytes: &[u8]) -> Reading {
    decode(t, bytes).map_or_else(
        |()| Reading::bad(QualityReason::TypeMismatch),
        |v| Reading::good(v, None),
    )
}

fn fill(
    block: &Block,
    bytes: &[u8],
    by_index: &HashMap<usize, &Target>,
    out: &mut [Option<Reading>],
) {
    for m in &block.members {
        let (Some(t), Some(slice)) = (by_index.get(&m.index), bytes.get(m.offset..)) else {
            out[m.index] = Some(Reading::bad(QualityReason::Unknown));
            continue;
        };
        out[m.index] = Some(value(t, slice));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_name_is_set() {
        assert_eq!(CRATE_NAME, "heptgon-connector-s7");
    }
}
