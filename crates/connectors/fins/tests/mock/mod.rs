//! An in-process FINS server (TCP and UDP) with a small memory and switchable faults.
#![allow(dead_code, unreachable_pub, clippy::unwrap_used)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_fins::{FinsOptions, Transport};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::task::JoinHandle;

pub const PLAIN: u8 = 0;
pub const GARBAGE: u8 = 1;
pub const SILENT: u8 = 2;
pub const END_CODE: u8 = 3;
/// UDP: a stale answer (old service id) before the right one.
pub const STALE_FIRST: u8 = 4;

/// Words `0..SIZE` of every word area exist.
pub const SIZE: u32 = 1024;

#[derive(Default)]
pub struct Shared {
    /// (word area code, address) to value.
    pub mem: Mutex<HashMap<(u8, u16), u16>>,
    pub mode: AtomicU8,
    pub connections: AtomicUsize,
    /// (MRC, SRC) of every command.
    pub commands: Mutex<Vec<(u8, u8)>>,
}

impl Shared {
    fn answer(&self, f: &[u8]) -> Vec<u8> {
        let mode = self.mode.load(Ordering::Relaxed);
        self.commands.lock().unwrap().push((f[10], f[11]));
        let (area, word, bit) = (f[12], u16::from_be_bytes([f[13], f[14]]), f[15]);
        let count = u16::from_be_bytes([f[16], f[17]]);
        let bits = area < 0x80;
        let word_area = if bits {
            if area == 0x02 { 0x82 } else { area + 0x80 }
        } else {
            area
        };
        let (mut end, mut data) = (0u16, Vec::new());
        let last = if bits {
            u32::from(word) + (u32::from(bit) + u32::from(count)) / 16
        } else {
            u32::from(word) + u32::from(count)
        };
        if f[10..12] != [1, 1] || mode == END_CODE {
            end = 0x0401;
        } else if last > SIZE {
            end = 0x1104;
        } else {
            let mem = self.mem.lock().unwrap();
            let get = |w: u16| *mem.get(&(word_area, w)).unwrap_or(&0);
            for i in 0..count {
                if bits {
                    let n = u32::from(word) * 16 + u32::from(bit) + u32::from(i);
                    data.push((get((n / 16) as u16) >> (n % 16) & 1) as u8);
                } else {
                    data.extend(get(word + i).to_be_bytes());
                }
            }
        }
        let mut r = vec![
            0xC0, 0, 2, f[6], f[7], f[8], f[3], f[4], f[5], f[9], f[10], f[11],
        ];
        r.extend(end.to_be_bytes());
        r.extend(data);
        r
    }
}

pub struct Plc {
    pub port: u16,
    pub shared: Arc<Shared>,
    transport: Transport,
    tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl Plc {
    pub async fn start(transport: Transport) -> Self {
        let shared = Arc::new(Shared::default());
        {
            let mut m = shared.mem.lock().unwrap();
            // D0.. : float 12.5, int -1234, uint 65000, int32 -100000, uint32 4000000000, "hello".
            let words: [u16; 12] = [
                0x0000, 0x4148, 0xFB2E, 65000, 0x7960, 0xFFFE, 0x2800, 0xEE6B, 0x6865, 0x6C6C,
                0x6F00, 0x0004,
            ];
            for (i, w) in words.into_iter().enumerate() {
                m.insert((0x82, i as u16), w);
            }
            m.insert((0xB0, 0), 0b101); // CIO0.00 and CIO0.02
        }
        let mut plc = Self {
            port: 0,
            shared,
            transport,
            tasks: Arc::default(),
        };
        plc.listen();
        plc
    }

    pub fn options(&self) -> FinsOptions {
        FinsOptions {
            host: "127.0.0.1".into(),
            port: self.port,
            transport: self.transport,
            dest_network: 0,
            dest_node: None,
            dest_unit: 0,
            source_node: None,
            timeout: Duration::from_secs(2),
        }
    }

    pub fn listen(&mut self) {
        let addr = ("127.0.0.1", self.port);
        let shared = self.shared.clone();
        let task = if self.transport == Transport::Tcp {
            let std = std::net::TcpListener::bind(addr).unwrap();
            std.set_nonblocking(true).unwrap();
            self.port = std.local_addr().unwrap().port();
            let listener = TcpListener::from_std(std).unwrap();
            let tasks = self.tasks.clone();
            tokio::spawn(async move {
                while let Ok((s, _)) = listener.accept().await {
                    shared.connections.fetch_add(1, Ordering::Relaxed);
                    let h = tokio::spawn(serve_tcp(s, shared.clone()));
                    tasks.lock().unwrap().push(h);
                }
            })
        } else {
            let std = std::net::UdpSocket::bind(addr).unwrap();
            std.set_nonblocking(true).unwrap();
            self.port = std.local_addr().unwrap().port();
            tokio::spawn(serve_udp(UdpSocket::from_std(std).unwrap(), shared))
        };
        self.tasks.lock().unwrap().push(task);
    }

    pub fn stop(&mut self) {
        for t in self.tasks.lock().unwrap().drain(..) {
            t.abort();
        }
    }
}

fn wrap(command: u32, body: &[u8]) -> Vec<u8> {
    let mut out = b"FINS".to_vec();
    out.extend((body.len() as u32 + 8).to_be_bytes());
    out.extend(command.to_be_bytes());
    out.extend([0; 4]);
    out.extend(body);
    out
}

async fn serve_tcp(mut s: TcpStream, shared: Arc<Shared>) {
    loop {
        let mut head = [0u8; 16];
        if s.read_exact(&mut head).await.is_err() {
            return;
        }
        let len = u32::from_be_bytes([head[4], head[5], head[6], head[7]]) as usize - 8;
        let mut body = vec![0u8; len];
        if s.read_exact(&mut body).await.is_err() {
            return;
        }
        let reply = if head[11] == 0 {
            wrap(1, &[0, 0, 0, 9, 0, 0, 0, 1])
        } else {
            let answer = wrap(2, &shared.answer(&body));
            match shared.mode.load(Ordering::Relaxed) {
                GARBAGE => b"not a FINS/TCP message".to_vec(),
                SILENT => continue,
                _ => answer,
            }
        };
        if s.write_all(&reply).await.is_err() {
            return;
        }
    }
}

async fn serve_udp(udp: UdpSocket, shared: Arc<Shared>) {
    let mut buf = [0u8; 2048];
    while let Ok((n, peer)) = udp.recv_from(&mut buf).await {
        let mut reply = shared.answer(&buf[..n]);
        match shared.mode.load(Ordering::Relaxed) {
            GARBAGE => reply = b"nonsense".to_vec(),
            SILENT => continue,
            STALE_FIRST => {
                let mut old = reply.clone();
                old[9] = old[9].wrapping_sub(1);
                let _ = udp.send_to(&old, peer).await;
            }
            _ => {}
        }
        let _ = udp.send_to(&reply, peer).await;
    }
}
