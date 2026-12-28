//! M-Bus connector: reads utility meters through a transparent TCP gateway.
//!
//! Requirements: FR-C09, FR-C05 (bad quality, never a made-up value), FR-M07 (read only). The crate
//! has its own small client (ADR-0028) that can send `SND_NKE` and `REQ_UD2`, and nothing else.
//!
//! **Fidelity:** tested against its own test meters. Nothing here shows compatibility with a real
//! meter or gateway (`docs/connectors/mbus.md`).

mod frame;
#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub mod fuzz;

use std::collections::BTreeSet;
use std::time::Duration;

use heptgon_connector_sdk::{Capabilities, Connector, ConnectorError, PointSpec, Reading};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::time::timeout;

use frame::{Meter, Record};

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MbusOptions {
    /// Host name or IP address of the gateway.
    pub host: String,
    /// TCP port of the gateway.
    pub port: u16,
    /// Longest wait for one whole read; shared between the meters.
    pub timeout: Duration,
}

/// `primary:record`, for example `5:0` for the first record of meter 5.
fn parse_address(text: &str) -> Option<(u8, usize)> {
    let (meter, record) = text.trim().split_once(':')?;
    let meter: u8 = meter.parse().ok()?;
    (1..=250)
        .contains(&meter)
        .then_some((meter, record.parse::<u8>().ok()?.into()))
}

fn io(e: &std::io::Error) -> ConnectorError {
    ConnectorError::Connect(e.kind().to_string())
}

#[derive(Debug)]
struct Link {
    stream: TcpStream,
    /// Meters that have had their link reset, with the next frame count bit.
    seen: std::collections::HashMap<u8, bool>,
}

impl Link {
    /// Drops bytes left over from an answer that came too late.
    fn drain(&self) {
        let mut scratch = [0u8; 512];
        // Bounded: a gateway that never stops sending must not hold the thread.
        for _ in 0..16 {
            if !matches!(self.stream.try_read(&mut scratch), Ok(n) if n > 0) {
                break;
            }
        }
    }

    /// Sends a request and reads one frame. `Ok(None)` is silence or noise from the meter; an
    /// error means the gateway connection is gone.
    async fn exchange(
        &mut self,
        request: &[u8],
        wait: Duration,
    ) -> Result<Option<Vec<u8>>, ConnectorError> {
        self.drain();
        self.stream.write_all(request).await.map_err(|e| io(&e))?;
        let stream = &mut self.stream;
        let answer = timeout(wait, async {
            let mut buf = Vec::new();
            let mut part = [0u8; 512];
            loop {
                match frame::frame_len(&buf) {
                    Some(Err(())) => return Ok(None),
                    Some(Ok(n)) if buf.len() >= n => {
                        buf.truncate(n);
                        return Ok(Some(buf));
                    }
                    _ => {}
                }
                let n = stream.read(&mut part).await.map_err(|e| io(&e))?;
                if n == 0 {
                    return Err(ConnectorError::Connect("gateway closed".into()));
                }
                buf.extend(&part[..n]);
            }
        })
        .await;
        answer.unwrap_or(Ok(None))
    }

    async fn meter(
        &mut self,
        address: u8,
        wait: Duration,
    ) -> Result<Option<Meter>, ConnectorError> {
        let fcb = if let Some(fcb) = self.seen.get(&address) {
            *fcb
        } else {
            let answer = self.exchange(&frame::link_reset(address), wait).await?;
            if answer.as_deref() != Some(&[frame::ACK]) {
                return Ok(None);
            }
            true
        };
        let answer = self
            .exchange(&frame::request_data(address, fcb), wait)
            .await?;
        let meter = answer
            .as_deref()
            .and_then(frame::response)
            .filter(|(from, _, _)| *from == address)
            .and_then(|(_, ci, data)| frame::meter(ci, data));
        if meter.is_some() {
            self.seen.insert(address, !fcb);
        } else {
            // Start over with a link reset next time.
            self.seen.remove(&address);
        }
        Ok(meter)
    }
}

/// The M-Bus connector.
#[derive(Debug)]
pub struct MbusConnector {
    options: MbusOptions,
    link: Mutex<Option<Link>>,
}

impl MbusConnector {
    /// Builds the connector and checks every point address.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the point.
    pub fn new(options: MbusOptions, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        if let Some(p) = points.iter().find(|p| parse_address(&p.address).is_none()) {
            return Err(ConnectorError::Config(format!(
                "point '{}': '{}' is not primary:record such as 5:0 (meter 1 to 250)",
                p.id, p.address
            )));
        }
        Ok(Self {
            options,
            link: Mutex::new(None),
        })
    }
}

fn convert(v: f64, ty: &DataType) -> Option<Value> {
    let whole = v.fract() == 0.0 && v.abs() < 9.0e15;
    Some(match ty {
        DataType::Float64 => Value::F64(v),
        DataType::Float32 => Value::F32(v as f32),
        DataType::Int32 if whole => Value::I32(i32::try_from(v as i64).ok()?),
        DataType::Int64 if whole => Value::I64(v as i64),
        DataType::UInt32 if whole => Value::U32(u32::try_from(v as i64).ok()?),
        DataType::UInt64 if whole => Value::U64(u64::try_from(v as i64).ok()?),
        _ => return None,
    })
}

fn reading(meter: &Meter, record: usize, ty: &DataType) -> Reading {
    let value = match meter.records.get(record) {
        None | Some(Record::Errored) => return Reading::bad(QualityReason::SourceReported),
        Some(Record::Unsupported) => return Reading::bad(QualityReason::TypeMismatch),
        Some(Record::Number(v)) if !v.is_finite() => {
            return Reading::bad(QualityReason::NonFinite);
        }
        Some(Record::Number(v)) => convert(*v, ty),
    };
    let Some(value) = value else {
        return Reading::bad(QualityReason::TypeMismatch);
    };
    let mut out = Reading::good(value, None);
    if meter.trouble {
        out.quality = Quality::Uncertain;
        out.reason = Some(QualityReason::SourceReported);
    }
    out
}

impl Connector for MbusConnector {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            browse: false,
            read: true,
            subscribe: false,
            batch: true,
            data_types: vec![
                DataType::Int32,
                DataType::Int64,
                DataType::UInt32,
                DataType::UInt64,
                DataType::Float32,
                DataType::Float64,
            ],
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        self.disconnect().await;
        let o = &self.options;
        let stream = timeout(o.timeout, TcpStream::connect((o.host.as_str(), o.port)))
            .await
            .map_err(|_| ConnectorError::Timeout("TCP connect".into()))?
            .map_err(|e| io(&e))?;
        *self.link.get_mut() = Some(Link {
            stream,
            seen: std::collections::HashMap::new(),
        });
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
        let meters: BTreeSet<u8> = points
            .iter()
            .filter_map(|p| parse_address(&p.address).map(|a| a.0))
            .collect();
        // Two exchanges a meter at most, with a margin so that the caller's timeout is not hit.
        let wait = self.options.timeout / (2 * meters.len().max(1) as u32 + 1);
        let mut out = vec![Reading::bad(QualityReason::ConfigError); points.len()];
        let mut answered = meters.is_empty();
        for address in meters {
            let meter = link.meter(address, wait).await?;
            answered |= meter.is_some();
            for (p, slot) in points.iter().zip(&mut out) {
                if let Some((a, record)) = parse_address(&p.address)
                    && a == address
                {
                    *slot = meter.as_ref().map_or_else(
                        || Reading::bad(QualityReason::Timeout),
                        |m| reading(m, record, &p.data_type),
                    );
                }
            }
        }
        if !answered {
            return Err(ConnectorError::Timeout("no meter answered".into()));
        }
        *guard = Some(link);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_name_a_meter_and_a_record() {
        assert_eq!(parse_address("5:0"), Some((5, 0)));
        for bad in ["0:0", "251:0", "5", "5:256", "a:1"] {
            assert_eq!(parse_address(bad), None, "{bad}");
        }
    }
}
