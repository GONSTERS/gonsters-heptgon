use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::frame::{self, FrameError, MAX_LINE};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkError {
    Refused(u8),
    Timeout,
    Io(String),
    Protocol(String),
}

impl From<FrameError> for LinkError {
    fn from(e: FrameError) -> Self {
        match e {
            FrameError::Refused(c) => Self::Refused(c),
            FrameError::Malformed(m) => Self::Protocol(m),
        }
    }
}

fn io(e: &std::io::Error) -> LinkError {
    LinkError::Io(e.kind().to_string())
}

#[derive(Debug)]
pub(crate) struct Link {
    stream: TcpStream,
    wait: Duration,
}

impl Link {
    pub(crate) async fn connect(host: &str, port: u16, wait: Duration) -> Result<Self, LinkError> {
        let stream = timeout(wait, TcpStream::connect((host, port)))
            .await
            .map_err(|_| LinkError::Timeout)?
            .map_err(|e| io(&e))?;
        stream.set_nodelay(true).map_err(|e| io(&e))?;
        Ok(Self { stream, wait })
    }

    /// One request, one answer line. The protocol has no serial number, so anything after the line
    /// means that answers and requests are out of step.
    async fn line(&mut self, request: &[u8]) -> Result<Vec<u8>, LinkError> {
        let stream = &mut self.stream;
        let exchange = async {
            stream.write_all(request).await.map_err(|e| io(&e))?;
            let mut line = Vec::new();
            let mut part = [0u8; 1024];
            loop {
                let n = stream.read(&mut part).await.map_err(|e| io(&e))?;
                if n == 0 {
                    return Err(LinkError::Io("connection closed".into()));
                }
                line.extend(&part[..n]);
                if let Some(end) = line.iter().position(|b| *b == b'\n') {
                    if end + 1 != line.len() {
                        return Err(LinkError::Protocol("more than one answer".into()));
                    }
                    line.pop();
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    return Ok(line);
                }
                if line.len() > MAX_LINE {
                    return Err(LinkError::Protocol("the answer is too long".into()));
                }
            }
        };
        timeout(self.wait, exchange)
            .await
            .map_err(|_| LinkError::Timeout)?
    }

    pub(crate) async fn read(
        &mut self,
        device: &str,
        number: &str,
        bit: bool,
        count: u16,
    ) -> Result<Vec<u16>, LinkError> {
        let line = self.line(&frame::read(device, number, bit, count)).await?;
        Ok(frame::parse(&line, bit, count)?)
    }

    pub(crate) async fn close(mut self) {
        let _ = self.stream.shutdown().await;
    }
}
