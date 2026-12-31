//! The TCP connection and its registered session.

use std::time::Duration;

use heptgon_connector_sdk::Identity;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::frame::{self, FrameError, HEADER};

/// Why an exchange failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkError {
    /// The controller refused the whole request. The session is still good.
    Refused(u8),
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
            FrameError::Status(s) => Self::Refused(s),
            FrameError::Malformed(m) => Self::Protocol(m),
        }
    }
}

fn io(e: &std::io::Error) -> LinkError {
    LinkError::Io(e.kind().to_string())
}

/// An open session. The owner takes it out of its slot while it works, so a cancelled exchange
/// drops it.
#[derive(Debug)]
pub(crate) struct Link {
    stream: TcpStream,
    wait: Duration,
    session: u32,
    context: u64,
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
            session: 0,
            context: 0,
        };
        let (session, _) = link
            .exchange(frame::REGISTER_SESSION, &frame::REGISTER_DATA)
            .await?;
        link.session = session;
        Ok(link)
    }

    async fn exchange(&mut self, command: u16, data: &[u8]) -> Result<(u32, Vec<u8>), LinkError> {
        self.context = self.context.wrapping_add(1);
        let (context, stream) = (self.context, &mut self.stream);
        let message = frame::encapsulate(command, self.session, context, data);
        let exchange = async {
            stream.write_all(&message).await.map_err(|e| io(&e))?;
            let mut head = [0u8; HEADER];
            stream.read_exact(&mut head).await.map_err(|e| io(&e))?;
            let (len, session) = frame::header(&head, command, context)?;
            let mut body = vec![0u8; len];
            stream.read_exact(&mut body).await.map_err(|e| io(&e))?;
            Ok((session, body))
        };
        timeout(self.wait, exchange)
            .await
            .map_err(|_| LinkError::Timeout)?
    }

    pub(crate) async fn identify(&mut self) -> Result<Identity, LinkError> {
        let (_, data) = self.exchange(frame::LIST_IDENTITY, &[]).await?;
        Ok(frame::parse_identity(&data)?)
    }

    /// Sends a CIP message and returns the `SendRRData` data of the answer.
    pub(crate) async fn send(
        &mut self,
        message: &[u8],
        slot: Option<u8>,
    ) -> Result<Vec<u8>, LinkError> {
        let data = frame::send_rr_data(message, slot);
        Ok(self.exchange(frame::SEND_RR_DATA, &data).await?.1)
    }

    pub(crate) async fn close(mut self) {
        let bye = frame::encapsulate(frame::UNREGISTER_SESSION, self.session, 0, &[]);
        let _ = timeout(self.wait, async {
            let _ = self.stream.write_all(&bye).await;
            let _ = self.stream.shutdown().await;
        })
        .await;
    }
}
