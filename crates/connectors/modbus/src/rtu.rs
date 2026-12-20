//! Modbus RTU over a serial device (or a pseudo-terminal in tests).
//!
//! Half duplex: one request at a time (the connector holds one lock for the whole exchange).
//! Before every request the line is idle for at least 3.5 character times (the standard's
//! inter-frame silence, at least 1.75 ms above 19200 baud), and stale input is thrown away.
//! The serial port is opened and configured with safe `rustix` calls; there is no `unsafe`.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::time::Duration;

use rustix::fs::OFlags;
use rustix::termios::{
    ControlModes, OptionalActions, QueueSelector, tcflush, tcgetattr, tcsetattr,
};
use tokio::io::unix::AsyncFd;
use tokio::time::{Instant, sleep_until, timeout};

use crate::frame::{self, Data, Func};
use crate::link::LinkError;

/// Parity of the serial line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parity {
    /// No parity bit.
    None,
    /// Even parity (the Modbus default).
    Even,
    /// Odd parity.
    Odd,
}

/// Line settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    pub(crate) device: String,
    pub(crate) baud: u32,
    pub(crate) parity: Parity,
    pub(crate) stop_bits: u8,
}

/// A Modbus RTU connection.
#[derive(Debug)]
pub(crate) struct RtuLink {
    fd: AsyncFd<File>,
    unit: u8,
    wait: Duration,
    silence: Duration,
    last_activity: Instant,
}

fn io(e: impl std::fmt::Display) -> LinkError {
    LinkError::Io(e.to_string())
}

/// Inter-frame silence: 3.5 characters of 11 bits, at least 1.75 ms above 19200 baud.
pub(crate) fn silence(baud: u32) -> Duration {
    if baud > 19_200 {
        Duration::from_micros(1750)
    } else {
        // 3.5 characters of 11 bits each, in microseconds
        Duration::from_micros(38_500_000 / u64::from(baud.max(1)))
    }
}

impl RtuLink {
    pub(crate) fn open(line: &Line, unit: u8, wait: Duration) -> Result<Self, LinkError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags((OFlags::NOCTTY | OFlags::NONBLOCK).bits().cast_signed())
            .open(&line.device)
            .map_err(|e| LinkError::Io(format!("cannot open {}: {e}", line.device)))?;
        let mut t = tcgetattr(&file).map_err(io)?;
        t.make_raw();
        t.control_modes |= ControlModes::CLOCAL | ControlModes::CREAD;
        t.control_modes.remove(
            ControlModes::CSIZE
                | ControlModes::PARENB
                | ControlModes::PARODD
                | ControlModes::CSTOPB,
        );
        t.control_modes |= ControlModes::CS8;
        match line.parity {
            Parity::None => {}
            Parity::Even => t.control_modes |= ControlModes::PARENB,
            Parity::Odd => t.control_modes |= ControlModes::PARENB | ControlModes::PARODD,
        }
        if line.stop_bits == 2 {
            t.control_modes |= ControlModes::CSTOPB;
        }
        t.set_input_speed(line.baud).map_err(io)?;
        t.set_output_speed(line.baud).map_err(io)?;
        tcsetattr(&file, OptionalActions::Now, &t).map_err(io)?;
        // `AsyncFd::new` is deprecated because `register` is `unsafe` for an fd someone else can
        // close. This `File` is owned by the `AsyncFd` alone and nothing else closes it, and our
        // code may not contain `unsafe` (workspace lint), so the safe wrapper is used on purpose.
        #[allow(deprecated)]
        let fd = AsyncFd::new(file).map_err(io)?;
        Ok(Self {
            fd,
            unit,
            wait,
            silence: silence(line.baud),
            last_activity: Instant::now(),
        })
    }

    async fn write_all(&self, mut data: &[u8]) -> Result<(), LinkError> {
        while !data.is_empty() {
            let mut guard = self.fd.writable().await.map_err(io)?;
            match guard.try_io(|f| f.get_ref().write(data)) {
                Ok(Ok(0)) => return Err(LinkError::Io("serial device accepts no data".into())),
                Ok(Ok(n)) => data = &data[n..],
                Ok(Err(e)) => return Err(io(e)),
                Err(_would_block) => {}
            }
        }
        Ok(())
    }

    async fn read_exact(&self, buf: &mut [u8]) -> Result<(), LinkError> {
        let mut filled = 0;
        while filled < buf.len() {
            let mut guard = self.fd.readable().await.map_err(io)?;
            match guard.try_io(|f| f.get_ref().read(&mut buf[filled..])) {
                Ok(Ok(0)) => return Err(LinkError::Io("serial device closed".into())),
                Ok(Ok(n)) => filled += n,
                Ok(Err(e)) => return Err(io(e)),
                Err(_would_block) => {}
            }
        }
        Ok(())
    }

    pub(crate) async fn exchange(
        &mut self,
        f: Func,
        addr: u16,
        count: u16,
    ) -> Result<Data, LinkError> {
        sleep_until(self.last_activity + self.silence).await;
        tcflush(self.fd.get_ref(), QueueSelector::IFlush).map_err(io)?;
        let request = frame::rtu_request(self.unit, f, addr, count);
        let unit = self.unit;
        let this = &*self;
        let exchange = async {
            this.write_all(&request).await?;
            let mut frame = vec![0u8; 2];
            this.read_exact(&mut frame).await?;
            let rest = if let Some(n) = frame::rtu_rest_len(frame[1], None) {
                n
            } else {
                let mut b = [0u8; 1];
                this.read_exact(&mut b).await?;
                frame.push(b[0]);
                frame::rtu_rest_len(frame[1], Some(b[0])).map_or(0, |n| n - 1)
            };
            let at = frame.len();
            frame.resize(at + rest, 0);
            this.read_exact(&mut frame[at..]).await?;
            Ok::<_, LinkError>(frame)
        };
        let result = timeout(self.wait, exchange).await;
        self.last_activity = Instant::now();
        let frame = result.map_err(|_| LinkError::Timeout)??;
        let pdu = frame::rtu_pdu(&frame, unit)?;
        Ok(frame::parse_pdu(f, count, pdu)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_follows_the_standard() {
        assert_eq!(silence(115_200), Duration::from_micros(1750));
        // 3.5 characters of 11 bits at 9600 baud is about 4.01 ms
        let s = silence(9600);
        assert!(
            s > Duration::from_micros(4000) && s < Duration::from_micros(4020),
            "{s:?}"
        );
    }
}
