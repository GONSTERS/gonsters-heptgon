//! BACnet/IP connector: reads present value and status flags of objects.
//!
//! Requirements: FR-C09, FR-C05 (bad quality, never a made-up value), FR-M07 (no write, no device
//! control). The crate has its own small client (ADR-0024) that can read properties and nothing
//! else. See `frame`.
//!
//! Addresses are `object-type:instance`, such as `analog-input:1` or `ai:1`.
//!
//! **Fidelity:** tested against test servers. Nothing here shows compatibility with a real BACnet
//! device (`docs/connectors/bacnet.md`).

mod frame;
#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub mod fuzz;

use std::time::Duration;

use heptgon_connector_sdk::{Capabilities, Connector, ConnectorError, PointSpec, Reading};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::DataType;
use tokio::net::{UdpSocket, lookup_host};
use tokio::sync::Mutex;
use tokio::time::timeout;

use frame::{Object, Reply};

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Times a request is sent before the device counts as silent.
const ATTEMPTS: u32 = 2;

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacnetOptions {
    /// Host name or IP address of the device.
    pub host: String,
    /// UDP port (47808 by default).
    pub port: u16,
    /// Longest wait for one answer, repeats included.
    pub timeout: Duration,
}

#[derive(Debug)]
struct Link {
    socket: UdpSocket,
    wait: Duration,
    invoke: u8,
}

/// The BACnet/IP connector.
#[derive(Debug)]
pub struct BacnetConnector {
    options: BacnetOptions,
    link: Mutex<Option<Link>>,
}

const TYPES: [(&str, &str, u32); 9] = [
    ("analog-input", "ai", 0),
    ("analog-output", "ao", 1),
    ("analog-value", "av", 2),
    ("binary-input", "bi", 3),
    ("binary-output", "bo", 4),
    ("binary-value", "bv", 5),
    ("multi-state-input", "mi", 13),
    ("multi-state-output", "mo", 14),
    ("multi-state-value", "mv", 19),
];

fn object(address: &str) -> Option<Object> {
    let lower = address.trim().to_ascii_lowercase();
    let (kind, instance) = lower.split_once(':')?;
    let kind = TYPES.iter().find(|t| t.0 == kind || t.1 == kind)?.2;
    let instance = instance.parse().ok().filter(|i| *i < 0x3F_FFFF)?;
    Some(Object { kind, instance })
}

impl BacnetConnector {
    /// Builds the connector and checks every point's address.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the point and the problem.
    pub fn new(options: BacnetOptions, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        if let Some(p) = points.iter().find(|p| object(&p.address).is_none()) {
            return Err(ConnectorError::Config(format!(
                "point '{}': '{}' is not an object such as analog-input:1 or bv:3",
                p.id, p.address
            )));
        }
        Ok(Self {
            options,
            link: Mutex::new(None),
        })
    }
}

fn io(e: &std::io::Error) -> ConnectorError {
    ConnectorError::Connect(e.kind().to_string())
}

impl Link {
    /// Sends a request (again once, UDP loses datagrams) and waits for its answer. Returns the
    /// service data, or `None` when the device refused.
    async fn ask(
        &mut self,
        build: impl Fn(u8) -> Vec<u8>,
    ) -> Result<Option<Vec<u8>>, ConnectorError> {
        self.invoke = self.invoke.wrapping_add(1);
        let (invoke, request) = (self.invoke, build(self.invoke));
        let mut buf = [0u8; frame::MAX_DATAGRAM];
        for _ in 0..ATTEMPTS {
            self.socket.send(&request).await.map_err(|e| io(&e))?;
            let answer = timeout(self.wait / ATTEMPTS, async {
                loop {
                    let n = self.socket.recv(&mut buf).await.map_err(|e| io(&e))?;
                    match frame::parse(&buf[..n], invoke) {
                        Some(Reply::Ack(data)) => return Ok(Some(data.to_vec())),
                        Some(Reply::Refused) => return Ok(None),
                        // Another datagram, such as a late answer: keep waiting.
                        None => {}
                    }
                }
            })
            .await;
            if let Ok(answer) = answer {
                return answer;
            }
        }
        Err(ConnectorError::Timeout("no answer from the device".into()))
    }
}

fn reading(data: &[u8], wanted: Object, ty: &DataType) -> Option<Reading> {
    let read = frame::parse_values(data, wanted)?;
    let Some(value) = read.value else {
        return Some(Reading::bad(QualityReason::SourceReported));
    };
    if read.flags & frame::FAULT != 0 {
        return Some(Reading::bad(QualityReason::SourceReported));
    }
    let Some(value) = frame::decode(value, ty) else {
        return Some(Reading::bad(QualityReason::TypeMismatch));
    };
    let mut r = Reading::good(value, None);
    if read.flags & (frame::OVERRIDDEN | frame::OUT_OF_SERVICE) != 0 {
        r.quality = Quality::Uncertain;
        r.reason = Some(QualityReason::SourceReported);
    }
    Some(r)
}

impl Connector for BacnetConnector {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            browse: false,
            read: true,
            subscribe: false,
            batch: false,
            data_types: vec![
                DataType::Bool,
                DataType::Int32,
                DataType::UInt32,
                DataType::Float32,
                DataType::Float64,
                DataType::String,
            ],
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        self.disconnect().await;
        let o = &self.options;
        let peer = lookup_host((o.host.as_str(), o.port))
            .await
            .map_err(|e| io(&e))?
            .next()
            .ok_or_else(|| ConnectorError::Connect("host has no address".into()))?;
        let local = if peer.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        };
        let socket = UdpSocket::bind(local).await.map_err(|e| io(&e))?;
        socket.connect(peer).await.map_err(|e| io(&e))?;
        let mut link = Link {
            socket,
            wait: o.timeout,
            invoke: 0,
        };
        // UDP has no connection: any answer, a refusal too, shows the device is there.
        link.ask(frame::probe).await?;
        *self.link.get_mut() = Some(link);
        Ok(())
    }

    async fn disconnect(&mut self) {
        self.link.get_mut().take();
    }

    async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
        let mut guard = self.link.lock().await;
        let Some(mut link) = guard.take() else {
            return Err(ConnectorError::Connect("not connected".into()));
        };
        let mut out = Vec::with_capacity(points.len());
        for p in points {
            let Some(wanted) = object(&p.address) else {
                out.push(Reading::bad(QualityReason::ConfigError));
                continue;
            };
            out.push(match link.ask(|i| frame::read_value(i, wanted)).await? {
                None => Reading::bad(QualityReason::SourceReported),
                Some(data) => reading(&data, wanted, &p.data_type)
                    .ok_or_else(|| ConnectorError::Protocol("malformed answer".into()))?,
            });
        }
        *guard = Some(link);
        Ok(out)
    }
}
