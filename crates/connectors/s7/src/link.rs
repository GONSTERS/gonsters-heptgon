//! The connection to the PLC: TCP, COTP connect, setup communication, then one request at a time.

use std::time::Duration;

use heptgon_connector_sdk::Identity;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::frame::{self, FrameError, Item, ItemResult};

/// The largest frame we accept (PDU sizes are at most 960).
const MAX_FRAME: usize = 2048;

/// Why an exchange failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkError {
    /// The device refused the request. The link is still good.
    Refused { class: u8, code: u8 },
    /// No answer in time. The link is dropped.
    Timeout,
    /// The socket failed. The link is dropped.
    Io(String),
    /// The answer was not valid. The link is dropped.
    Protocol(String),
}

impl From<FrameError> for LinkError {
    fn from(e: FrameError) -> Self {
        match e {
            FrameError::Refused { class, code } => Self::Refused { class, code },
            FrameError::Malformed(m) => Self::Protocol(m),
        }
    }
}

fn io(e: &std::io::Error) -> LinkError {
    LinkError::Io(e.kind().to_string())
}

/// An open, negotiated connection.
#[derive(Debug)]
pub(crate) struct Link {
    stream: TcpStream,
    wait: Duration,
    reference: u16,
    pdu: usize,
}

impl Link {
    pub(crate) async fn connect(
        host: &str,
        port: u16,
        rack: u8,
        slot: u8,
        pdu: u16,
        wait: Duration,
    ) -> Result<Self, LinkError> {
        let stream = timeout(wait, TcpStream::connect((host, port)))
            .await
            .map_err(|_| LinkError::Timeout)?
            .map_err(|e| io(&e))?;
        // Requests are small and each waits for its answer.
        stream.set_nodelay(true).map_err(|e| io(&e))?;
        let mut link = Self {
            stream,
            wait,
            reference: 0,
            pdu: 0,
        };
        link.send(&frame::connection_request(rack, slot)).await?;
        frame::parse_connection_confirm(&link.receive().await?)?;
        let reference = link.next_reference();
        link.send(&frame::setup_request(reference, pdu)).await?;
        let agreed = frame::parse_setup_response(&link.receive().await?, reference)?;
        link.pdu = usize::from(agreed.min(pdu));
        if link.pdu < 120 {
            return Err(LinkError::Protocol(format!(
                "the device agreed to a PDU size of {agreed} bytes, too small to use"
            )));
        }
        Ok(link)
    }

    /// The negotiated PDU size.
    pub(crate) fn pdu(&self) -> usize {
        self.pdu
    }

    fn next_reference(&mut self) -> u16 {
        self.reference = self.reference.wrapping_add(1).max(1);
        self.reference
    }

    async fn send(&mut self, frame: &[u8]) -> Result<(), LinkError> {
        timeout(self.wait, self.stream.write_all(frame))
            .await
            .map_err(|_| LinkError::Timeout)?
            .map_err(|e| io(&e))
    }

    /// Reads one TPKT frame and returns what follows the 4 byte header.
    async fn receive(&mut self) -> Result<Vec<u8>, LinkError> {
        let wait = self.wait;
        let read = async {
            let mut head = [0u8; 4];
            self.stream.read_exact(&mut head).await?;
            let total = usize::from(u16::from_be_bytes([head[2], head[3]]));
            if head[0] != 3 || !(7..=MAX_FRAME).contains(&total) {
                return Ok(Err(LinkError::Protocol("not a TPKT frame".into())));
            }
            let mut body = vec![0u8; total - 4];
            self.stream.read_exact(&mut body).await?;
            Ok::<_, std::io::Error>(Ok(body))
        };
        timeout(wait, read)
            .await
            .map_err(|_| LinkError::Timeout)?
            .map_err(|e| io(&e))?
    }

    pub(crate) async fn read(&mut self, items: &[Item]) -> Result<Vec<ItemResult>, LinkError> {
        let reference = self.next_reference();
        self.send(&frame::read_request(reference, items)).await?;
        let body = self.receive().await?;
        Ok(frame::parse_read_response(&body, reference, items)?)
    }

    /// One system status list, all its parts.
    async fn szl(&mut self, id: u16) -> Result<Vec<u8>, LinkError> {
        // More parts than any identification list has.
        const MOST: usize = 16;
        let mut list = Vec::new();
        let mut more = None;
        for _ in 0..MOST {
            let reference = self.next_reference();
            self.send(&frame::szl_request(reference, id, more)).await?;
            let (part, next) = frame::parse_szl(&self.receive().await?, reference)?;
            list.extend(part);
            more = next;
            if more.is_none() {
                return Ok(list);
            }
        }
        Err(LinkError::Protocol("the status list does not end".into()))
    }

    pub(crate) async fn identify(&mut self) -> Result<Identity, LinkError> {
        let module = self.szl(0x0011).await?;
        // Not every CPU has the component list.
        let component = match self.szl(0x001C).await {
            Err(LinkError::Refused { .. }) => Vec::new(),
            other => other?,
        };
        Ok(frame::identity(&module, &component))
    }

    pub(crate) async fn close(mut self) {
        let _ = self.stream.shutdown().await;
    }
}
