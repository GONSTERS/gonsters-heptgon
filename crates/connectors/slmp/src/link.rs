//! The TCP connection to the device: one request at a time.

use heptgon_connector_sdk::Identity;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::frame::{self, FrameError, RESPONSE_HEAD, Request, Route};

/// Why an exchange failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkError {
    /// The device refused the request. The link is still good.
    Refused(u16),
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
            FrameError::EndCode(c) => Self::Refused(c),
            FrameError::Malformed(m) => Self::Protocol(m),
        }
    }
}

fn io(e: &std::io::Error) -> LinkError {
    LinkError::Io(e.kind().to_string())
}

/// An open connection.
///
/// A 3E response carries no request number, so a link whose exchange did not finish must never be
/// used again: the owner takes it out of its slot while it works (see `lib`).
#[derive(Debug)]
pub(crate) struct Link {
    stream: TcpStream,
    wait: Duration,
    route: Route,
    /// Monitoring timer in units of 250 ms.
    timer: u16,
}

impl Link {
    pub(crate) async fn connect(
        host: &str,
        port: u16,
        route: Route,
        wait: Duration,
    ) -> Result<Self, LinkError> {
        let stream = timeout(wait, TcpStream::connect((host, port)))
            .await
            .map_err(|_| LinkError::Timeout)?
            .map_err(|e| io(&e))?;
        // Requests are small and each waits for its answer.
        stream.set_nodelay(true).map_err(|e| io(&e))?;
        let timer = u16::try_from(wait.as_millis() / 250).unwrap_or(u16::MAX);
        Ok(Self {
            stream,
            wait,
            route,
            timer: timer.max(1),
        })
    }

    pub(crate) async fn read(&mut self, request: Request) -> Result<Vec<u16>, LinkError> {
        let bytes = frame::batch_read(self.route, self.timer, request);
        let stream = &mut self.stream;
        let exchange = async {
            stream.write_all(&bytes).await.map_err(|e| io(&e))?;
            let mut head = [0u8; RESPONSE_HEAD];
            stream.read_exact(&mut head).await.map_err(|e| io(&e))?;
            let mut body = vec![0u8; frame::response_length(&head)?];
            stream.read_exact(&mut body).await.map_err(|e| io(&e))?;
            Ok(frame::parse_read(&body, request)?)
        };
        timeout(self.wait, exchange)
            .await
            .map_err(|_| LinkError::Timeout)?
    }

    pub(crate) async fn identify(&mut self) -> Result<Identity, LinkError> {
        let bytes = frame::type_name(self.route, self.timer);
        let stream = &mut self.stream;
        let exchange = async {
            stream.write_all(&bytes).await.map_err(|e| io(&e))?;
            let mut head = [0u8; RESPONSE_HEAD];
            stream.read_exact(&mut head).await.map_err(|e| io(&e))?;
            let mut body = vec![0u8; frame::response_length(&head)?];
            stream.read_exact(&mut body).await.map_err(|e| io(&e))?;
            Ok(frame::parse_type_name(&body)?)
        };
        timeout(self.wait, exchange)
            .await
            .map_err(|_| LinkError::Timeout)?
    }

    pub(crate) async fn close(mut self) {
        let _ = self.stream.shutdown().await;
    }
}
