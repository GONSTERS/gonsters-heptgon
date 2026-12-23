//! EtherNet/IP (CIP) connector: reads named tags of Logix and compatible controllers.
//!
//! Requirements: FR-C09, FR-C05 (bad quality, never a made-up value), FR-M07 (no write, no control).
//! The crate has its own small client (ADR-0021) that can build a tag read and nothing else. See
//! `frame`.
//!
//! **Fidelity:** tested against test servers written for this project. Nothing here shows
//! compatibility with a real Rockwell, Omron or Keyence device (`docs/connectors/eip.md`).

mod frame;
mod link;
mod tag;

use std::collections::HashMap;
use std::time::Duration;

use heptgon_connector_sdk::{Capabilities, Connector, ConnectorError, PointSpec, Reading};
use heptgon_core::quality::QualityReason;
use heptgon_core::value::DataType;
use tokio::sync::Mutex;

use link::{Link, LinkError};
use tag::{Tag, decode, parse, reply_size};

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Largest CIP message in either direction that fits unconnected messaging.
const BUDGET: usize = 460;

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EipOptions {
    /// Host name or IP address.
    pub host: String,
    /// TCP port (44818 by default).
    pub port: u16,
    /// Backplane slot of the CPU (`ControlLogix`); `None` to talk to the device itself.
    pub slot: Option<u8>,
    /// Longest wait for connect and for one answer.
    pub timeout: Duration,
}

/// The EtherNet/IP connector.
#[derive(Debug)]
pub struct EipConnector {
    options: EipOptions,
    tags: HashMap<(String, DataType), Tag>,
    link: Mutex<Option<Link>>,
}

impl EipConnector {
    /// Builds the connector and checks every point's tag and type.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the point and the problem.
    pub fn new(options: EipOptions, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        let mut tags = HashMap::new();
        for p in points {
            let t = parse(&p.address, &p.data_type)
                .map_err(|m| ConnectorError::Config(format!("point '{}': {m}", p.id)))?;
            tags.insert((p.address.clone(), p.data_type.clone()), t);
        }
        Ok(Self {
            options,
            tags,
            link: Mutex::new(None),
        })
    }
}

fn to_error(e: LinkError) -> ConnectorError {
    match e {
        LinkError::Timeout => ConnectorError::Timeout("no response from the controller".into()),
        LinkError::Io(m) => ConnectorError::Connect(m),
        LinkError::Protocol(m) => ConnectorError::Protocol(m),
        LinkError::Refused(s) => ConnectorError::Protocol(format!(
            "the controller refused the request (CIP status {s:#04x})"
        )),
    }
}

/// One point of a read call.
struct Wanted {
    index: usize,
    tag: Tag,
    data_type: DataType,
}

/// Groups points so that the request and the expected reply both stay within [`BUDGET`].
fn packets(wanted: &[Wanted]) -> Vec<&[Wanted]> {
    let mut out = Vec::new();
    let (mut start, mut request, mut reply) = (0, 8, 8);
    for (i, w) in wanted.iter().enumerate() {
        let need_request = w.tag.path.len() + 6;
        let need_reply = reply_size(&w.data_type, w.tag.bit.is_some()) + 6;
        if i > start && (request + need_request > BUDGET || reply + need_reply > BUDGET) {
            out.push(&wanted[start..i]);
            (start, request, reply) = (i, 8, 8);
        }
        request += need_request;
        reply += need_reply;
    }
    if start < wanted.len() {
        out.push(&wanted[start..]);
    }
    out
}

impl Connector for EipConnector {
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
        let mut out: Vec<Option<Reading>> = vec![None; points.len()];
        let mut wanted = Vec::new();
        for (index, p) in points.iter().enumerate() {
            let known = self
                .tags
                .get(&(p.address.clone(), p.data_type.clone()))
                .cloned();
            match known.map_or_else(|| parse(&p.address, &p.data_type), Ok) {
                Ok(tag) => wanted.push(Wanted {
                    index,
                    tag,
                    data_type: p.data_type.clone(),
                }),
                Err(_) => out[index] = Some(Reading::bad(QualityReason::ConfigError)),
            }
        }
        let mut guard = self.link.lock().await;
        // Out of its slot while it works: a failed or cancelled exchange drops the link.
        let Some(mut link) = guard.take() else {
            return Err(ConnectorError::Connect("not connected".into()));
        };
        for packet in packets(&wanted) {
            read_packet(&mut link, self.options.slot, packet, &mut out)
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

async fn read_packet(
    link: &mut Link,
    slot: Option<u8>,
    packet: &[Wanted],
    out: &mut [Option<Reading>],
) -> Result<(), LinkError> {
    let paths: Vec<&[u8]> = packet.iter().map(|w| w.tag.path.as_slice()).collect();
    let data = link.send(&frame::read_message(&paths), slot).await?;
    let replies = match frame::parse_read(&data, packet.len()) {
        Ok(r) => r,
        Err(frame::FrameError::Status(_)) => {
            for w in packet {
                out[w.index] = Some(Reading::bad(QualityReason::SourceReported));
            }
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    for (w, reply) in packet.iter().zip(replies) {
        out[w.index] = Some(match reply {
            Ok(data) => decode(&w.tag, &w.data_type, data).map_or_else(
                || Reading::bad(QualityReason::TypeMismatch),
                |v| Reading::good(v, None),
            ),
            Err(_) => Reading::bad(QualityReason::SourceReported),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_stay_within_the_budget_and_keep_every_point() {
        let wanted: Vec<Wanted> = (0..100)
            .map(|index| Wanted {
                index,
                tag: parse(&format!("SomeRatherLongTagName_{index}"), &DataType::String)
                    .unwrap_or_else(|e| unreachable!("{e}")),
                data_type: DataType::String,
            })
            .collect();
        let p = packets(&wanted);
        assert!(p.len() > 1);
        for packet in &p {
            let paths: Vec<&[u8]> = packet.iter().map(|w| w.tag.path.as_slice()).collect();
            assert!(frame::read_message(&paths).len() <= BUDGET);
        }
        assert_eq!(p.iter().map(|p| p.len()).sum::<usize>(), 100);
    }
}
