//! DNP3 connector: a master over TCP that reads static data (class 0).
//!
//! Requirements: FR-C09, FR-C05 (bad quality, never a made-up value), FR-M07 (no control, no
//! write). The crate has its own small client (ADR-0026) that can send READ, CONFIRM and the link
//! acknowledgements, and nothing else.
//!
//! **Fidelity:** tested against its own test outstations only. Nothing here shows compatibility
//! with a real device (`docs/connectors/dnp3.md`).

mod app;
mod frame;
#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub mod fuzz;

use std::collections::HashMap;
use std::time::Duration;

use heptgon_connector_sdk::{Capabilities, Connector, ConnectorError, PointSpec, Reading};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::DataType;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::Mutex;
use tokio::time::timeout;

use app::{Kind, Point};
use heptgon_serial::Port;

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Most bytes of one application fragment.
const MAX_FRAGMENT: usize = 64 * 1024;
/// Most points taken from one answer.
const MAX_POINTS: usize = 100_000;

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dnp3Options {
    /// Host name or IP address of the outstation or gateway.
    pub host: String,
    /// TCP port (20000 by default).
    pub port: u16,
    /// Link address of the outstation.
    pub outstation_address: u16,
    /// Link address of this master.
    pub master_address: u16,
    /// Longest wait for connect and for one whole read.
    pub timeout: Duration,
    /// `Some`: a serial line; `host` and `port` are then not used.
    pub serial: Option<heptgon_serial::Line>,
}

fn io(e: &std::io::Error) -> ConnectorError {
    ConnectorError::Connect(e.kind().to_string())
}

fn protocol(message: &str) -> ConnectorError {
    ConnectorError::Protocol(message.into())
}

#[derive(Debug)]
struct Link {
    stream: Port,
    master: u16,
    outstation: u16,
    sequence: u8,
    transport: u8,
}

impl Link {
    async fn send(&mut self, bytes: &[u8]) -> Result<(), ConnectorError> {
        self.stream.write_all(bytes).await.map_err(|e| io(&e))
    }

    async fn send_fragment(&mut self, fragment: &[u8]) -> Result<(), ConnectorError> {
        for segment in frame::segments(fragment, self.transport) {
            self.transport = self.transport.wrapping_add(1) & 0x3F;
            let f = frame::frame(frame::USER_DATA, self.outstation, self.master, &segment);
            self.send(&f).await?;
        }
        Ok(())
    }

    /// The next transport segment from the outstation; link housekeeping is answered here.
    async fn segment(&mut self) -> Result<Vec<u8>, ConnectorError> {
        loop {
            let mut head = [0u8; frame::HEADER];
            self.stream
                .read_exact(&mut head)
                .await
                .map_err(|e| io(&e))?;
            let h = frame::header(&head).ok_or_else(|| protocol("bad link header"))?;
            let mut body = vec![0u8; h.body_len()];
            self.stream
                .read_exact(&mut body)
                .await
                .map_err(|e| io(&e))?;
            let user = frame::user_data(&body).ok_or_else(|| protocol("bad block CRC"))?;
            if h.destination != self.master || h.source != self.outstation {
                continue;
            }
            // Only frames where the outstation is primary matter.
            if h.control & 0x40 == 0 {
                continue;
            }
            let reply = |control| frame::frame(control, self.outstation, self.master, &[]);
            match h.control & 0x0F {
                // Reset link, test link.
                0 | 2 => {
                    let f = reply(frame::ACK);
                    self.send(&f).await?;
                }
                // Confirmed user data.
                3 => {
                    let f = reply(frame::ACK);
                    self.send(&f).await?;
                    return Ok(user);
                }
                // Unconfirmed user data.
                4 => return Ok(user),
                // Request link status.
                9 => {
                    let f = reply(frame::LINK_STATUS);
                    self.send(&f).await?;
                }
                _ => {}
            }
        }
    }

    /// One application fragment, reassembled.
    async fn fragment(&mut self) -> Result<Vec<u8>, ConnectorError> {
        let mut out = Vec::new();
        let mut next = None;
        loop {
            let segment = self.segment().await?;
            let Some((&head, data)) = segment.split_first() else {
                continue;
            };
            if head & 0x40 != 0 {
                out.clear();
            } else if next != Some(head & 0x3F) {
                return Err(protocol("transport segment out of sequence"));
            }
            next = Some(((head & 0x3F) + 1) & 0x3F);
            out.extend(data);
            if out.len() > MAX_FRAGMENT {
                return Err(protocol("application fragment is too long"));
            }
            if head & 0x80 != 0 {
                return Ok(out);
            }
        }
    }

    /// Sends the class 0 read and collects every fragment of the answer.
    async fn poll(&mut self) -> Result<HashMap<(Kind, u32), Point>, ConnectorError> {
        let sequence = self.sequence;
        self.sequence = (sequence + 1) & 0x0F;
        self.send_fragment(&app::read_class0(sequence)).await?;
        let mut points = HashMap::new();
        let mut expected = sequence;
        let mut first = true;
        loop {
            let fragment = self.fragment().await?;
            let [control, function, rest @ ..] = fragment.as_slice() else {
                return Err(protocol("short application fragment"));
            };
            let (control, function) = (*control, *function);
            if function == app::UNSOLICITED {
                // Not asked for; acknowledge so the outstation can move on.
                if control & app::CON != 0 {
                    self.send_fragment(&app::confirm(control)).await?;
                }
                continue;
            }
            // Two bytes of internal indications, then objects.
            let (Some(iin), true) = (rest.get(..2), function == app::RESPONSE) else {
                return Err(protocol("not a response"));
            };
            if control & 0x0F != expected || (control & app::FIR != 0) != first {
                continue;
            }
            // Function not supported, object unknown, parameter error.
            if iin[1] & 0x07 != 0 {
                return Err(protocol("the outstation refused the read"));
            }
            // Past an unknown object the rest of this fragment is unreadable; its points stay
            // missing and are reported bad.
            app::parse_objects(&rest[2..], &mut points);
            if points.len() > MAX_POINTS {
                return Err(protocol("too many points"));
            }
            if control & app::CON != 0 {
                self.send_fragment(&app::confirm(control)).await?;
            }
            if control & app::FIN != 0 {
                return Ok(points);
            }
            first = false;
            expected = (expected + 1) & 0x0F;
        }
    }
}

/// The DNP3 connector.
#[derive(Debug)]
pub struct Dnp3Connector {
    options: Dnp3Options,
    link: Mutex<Option<Link>>,
}

impl Dnp3Connector {
    /// Builds the connector and checks every point address.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the point.
    pub fn new(options: Dnp3Options, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        if let Some(p) = points
            .iter()
            .find(|p| app::parse_address(&p.address).is_none())
        {
            return Err(ConnectorError::Config(format!(
                "point '{}': '{}' is not an address such as ai:0, bi:1, counter:2, bo:0 or ao:0",
                p.id, p.address
            )));
        }
        Ok(Self {
            options,
            link: Mutex::new(None),
        })
    }
}

fn reading(point: Option<&Point>, ty: &DataType) -> Reading {
    let Some(p) = point else {
        return Reading::bad(QualityReason::SourceReported);
    };
    let quality = match app::quality(p.flags) {
        Ok(q) => q,
        Err(reason) => return Reading::bad(reason),
    };
    let Some(value) = app::convert(p.raw, ty) else {
        return Reading::bad(QualityReason::TypeMismatch);
    };
    let mut out = Reading::good(value, None);
    if quality == Quality::Uncertain {
        out.quality = quality;
        out.reason = Some(QualityReason::SourceReported);
    }
    out
}

impl Connector for Dnp3Connector {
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
                DataType::Int64,
                DataType::UInt32,
                DataType::Float32,
                DataType::Float64,
            ],
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        self.disconnect().await;
        let o = &self.options;
        let stream = timeout(o.timeout, Port::open(o.serial.as_ref(), &o.host, o.port))
            .await
            .map_err(|_| ConnectorError::Timeout("connect".into()))?
            .map_err(|e| io(&e))?;
        let mut link = Link {
            stream,
            master: o.master_address,
            outstation: o.outstation_address,
            sequence: 0,
            transport: 0,
        };
        // A wrong link address shows here rather than at the first read.
        timeout(o.timeout, link.poll())
            .await
            .map_err(|_| ConnectorError::Timeout("no answer to the first read".into()))??;
        *self.link.get_mut() = Some(link);
        Ok(())
    }

    async fn disconnect(&mut self) {
        if let Some(mut link) = self.link.get_mut().take() {
            let _ = link.stream.shutdown().await;
        }
    }

    async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
        let mut guard = self.link.lock().await;
        // Out of its slot while it works: a failed or cancelled exchange drops the link.
        let Some(mut link) = guard.take() else {
            return Err(ConnectorError::Connect("not connected".into()));
        };
        let found = timeout(self.options.timeout, link.poll())
            .await
            .map_err(|_| ConnectorError::Timeout("read".into()))??;
        *guard = Some(link);
        Ok(points
            .iter()
            .map(|p| {
                app::parse_address(&p.address).map_or_else(
                    || Reading::bad(QualityReason::ConfigError),
                    |key| reading(found.get(&key), &p.data_type),
                )
            })
            .collect())
    }
}
