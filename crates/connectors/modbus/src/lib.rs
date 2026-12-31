//! Modbus connector: coils, discrete inputs, input and holding registers, with explicit byte and
//! word order (read-only).
//!
//! Requirements: FR-C06 (see `docs/PRD.md`), FR-M07 (no write path), FR-C05 (bad quality, never a
//! made-up value). Function codes 1 to 4 only: the internal `Func` type has no other variants, so no write
//! or control request can be built. Addressing: see `address`. Byte and word order: see `codec`.
//!
//! **Fidelity:** tested against a `pymodbus` server and an in-process server. Real devices differ
//! in exception codes, timing, block limits and word order (`docs/connectors/modbus.md`).

mod address;
mod codec;
mod frame;
#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub mod fuzz;
mod link;
mod plan;
mod rtu;

use std::collections::HashMap;
use std::time::Duration;

use heptgon_connector_sdk::{
    Capabilities, Connector, ConnectorError, Identity, PointSpec, Reading,
};
use heptgon_core::quality::QualityReason;
use heptgon_core::value::DataType;
use tokio::sync::Mutex;

pub use codec::Endian;
pub use rtu::Parity;

use address::{Target, parse};
use frame::Func;
use link::{Link, LinkError};
use plan::{Block, Limits, plan};

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// How to reach the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transport {
    /// Modbus TCP.
    Tcp {
        /// Host name or IP address.
        host: String,
        /// TCP port (502 by default).
        port: u16,
    },
    /// Modbus RTU on a serial device.
    Rtu {
        /// Absolute path of the device, for example `/dev/ttyUSB0`.
        device: String,
        /// Baud rate.
        baud: u32,
        /// Parity.
        parity: Parity,
        /// Stop bits, 1 or 2.
        stop_bits: u8,
    },
}

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModbusOptions {
    /// How to reach the device.
    pub transport: Transport,
    /// Unit (slave) id.
    pub unit_id: u8,
    /// Byte order inside a 16-bit register.
    pub byte_order: Endian,
    /// Order of the registers of a 32 or 64 bit value.
    pub word_order: Endian,
    /// 0 or 1: whether the device manual counts addresses from 0 or from 1.
    pub address_base: u8,
    /// Most registers in one read (at most 125).
    pub max_registers_per_read: u16,
    /// Most coils in one read (at most 2000).
    pub max_coils_per_read: u16,
    /// Unused registers that may be read to join two blocks.
    pub max_gap: u16,
    /// Longest wait for connect and for one response.
    pub timeout: Duration,
}

/// The Modbus connector.
#[derive(Debug)]
pub struct ModbusConnector {
    options: ModbusOptions,
    /// Parsed targets of the configured points, by `(address, type)`; checked at build time.
    targets: HashMap<(String, DataType), Target>,
    link: Mutex<Option<Link>>,
}

impl ModbusConnector {
    /// Builds the connector and checks every point's address and type, so a wrong address is
    /// reported before anything starts.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the point and the problem.
    pub fn new(options: ModbusOptions, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        if options.address_base > 1 {
            return Err(ConnectorError::Config("address_base must be 0 or 1".into()));
        }
        let mut targets = HashMap::new();
        for p in points {
            let t = parse(&p.address, &p.data_type, options.address_base)
                .map_err(|m| ConnectorError::Config(format!("point '{}': {m}", p.id)))?;
            let limit = if t.area.is_bit() {
                options.max_coils_per_read
            } else {
                options.max_registers_per_read
            };
            if t.width > limit {
                return Err(ConnectorError::Config(format!(
                    "point '{}' needs {} units but a read may carry {limit}",
                    p.id, t.width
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

    fn limits(&self) -> Limits {
        Limits {
            max_registers: self.options.max_registers_per_read,
            max_coils: self.options.max_coils_per_read,
            max_gap: self.options.max_gap,
        }
    }

    /// Reads one block. `Ok(Err(code))` is an exception answer: the link is fine.
    async fn read_block(link: &mut Link, block: &Block) -> Result<Result<Vec<u16>, u8>, LinkError> {
        let f = match block.area {
            address::Area::Coil => Func::Coils,
            address::Area::Discrete => Func::DiscreteInputs,
            address::Area::Holding => Func::HoldingRegisters,
            address::Area::Input => Func::InputRegisters,
        };
        match link.exchange(f, block.start, block.count).await {
            Ok(data) => Ok(Ok(data.into_words())),
            Err(LinkError::Exception(c)) => Ok(Err(c)),
            Err(e) => Err(e),
        }
    }
}

fn to_error(e: LinkError) -> ConnectorError {
    match e {
        LinkError::Timeout => ConnectorError::Timeout("no response from the device".into()),
        LinkError::Io(m) => ConnectorError::Connect(m),
        LinkError::Protocol(m) => ConnectorError::Protocol(m),
        LinkError::Exception(c) => ConnectorError::Protocol(format!("unexpected exception {c}")),
    }
}

impl Connector for ModbusConnector {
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
                DataType::Int64,
                DataType::UInt64,
                DataType::Float32,
                DataType::Float64,
                DataType::String,
            ],
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        let o = &self.options;
        let link = match &o.transport {
            Transport::Tcp { host, port } => {
                Link::connect_tcp(host, *port, o.unit_id, o.timeout).await
            }
            Transport::Rtu {
                device,
                baud,
                parity,
                stop_bits,
            } => Link::open_rtu(
                &rtu::Line {
                    device: device.clone(),
                    baud: *baud,
                    parity: *parity,
                    stop_bits: *stop_bits,
                },
                o.unit_id,
                o.timeout,
            ),
        }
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
        let Link::Tcp(tcp) = &mut link else {
            *guard = Some(link);
            return Err(ConnectorError::Unsupported(
                "identify on a serial line".into(),
            ));
        };
        let out = tcp.identify().await;
        if matches!(out, Ok(_) | Err(LinkError::Exception(_))) {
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
            match known.map_or_else(
                || parse(&p.address, &p.data_type, self.options.address_base),
                Ok,
            ) {
                Ok(t) => targets.push((i, t)),
                Err(_) => out[i] = Some(Reading::bad(QualityReason::ConfigError)),
            }
        }
        let blocks = plan(&targets, self.limits());
        let by_index: HashMap<usize, &Target> = targets.iter().map(|(i, t)| (*i, t)).collect();
        let mut guard = self.link.lock().await;
        // Taken out for the read: a read that is given up drops the link, so that its late answer
        // cannot be taken for the answer to the next one.
        let Some(mut link) = guard.take() else {
            return Err(ConnectorError::Connect("not connected".into()));
        };
        let result = self
            .read_blocks(&mut link, &blocks, &by_index, &mut out)
            .await;
        if let Err(e) = result {
            // Timeout, socket error or a broken frame: the stream may be out of step.
            link.close().await;
            return Err(to_error(e));
        }
        *guard = Some(link);
        Ok(out
            .into_iter()
            .map(|r| r.unwrap_or_else(|| Reading::bad(QualityReason::Unknown)))
            .collect())
    }
}

impl ModbusConnector {
    async fn read_blocks(
        &self,
        link: &mut Link,
        blocks: &[Block],
        by_index: &HashMap<usize, &Target>,
        out: &mut [Option<Reading>],
    ) -> Result<(), LinkError> {
        for block in blocks {
            match Self::read_block(link, block).await? {
                Ok(words) => self.fill(block, &words, by_index, out),
                Err(_) if block.members.len() > 1 => {
                    // One refused point must not make its neighbours bad: read them one by one.
                    for m in &block.members {
                        let single = Block {
                            area: block.area,
                            start: block.start + m.offset,
                            count: m.width,
                            members: vec![plan::Member { offset: 0, ..*m }],
                        };
                        match Self::read_block(link, &single).await? {
                            Ok(words) => self.fill(&single, &words, by_index, out),
                            Err(_) => {
                                out[m.index] = Some(Reading::bad(QualityReason::SourceReported))
                            }
                        }
                    }
                }
                Err(_) => {
                    for m in &block.members {
                        out[m.index] = Some(Reading::bad(QualityReason::SourceReported));
                    }
                }
            }
        }
        Ok(())
    }

    fn fill(
        &self,
        block: &Block,
        words: &[u16],
        by_index: &HashMap<usize, &Target>,
        out: &mut [Option<Reading>],
    ) {
        for m in &block.members {
            let lo = usize::from(m.offset);
            let hi = lo + usize::from(m.width);
            let (Some(slice), Some(target)) = (words.get(lo..hi), by_index.get(&m.index)) else {
                out[m.index] = Some(Reading::bad(QualityReason::Unknown));
                continue;
            };
            out[m.index] = Some(
                codec::decode(
                    target,
                    slice,
                    self.options.byte_order,
                    self.options.word_order,
                )
                .map_or_else(
                    |_| Reading::bad(QualityReason::TypeMismatch),
                    |v| Reading::good(v, None),
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_name_is_set() {
        assert_eq!(CRATE_NAME, "heptgon-connector-modbus");
    }
}
