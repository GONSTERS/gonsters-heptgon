//! An in-process SLMP 3E server with a small device memory and switchable faults.
#![allow(dead_code, unreachable_pub, clippy::unwrap_used)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_slmp::{SlmpOptions, XyRadix};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

pub const PLAIN: u8 = 0;
pub const GARBAGE: u8 = 1;
pub const SILENT: u8 = 2;
pub const CLOSE: u8 = 3;
pub const END_CODE: u8 = 4;

/// Devices `0..SIZE` of every code exist.
pub const SIZE: u32 = 1024;

#[derive(Default)]
pub struct Shared {
    /// (device code, number) to value (0 or 1 for bit devices).
    pub mem: Mutex<HashMap<(u8, u32), u16>>,
    pub mode: AtomicU8,
    pub connections: AtomicUsize,
    /// (command, subcommand) of every request.
    pub commands: Mutex<Vec<(u16, u16)>>,
}

pub struct Plc {
    pub port: u16,
    pub shared: Arc<Shared>,
    tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl Plc {
    pub async fn start() -> Self {
        let shared = Arc::new(Shared::default());
        {
            let mut m = shared.mem.lock().unwrap();
            // D0.. : float 12.5, int -1234, uint 65000, int32 -100000, uint32 4000000000, "hello".
            let words: [u16; 13] = [
                0x0000, 0x4148, 0xFB2E, 65000, 0x7960, 0xFFFE, 0x2800, 0xEE6B, 0x6568, 0x6C6C,
                0x006F, 0, 0x0005,
            ];
            for (i, w) in words.into_iter().enumerate() {
                m.insert((0xA8, i as u32), w);
            }
            m.insert((0x90, 0), 1);
            m.insert((0x90, 2), 1);
            m.insert((0x9C, 0x1F), 1);
        }
        let mut plc = Self {
            port: 0,
            shared,
            tasks: Arc::default(),
        };
        plc.listen();
        plc
    }

    pub fn options(&self) -> SlmpOptions {
        SlmpOptions {
            host: "127.0.0.1".into(),
            port: self.port,
            network: 0,
            station: 0xFF,
            module_io: 0x03FF,
            xy_radix: XyRadix::Hex,
            timeout: Duration::from_secs(2),
        }
    }

    pub fn listen(&mut self) {
        let std = std::net::TcpListener::bind(("127.0.0.1", self.port)).unwrap();
        std.set_nonblocking(true).unwrap();
        self.port = std.local_addr().unwrap().port();
        let listener = TcpListener::from_std(std).unwrap();
        let (shared, tasks) = (self.shared.clone(), self.tasks.clone());
        let accept = tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                shared.connections.fetch_add(1, Ordering::Relaxed);
                let h = tokio::spawn(serve(s, shared.clone()));
                tasks.lock().unwrap().push(h);
            }
        });
        self.tasks.lock().unwrap().push(accept);
    }

    /// Closes the listener and every connection.
    pub fn stop(&mut self) {
        for t in self.tasks.lock().unwrap().drain(..) {
            t.abort();
        }
    }
}

async fn serve(mut s: TcpStream, shared: Arc<Shared>) {
    loop {
        let mut head = [0u8; 9];
        if s.read_exact(&mut head).await.is_err() {
            return;
        }
        let mut body = vec![0u8; usize::from(u16::from_le_bytes([head[7], head[8]]))];
        if s.read_exact(&mut body).await.is_err() || body.len() != 12 {
            return;
        }
        let word = |i: usize| u16::from_le_bytes([body[i], body[i + 1]]);
        let (command, sub, count) = (word(2), word(4), word(10));
        shared.commands.lock().unwrap().push((command, sub));
        let first = u32::from_le_bytes([body[6], body[7], body[8], 0]);
        let code = body[9];
        let (mut end, mut data) = (0u16, Vec::new());
        if command != 0x0401 || shared.mode.load(Ordering::Relaxed) == END_CODE {
            end = 0xC059;
        } else if first + u32::from(count) > SIZE {
            end = 0xC056;
        } else {
            let mem = shared.mem.lock().unwrap();
            let get = |i: u16| *mem.get(&(code, first + u32::from(i))).unwrap_or(&0);
            if sub == 1 {
                for i in (0..count).step_by(2) {
                    let low = if i + 1 < count { get(i + 1) } else { 0 };
                    data.push((get(i) as u8) << 4 | low as u8);
                }
            } else {
                for i in 0..count {
                    data.extend(get(i).to_le_bytes());
                }
            }
        }
        let mut reply = vec![0xD0, 0, head[2], head[3], head[4], head[5], head[6]];
        reply.extend((data.len() as u16 + 2).to_le_bytes());
        reply.extend(end.to_le_bytes());
        reply.extend(data);
        match shared.mode.load(Ordering::Relaxed) {
            GARBAGE => reply = b"not an slmp frame".to_vec(),
            SILENT => continue,
            CLOSE => return,
            _ => {}
        }
        if s.write_all(&reply).await.is_err() {
            return;
        }
    }
}
