//! One byte stream over TCP or a serial line.
//!
//! The serial port is opened and configured with safe `rustix` calls; there is no `unsafe`. A port
//! carries 8 data bits. One connection owns a serial line: nothing arbitrates between two.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use rustix::fs::OFlags;
use rustix::termios::{
    ControlModes, OptionalActions, QueueSelector, tcflush, tcgetattr, tcsetattr,
};
use tokio::io::unix::AsyncFd;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

/// Parity of a serial line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parity {
    /// No parity bit.
    None,
    /// Even parity.
    Even,
    /// Odd parity.
    Odd,
}

/// Settings of a serial line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// Device file, for example `/dev/ttyUSB0`.
    pub device: String,
    /// Speed in baud.
    pub baud: u32,
    /// Parity.
    pub parity: Parity,
    /// 1 or 2.
    pub stop_bits: u8,
}

/// An open serial line, or one end of a pseudo-terminal.
#[derive(Debug)]
pub struct Serial(AsyncFd<File>);

fn register(file: File) -> io::Result<Serial> {
    // `AsyncFd::new` is deprecated because `register` is `unsafe` for an fd someone else can
    // close. This `File` is owned by the `AsyncFd` alone, and our code may not contain `unsafe`
    // (workspace lint), so the safe wrapper is used on purpose.
    #[allow(deprecated)]
    AsyncFd::new(file).map(Serial)
}

fn open_file(path: &str) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags((OFlags::NOCTTY | OFlags::NONBLOCK).bits().cast_signed())
        .open(path)
}

impl Serial {
    /// Opens the device in raw mode with the settings of the line.
    ///
    /// # Errors
    /// The device cannot be opened or refuses a setting.
    pub fn open(line: &Line) -> io::Result<Self> {
        let file = open_file(&line.device)?;
        let mut t = tcgetattr(&file)?;
        t.make_raw();
        t.control_modes.remove(
            ControlModes::CSIZE
                | ControlModes::PARENB
                | ControlModes::PARODD
                | ControlModes::CSTOPB,
        );
        t.control_modes |= ControlModes::CLOCAL | ControlModes::CREAD | ControlModes::CS8;
        match line.parity {
            Parity::None => {}
            Parity::Even => t.control_modes |= ControlModes::PARENB,
            Parity::Odd => t.control_modes |= ControlModes::PARENB | ControlModes::PARODD,
        }
        if line.stop_bits == 2 {
            t.control_modes |= ControlModes::CSTOPB;
        }
        t.set_input_speed(line.baud)?;
        t.set_output_speed(line.baud)?;
        tcsetattr(&file, OptionalActions::Now, &t)?;
        register(file)
    }
}

/// A TCP connection or a serial line.
#[derive(Debug)]
pub enum Port {
    /// A socket.
    Tcp(TcpStream),
    /// A serial line.
    Serial(Serial),
}

impl Port {
    /// Opens `line` if there is one, else connects to `host` and `port` without delaying writes.
    /// The caller bounds the time.
    ///
    /// # Errors
    /// The device or the server cannot be reached.
    pub async fn open(line: Option<&Line>, host: &str, port: u16) -> io::Result<Self> {
        if let Some(line) = line {
            return Serial::open(line).map(Self::Serial).map_err(|e| {
                io::Error::new(e.kind(), format!("cannot open {}: {e}", line.device))
            });
        }
        let stream = TcpStream::connect((host, port)).await?;
        stream.set_nodelay(true)?;
        Ok(Self::Tcp(stream))
    }

    /// Drops what has arrived and was not read, such as an answer that came too late. Bounded, so
    /// that a peer that never stops sending cannot hold the thread.
    pub fn discard_input(&self) {
        match self {
            Self::Serial(s) => {
                // A line that cannot be flushed fails at the next read or write.
                let _ = tcflush(s.0.get_ref(), QueueSelector::IFlush);
            }
            Self::Tcp(stream) => {
                let mut scratch = [0u8; 512];
                for _ in 0..16 {
                    if !matches!(stream.try_read(&mut scratch), Ok(n) if n > 0) {
                        break;
                    }
                }
            }
        }
    }
}

impl AsyncRead for Port {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tcp(s) => Pin::new(s).poll_read(cx, buf),
            Self::Serial(s) => loop {
                let mut guard = ready!(s.0.poll_read_ready(cx))?;
                let space = buf.initialize_unfilled();
                if let Ok(result) = guard.try_io(|f| f.get_ref().read(space)) {
                    return Poll::Ready(result.map(|n| buf.advance(n)));
                }
            },
        }
    }
}

impl AsyncWrite for Port {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Tcp(s) => Pin::new(s).poll_write(cx, data),
            Self::Serial(s) => loop {
                let mut guard = ready!(s.0.poll_write_ready(cx))?;
                if let Ok(result) = guard.try_io(|f| f.get_ref().write(data)) {
                    return Poll::Ready(result);
                }
            },
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tcp(s) => Pin::new(s).poll_flush(cx),
            // The kernel sends what it was given; waiting for that would block.
            Self::Serial(_) => Poll::Ready(Ok(())),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tcp(s) => Pin::new(s).poll_shutdown(cx),
            Self::Serial(_) => Poll::Ready(Ok(())),
        }
    }
}

/// A pseudo-terminal: the end that plays the device, and the path to give the connector.
///
/// # Errors
/// The system has no pseudo-terminal to give.
#[cfg(any(test, feature = "test-util"))]
pub fn pty() -> io::Result<(Port, String)> {
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let path = ptsname(&master, Vec::new())?
        .into_string()
        .map_err(|_| io::Error::other("the pseudo-terminal has no usable name"))?;
    let file = File::from(master);
    let flags = rustix::fs::fcntl_getfl(&file)?;
    rustix::fs::fcntl_setfl(&file, flags | OFlags::NONBLOCK)?;
    Ok((Port::Serial(register(file)?), path))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    fn line(device: String) -> Line {
        Line {
            device,
            baud: 9600,
            parity: Parity::Even,
            stop_bits: 1,
        }
    }

    #[tokio::test]
    async fn bytes_pass_both_ways_unchanged_and_old_input_is_dropped() {
        let (mut device, path) = pty().unwrap();
        let mut port = Port::open(Some(&line(path)), "", 0).await.unwrap();
        // Raw mode: no echo, and CR is not turned into LF.
        port.write_all(b"ask\r").await.unwrap();
        let mut got = [0u8; 4];
        device.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"ask\r");

        device.write_all(b"late").await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        port.discard_input();
        device.write_all(b"ok\r\n").await.unwrap();
        port.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"ok\r\n");
    }

    #[tokio::test]
    async fn a_missing_device_is_named() {
        let error = Port::open(Some(&line("/dev/heptgon-absent".into())), "", 0)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("/dev/heptgon-absent"), "{error}");
    }
}
