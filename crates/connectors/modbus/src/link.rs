//! The connection to the device: one request at a time.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::frame::{self, Data, FrameError, Func};

/// Why an exchange failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkError {
    /// The device answered with an exception. The link is still good.
    Exception(u8),
    /// The device did not answer in time. The link is dropped.
    Timeout,
    /// The socket failed. The link is dropped.
    Io(String),
    /// The answer was not a valid frame. The link is dropped.
    Protocol(String),
}

impl From<FrameError> for LinkError {
    fn from(e: FrameError) -> Self {
        match e {
            FrameError::Exception(c) => Self::Exception(c),
            FrameError::Malformed(m) => Self::Protocol(m),
        }
    }
}

/// A Modbus TCP connection.
#[derive(Debug)]
pub(crate) struct TcpLink {
    stream: TcpStream,
    tid: u16,
    unit: u8,
    timeout: Duration,
}

impl TcpLink {
    pub(crate) async fn connect(
        host: &str,
        port: u16,
        unit: u8,
        wait: Duration,
    ) -> Result<Self, LinkError> {
        let stream = timeout(wait, TcpStream::connect((host, port)))
            .await
            .map_err(|_| LinkError::Timeout)?
            .map_err(|e| LinkError::Io(e.to_string()))?;
        let _ = stream.set_nodelay(true);
        Ok(Self {
            stream,
            tid: 0,
            unit,
            timeout: wait,
        })
    }

    pub(crate) async fn exchange(
        &mut self,
        f: Func,
        addr: u16,
        count: u16,
    ) -> Result<Data, LinkError> {
        self.tid = self.tid.wrapping_add(1);
        let tid = self.tid;
        let request = frame::tcp_request(tid, self.unit, f, addr, count);
        let unit = self.unit;
        let stream = &mut self.stream;
        let io = async move {
            stream
                .write_all(&request)
                .await
                .map_err(|e| LinkError::Io(e.to_string()))?;
            let mut header = [0u8; 7];
            stream
                .read_exact(&mut header)
                .await
                .map_err(|e| LinkError::Io(e.to_string()))?;
            let pdu_len = frame::parse_mbap(header, tid, unit)?;
            let mut pdu = vec![0u8; pdu_len];
            stream
                .read_exact(&mut pdu)
                .await
                .map_err(|e| LinkError::Io(e.to_string()))?;
            Ok::<_, LinkError>(pdu)
        };
        let pdu = timeout(self.timeout, io)
            .await
            .map_err(|_| LinkError::Timeout)??;
        Ok(frame::parse_pdu(f, count, &pdu)?)
    }

    pub(crate) async fn close(mut self) {
        let _ = self.stream.shutdown().await;
    }
}
