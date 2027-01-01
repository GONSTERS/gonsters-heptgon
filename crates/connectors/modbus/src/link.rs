//! The connection to the device: one request at a time.

use std::time::Duration;

use heptgon_connector_sdk::Identity;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::frame::{self, Data, FrameError, Func};
use crate::rtu::{Line, RtuLink};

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

/// A connection to the device over either transport.
#[derive(Debug)]
pub(crate) enum Link {
    Tcp(TcpLink),
    Rtu(RtuLink),
}

impl Link {
    pub(crate) async fn connect_tcp(
        host: &str,
        port: u16,
        unit: u8,
        wait: Duration,
    ) -> Result<Self, LinkError> {
        TcpLink::connect(host, port, unit, wait)
            .await
            .map(Self::Tcp)
    }

    pub(crate) fn open_rtu(line: &Line, unit: u8, wait: Duration) -> Result<Self, LinkError> {
        RtuLink::open(line, unit, wait).map(Self::Rtu)
    }

    pub(crate) async fn exchange(
        &mut self,
        f: Func,
        addr: u16,
        count: u16,
    ) -> Result<Data, LinkError> {
        match self {
            Self::Tcp(l) => l.exchange(f, addr, count).await,
            Self::Rtu(l) => l.exchange(f, addr, count).await,
        }
    }

    pub(crate) async fn close(self) {
        if let Self::Tcp(l) = self {
            l.close().await;
        }
        // The serial device closes when the file is dropped.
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

    /// The vendor, product, revision and names a device reports (function 0x2B/0x0E).
    pub(crate) async fn identify(&mut self) -> Result<Identity, LinkError> {
        // The regular objects first; a device with only the basic ones refuses that.
        let objects = match self.identification(0x02).await {
            Err(LinkError::Exception(_)) => self.identification(0x01).await?,
            other => other?,
        };
        let text = |id: u8| {
            objects
                .iter()
                .find(|o| o.0 == id)
                .and_then(|o| Identity::text(&o.1))
        };
        Ok(Identity {
            vendor: text(0),
            model: text(5).or_else(|| text(4)).or_else(|| text(1)),
            firmware: text(2),
            serial: None,
            name: text(6),
        })
    }

    async fn identification(&mut self, level: u8) -> Result<Vec<(u8, Vec<u8>)>, LinkError> {
        // More answers than any device needs.
        const MOST: usize = 8;
        let mut found = Vec::new();
        let mut object = 0;
        for _ in 0..MOST {
            self.tid = self.tid.wrapping_add(1);
            let tid = self.tid;
            let request = frame::identification_request(tid, self.unit, level, object);
            let unit = self.unit;
            let stream = &mut self.stream;
            let io = async move {
                let failed = |e: std::io::Error| LinkError::Io(e.to_string());
                stream.write_all(&request).await.map_err(failed)?;
                let mut header = [0u8; 7];
                stream.read_exact(&mut header).await.map_err(failed)?;
                let mut pdu = vec![0u8; frame::parse_mbap(header, tid, unit)?];
                stream.read_exact(&mut pdu).await.map_err(failed)?;
                Ok::<_, LinkError>(pdu)
            };
            let pdu = timeout(self.timeout, io)
                .await
                .map_err(|_| LinkError::Timeout)??;
            let (objects, next) = frame::parse_identification(&pdu)?;
            found.extend(objects);
            match next {
                Some(n) if n > object => object = n,
                _ => return Ok(found),
            }
        }
        Ok(found)
    }

    async fn close(mut self) {
        let _ = self.stream.shutdown().await;
    }
}
