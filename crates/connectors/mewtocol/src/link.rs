use std::time::Duration;

use heptgon_serial::{Line, Port};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;

use crate::address::Area;
use crate::frame::{self, FrameError, MAX_FRAME};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkError {
    Refused(String),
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
    stream: Port,
    wait: Duration,
    station: u8,
}

impl Link {
    pub(crate) async fn connect(
        serial: Option<&Line>,
        host: &str,
        port: u16,
        wait: Duration,
        station: u8,
    ) -> Result<Self, LinkError> {
        let stream = timeout(wait, Port::open(serial, host, port))
            .await
            .map_err(|_| LinkError::Timeout)?
            // The device that cannot be opened is named; a socket error only by its kind.
            .map_err(|e| serial.map_or_else(|| io(&e), |_| LinkError::Io(e.to_string())))?;
        Ok(Self {
            stream,
            wait,
            station,
        })
    }

    /// One request, one answer frame. The protocol has no serial number, so anything after the frame
    /// means that answers and requests are out of step.
    async fn exchange(&mut self, request: &[u8]) -> Result<Vec<u8>, LinkError> {
        self.stream.discard_input();
        let stream = &mut self.stream;
        let answer = async {
            stream.write_all(request).await.map_err(|e| io(&e))?;
            let mut line = Vec::new();
            let mut part = [0u8; 1024];
            loop {
                let n = stream.read(&mut part).await.map_err(|e| io(&e))?;
                if n == 0 {
                    return Err(LinkError::Io("connection closed".into()));
                }
                line.extend(&part[..n]);
                if let Some(end) = line.iter().position(|b| *b == b'\r') {
                    if end + 1 != line.len() {
                        return Err(LinkError::Protocol("more than one answer".into()));
                    }
                    line.pop();
                    return Ok(line);
                }
                if line.len() > MAX_FRAME {
                    return Err(LinkError::Protocol("the answer is too long".into()));
                }
            }
        };
        timeout(self.wait, answer)
            .await
            .map_err(|_| LinkError::Timeout)?
    }

    pub(crate) async fn read(
        &mut self,
        area: Area,
        head: u32,
        count: u16,
    ) -> Result<Vec<u16>, LinkError> {
        let request = frame::read(self.station, area, head, count);
        let answer = self.exchange(&request).await?;
        Ok(frame::parse(&answer, self.station, area, count)?)
    }

    pub(crate) async fn close(mut self) {
        let _ = self.stream.shutdown().await;
    }
}
