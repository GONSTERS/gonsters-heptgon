//! The connection to the PLC over TCP (with the FINS/TCP node handshake) or UDP.

use heptgon_connector_sdk::Identity;
use std::net::IpAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket, lookup_host};
use tokio::time::timeout;

use crate::frame::{self, FrameError, MAX_FRAME, Request, Route};
use crate::{FinsOptions, Transport};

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
            FrameError::Stale => Self::Protocol("answer to another request".into()),
            FrameError::Malformed(m) => Self::Protocol(m),
        }
    }
}

fn io(e: &std::io::Error) -> LinkError {
    LinkError::Io(e.kind().to_string())
}

#[derive(Debug)]
enum Socket {
    Tcp(TcpStream),
    Udp(UdpSocket),
}

/// An open connection. The owner takes it out of its slot while it works, so a cancelled
/// exchange drops it.
#[derive(Debug)]
pub(crate) struct Link {
    socket: Socket,
    wait: Duration,
    route: Route,
    sid: u8,
}

/// The node number Omron's automatic address conversion uses: the last byte of the IPv4 address.
fn node_of(ip: IpAddr) -> u8 {
    match ip {
        IpAddr::V4(v) => v.octets()[3],
        IpAddr::V6(v) => v.octets()[15],
    }
}

async fn read_tcp(stream: &mut TcpStream) -> Result<(u32, Vec<u8>), LinkError> {
    let mut head = [0u8; 16];
    stream.read_exact(&mut head).await.map_err(|e| io(&e))?;
    let (command, len) = frame::tcp_header(&head)?;
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).await.map_err(|e| io(&e))?;
    Ok((command, body))
}

impl Link {
    pub(crate) async fn connect(o: &FinsOptions) -> Result<Self, LinkError> {
        timeout(o.timeout, Self::open(o))
            .await
            .map_err(|_| LinkError::Timeout)?
    }

    async fn open(o: &FinsOptions) -> Result<Self, LinkError> {
        let mut route = Route {
            dest_network: o.dest_network,
            dest_node: o.dest_node.unwrap_or(0),
            dest_unit: o.dest_unit,
            source_node: o.source_node.unwrap_or(0),
        };
        let target = (o.host.as_str(), o.port);
        let socket = match o.transport {
            Transport::Tcp => {
                let mut stream = TcpStream::connect(target).await.map_err(|e| io(&e))?;
                stream.set_nodelay(true).map_err(|e| io(&e))?;
                let node = u32::from(route.source_node).to_be_bytes();
                stream
                    .write_all(&frame::tcp(frame::TCP_CONNECT, &node))
                    .await
                    .map_err(|e| io(&e))?;
                let (command, body) = read_tcp(&mut stream).await?;
                let (true, [_, _, _, client, _, _, _, server]) =
                    (command == frame::TCP_CONNECTED, body.as_slice())
                else {
                    return Err(LinkError::Protocol("FINS/TCP handshake failed".into()));
                };
                route.source_node = *client;
                route.dest_node = o.dest_node.unwrap_or(*server);
                Socket::Tcp(stream)
            }
            Transport::Udp => {
                let peer = lookup_host(target)
                    .await
                    .map_err(|e| io(&e))?
                    .next()
                    .ok_or_else(|| LinkError::Io("host has no address".into()))?;
                let local = if peer.is_ipv4() {
                    "0.0.0.0:0"
                } else {
                    "[::]:0"
                };
                let udp = UdpSocket::bind(local).await.map_err(|e| io(&e))?;
                udp.connect(peer).await.map_err(|e| io(&e))?;
                let own = udp.local_addr().map_err(|e| io(&e))?;
                route.source_node = o.source_node.unwrap_or_else(|| node_of(own.ip()));
                route.dest_node = o.dest_node.unwrap_or_else(|| node_of(peer.ip()));
                Socket::Udp(udp)
            }
        };
        Ok(Self {
            socket,
            wait: o.timeout,
            route,
            sid: 0,
        })
    }

    pub(crate) async fn read(&mut self, request: Request) -> Result<Vec<u16>, LinkError> {
        self.sid = self.sid.wrapping_add(1);
        let (sid, command) = (self.sid, frame::read(self.route, self.sid, request));
        let socket = &mut self.socket;
        let exchange = async {
            match socket {
                Socket::Tcp(stream) => {
                    stream
                        .write_all(&frame::tcp(frame::TCP_FRAME, &command))
                        .await
                        .map_err(|e| io(&e))?;
                    let (kind, body) = read_tcp(stream).await?;
                    if kind != frame::TCP_FRAME {
                        return Err(LinkError::Protocol("unexpected FINS/TCP message".into()));
                    }
                    Ok(frame::parse_read(&body, sid, request)?)
                }
                Socket::Udp(udp) => {
                    udp.send(&command).await.map_err(|e| io(&e))?;
                    let mut buf = vec![0u8; MAX_FRAME + 1];
                    loop {
                        let n = udp.recv(&mut buf).await.map_err(|e| io(&e))?;
                        match frame::parse_read(&buf[..n], sid, request) {
                            // A late answer to an earlier request: keep waiting.
                            Err(FrameError::Stale) => {}
                            other => return Ok(other?),
                        }
                    }
                }
            }
        };
        timeout(self.wait, exchange)
            .await
            .map_err(|_| LinkError::Timeout)?
    }

    pub(crate) async fn identify(&mut self) -> Result<Identity, LinkError> {
        self.sid = self.sid.wrapping_add(1);
        let (sid, command) = (self.sid, frame::controller_data(self.route, self.sid));
        let socket = &mut self.socket;
        let exchange = async {
            match socket {
                Socket::Tcp(stream) => {
                    stream
                        .write_all(&frame::tcp(frame::TCP_FRAME, &command))
                        .await
                        .map_err(|e| io(&e))?;
                    let (kind, body) = read_tcp(stream).await?;
                    if kind != frame::TCP_FRAME {
                        return Err(LinkError::Protocol("unexpected FINS/TCP message".into()));
                    }
                    Ok(frame::parse_controller_data(&body, sid)?)
                }
                Socket::Udp(udp) => {
                    udp.send(&command).await.map_err(|e| io(&e))?;
                    let mut buf = vec![0u8; MAX_FRAME + 1];
                    loop {
                        let n = udp.recv(&mut buf).await.map_err(|e| io(&e))?;
                        match frame::parse_controller_data(&buf[..n], sid) {
                            Err(FrameError::Stale) => {}
                            other => return Ok(other?),
                        }
                    }
                }
            }
        };
        timeout(self.wait, exchange)
            .await
            .map_err(|_| LinkError::Timeout)?
    }

    pub(crate) async fn close(self) {
        if let Socket::Tcp(mut stream) = self.socket {
            let _ = stream.shutdown().await;
        }
    }
}
