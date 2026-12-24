//! The TCP connection: data transfer start, sequence numbers, acknowledgements and tests.

use std::collections::HashMap;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::frame::{self, Frame, Object};

/// Acknowledge at least this often (the protocol's `w`).
const ACK_EVERY: u16 = 8;
/// Most objects kept from one interrogation.
const MAX_OBJECTS: usize = 100_000;

/// Why an exchange failed. The link is dropped for all of them but `Refused`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkError {
    /// The station rejected the interrogation.
    Refused,
    Timeout,
    Io(String),
    Protocol(String),
}

fn io(e: &std::io::Error) -> LinkError {
    LinkError::Io(e.kind().to_string())
}

/// An open connection with data transfer started. The owner takes it out of its slot while it
/// works, so a cancelled exchange drops it.
#[derive(Debug)]
pub(crate) struct Link {
    stream: TcpStream,
    wait: Duration,
    send: u16,
    receive: u16,
    unacknowledged: u16,
}

impl Link {
    pub(crate) async fn connect(host: &str, port: u16, wait: Duration) -> Result<Self, LinkError> {
        let stream = timeout(wait, TcpStream::connect((host, port)))
            .await
            .map_err(|_| LinkError::Timeout)?
            .map_err(|e| io(&e))?;
        stream.set_nodelay(true).map_err(|e| io(&e))?;
        let mut link = Self {
            stream,
            wait,
            send: 0,
            receive: 0,
            unacknowledged: 0,
        };
        timeout(wait, async {
            link.write(&frame::u_frame(frame::STARTDT_ACT)).await?;
            loop {
                let body = link.frame().await?;
                if frame::parse(&body) == Some(Frame::U(frame::STARTDT_CON)) {
                    return Ok(());
                }
            }
        })
        .await
        .map_err(|_| LinkError::Timeout)??;
        Ok(link)
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<(), LinkError> {
        self.stream.write_all(bytes).await.map_err(|e| io(&e))
    }

    /// The next frame, without start byte and length.
    async fn frame(&mut self) -> Result<Vec<u8>, LinkError> {
        let mut head = [0u8; 2];
        self.stream
            .read_exact(&mut head)
            .await
            .map_err(|e| io(&e))?;
        if head[0] != 0x68 || !(4..=253).contains(&head[1]) {
            return Err(LinkError::Protocol("not an IEC 104 frame".into()));
        }
        let mut body = vec![0u8; usize::from(head[1])];
        self.stream
            .read_exact(&mut body)
            .await
            .map_err(|e| io(&e))?;
        Ok(body)
    }

    /// Asks station `ca` for all its values and returns them by object address, spontaneous ones
    /// that arrive meanwhile included.
    pub(crate) async fn interrogate(&mut self, ca: u16) -> Result<HashMap<u32, Object>, LinkError> {
        let wait = self.wait;
        timeout(wait, self.collect(ca))
            .await
            .map_err(|_| LinkError::Timeout)?
    }

    async fn collect(&mut self, ca: u16) -> Result<HashMap<u32, Object>, LinkError> {
        let request = frame::interrogation(self.send, self.receive, ca);
        self.send = (self.send + 1) & 0x7FFF;
        self.unacknowledged = 0;
        self.write(&request).await?;
        let mut objects = HashMap::new();
        loop {
            let body = self.frame().await?;
            let bad = || LinkError::Protocol("malformed frame".into());
            match frame::parse(&body).ok_or_else(bad)? {
                Frame::U(frame::TESTFR_ACT) => {
                    self.write(&frame::u_frame(frame::TESTFR_CON)).await?;
                }
                Frame::U(_) | Frame::S => {}
                Frame::I(number, asdu) => {
                    if number != self.receive {
                        return Err(LinkError::Protocol("frame out of sequence".into()));
                    }
                    self.receive = (self.receive + 1) & 0x7FFF;
                    self.unacknowledged += 1;
                    let mut found = HashMap::new();
                    let head = frame::parse_asdu(asdu, &mut found).ok_or_else(bad)?;
                    if head.common_address == ca {
                        if head.type_id == 100 {
                            if asdu.get(2).is_some_and(|c| c & frame::NEGATIVE != 0) {
                                return Err(LinkError::Refused);
                            }
                            if head.cause == frame::TERMINATION {
                                self.write(&frame::s_frame(self.receive)).await?;
                                return Ok(objects);
                            }
                        }
                        objects.extend(found);
                        if objects.len() > MAX_OBJECTS {
                            return Err(LinkError::Protocol("too many objects".into()));
                        }
                    }
                    if self.unacknowledged >= ACK_EVERY {
                        self.unacknowledged = 0;
                        self.write(&frame::s_frame(self.receive)).await?;
                    }
                }
            }
        }
    }

    pub(crate) async fn close(mut self) {
        let _ = self.stream.shutdown().await;
    }
}
