//! The AMS/TCP connection and the symbols looked up on it.

use std::collections::HashMap;
use std::time::Duration;

use heptgon_connector_sdk::Identity;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::AdsOptions;
use crate::frame::{self, FrameError, HEADER, Route, Symbol};

/// Source port of our side; any free ADS port above 32768.
const SOURCE_PORT: u16 = 32905;

/// Why an exchange failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkError {
    /// The PLC refused the request with this ADS code. The link is still good.
    Refused(u32),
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
            FrameError::Ads(c) => Self::Refused(c),
            FrameError::Malformed(m) => Self::Protocol(m),
        }
    }
}

fn io(e: &std::io::Error) -> LinkError {
    LinkError::Io(e.kind().to_string())
}

/// An open connection. The owner takes it out of its slot while it works, so a cancelled
/// exchange drops it.
#[derive(Debug)]
pub(crate) struct Link {
    stream: TcpStream,
    wait: Duration,
    route: Route,
    invoke: u32,
    /// Symbols looked up so far, by name.
    pub(crate) symbols: HashMap<String, Symbol>,
}

impl Link {
    pub(crate) async fn connect(o: &AdsOptions) -> Result<Self, LinkError> {
        let stream = timeout(o.timeout, TcpStream::connect((o.host.as_str(), o.port)))
            .await
            .map_err(|_| LinkError::Timeout)?
            .map_err(|e| io(&e))?;
        stream.set_nodelay(true).map_err(|e| io(&e))?;
        // Without a configured net id use the convention: own IPv4 address followed by 1.1.
        let source = match o.source_net_id {
            Some(id) => id,
            None => match stream.local_addr().map_err(|e| io(&e))?.ip() {
                std::net::IpAddr::V4(v) => {
                    let [a, b, c, d] = v.octets();
                    [a, b, c, d, 1, 1]
                }
                std::net::IpAddr::V6(_) => {
                    return Err(LinkError::Protocol("set source_net_id for IPv6".into()));
                }
            },
        };
        Ok(Self {
            stream,
            wait: o.timeout,
            route: Route {
                target: o.target_net_id,
                target_port: o.target_port,
                source,
                source_port: SOURCE_PORT,
            },
            invoke: 0,
            symbols: HashMap::new(),
        })
    }

    async fn exchange(&mut self, request: Vec<u8>) -> Result<Vec<u8>, LinkError> {
        self.answer(request, frame::READ_WRITE, frame::MAX_DATA)
            .await
    }

    async fn answer(
        &mut self,
        request: Vec<u8>,
        command: u16,
        most: usize,
    ) -> Result<Vec<u8>, LinkError> {
        let (invoke, stream) = (self.invoke, &mut self.stream);
        let exchange = async {
            stream.write_all(&request).await.map_err(|e| io(&e))?;
            let mut head = [0u8; HEADER];
            stream.read_exact(&mut head).await.map_err(|e| io(&e))?;
            let mut data = vec![0u8; frame::header(&head, invoke, command, most)?];
            stream.read_exact(&mut data).await.map_err(|e| io(&e))?;
            Ok(frame::result(&head, &data)?)
        };
        timeout(self.wait, exchange)
            .await
            .map_err(|_| LinkError::Timeout)?
    }

    pub(crate) async fn lookup(&mut self, name: &str) -> Result<Symbol, LinkError> {
        if let Some(s) = self.symbols.get(name) {
            return Ok(*s);
        }
        self.invoke = self.invoke.wrapping_add(1);
        let request = frame::symbol_info(self.route, self.invoke, name);
        let symbol = frame::parse_symbol(&self.exchange(request).await?)?;
        self.symbols.insert(name.to_owned(), symbol);
        Ok(symbol)
    }

    pub(crate) async fn sum_read(&mut self, symbols: &[Symbol]) -> Result<Vec<u8>, LinkError> {
        self.invoke = self.invoke.wrapping_add(1);
        let request = frame::sum_read(self.route, self.invoke, symbols);
        self.exchange(request).await
    }

    /// The raw list of every symbol of the PLC.
    pub(crate) async fn upload(&mut self) -> Result<Vec<u8>, LinkError> {
        self.invoke = self.invoke.wrapping_add(1);
        let request = frame::upload(self.route, self.invoke, frame::UPLOAD_INFO, 8);
        let info = self.answer(request, frame::READ, frame::MAX_DATA).await?;
        let size = info
            .get(4..8)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_le_bytes)
            .ok_or_else(|| LinkError::Protocol("short upload information".into()))?;
        if size > u32::try_from(frame::MAX_UPLOAD).unwrap_or(u32::MAX) {
            return Err(LinkError::Protocol("the symbol list is over 4 MiB".into()));
        }
        self.invoke = self.invoke.wrapping_add(1);
        let request = frame::upload(self.route, self.invoke, frame::UPLOAD, size);
        // Eight bytes of result and length come before the list.
        self.answer(request, frame::READ, frame::MAX_UPLOAD + 8)
            .await
    }

    pub(crate) async fn identify(&mut self) -> Result<Identity, LinkError> {
        self.invoke = self.invoke.wrapping_add(1);
        let request = frame::device_info(self.route, self.invoke);
        let (invoke, stream) = (self.invoke, &mut self.stream);
        let exchange = async {
            stream.write_all(&request).await.map_err(|e| io(&e))?;
            let mut head = [0u8; HEADER];
            stream.read_exact(&mut head).await.map_err(|e| io(&e))?;
            let len = frame::header(&head, invoke, frame::READ_DEVICE_INFO, frame::MAX_DATA)?;
            let mut data = vec![0u8; len];
            stream.read_exact(&mut data).await.map_err(|e| io(&e))?;
            Ok(frame::parse_device_info(&head, &data)?)
        };
        timeout(self.wait, exchange)
            .await
            .map_err(|_| LinkError::Timeout)?
    }

    pub(crate) async fn close(mut self) {
        let _ = self.stream.shutdown().await;
    }
}
