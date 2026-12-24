//! An in-process IEC 104 station with scripted objects and switchable faults.
#![allow(dead_code, unreachable_pub, clippy::unwrap_used)]

use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_iec104::Iec104Options;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

pub const PLAIN: u8 = 0;
pub const GARBAGE: u8 = 1;
pub const SILENT: u8 = 2;
pub const CLOSE: u8 = 3;
pub const NEGATIVE: u8 = 4;

#[derive(Default)]
pub struct Shared {
    pub mode: AtomicU8,
    pub connections: AtomicUsize,
    /// Type id of every data frame received.
    pub types: Mutex<Vec<u8>>,
    /// S frames received.
    pub acks: AtomicUsize,
}

pub struct Plc {
    pub port: u16,
    pub shared: Arc<Shared>,
    tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl Plc {
    pub async fn start() -> Self {
        let mut plc = Self {
            port: 0,
            shared: Arc::default(),
            tasks: Arc::default(),
        };
        plc.listen();
        plc
    }

    pub fn options(&self) -> Iec104Options {
        Iec104Options {
            host: "127.0.0.1".into(),
            port: self.port,
            common_address: 1,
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

    pub fn stop(&mut self) {
        for t in self.tasks.lock().unwrap().drain(..) {
            t.abort();
        }
    }
}

fn objects() -> Vec<(u8, u8, Vec<u8>)> {
    let mut floats = vec![0x90, 1, 0];
    floats.extend(12.5f32.to_le_bytes());
    floats.push(0);
    floats.extend([0x91, 1, 0]);
    floats.extend(1.0f32.to_le_bytes());
    floats.push(0x80);
    floats.extend([0x92, 1, 0]);
    floats.extend(2.0f32.to_le_bytes());
    floats.push(0x40);
    vec![
        // Two single points from address 100, in sequence.
        (1, 0x82, vec![100, 0, 0, 1, 0]),
        (3, 2, vec![200, 0, 0, 2, 201, 0, 0, 0]),
        (11, 1, vec![0x2C, 1, 0, 0x2E, 0xFB, 0]),
        (13, 3, floats),
        (15, 1, vec![0xF4, 1, 0, 0x67, 0x12, 0, 0, 0]),
    ]
}

async fn serve(mut s: TcpStream, shared: Arc<Shared>) {
    let (mut sent, mut received) = (0u16, 0u16);
    loop {
        let mut head = [0u8; 2];
        if s.read_exact(&mut head).await.is_err() {
            return;
        }
        let mut body = vec![0u8; usize::from(head[1])];
        if s.read_exact(&mut body).await.is_err() {
            return;
        }
        let mut reply = Vec::new();
        if body[0] == 0x07 {
            reply.extend([0x68, 4, 0x0B, 0, 0, 0]);
        } else if body[0] == 0x01 {
            shared.acks.fetch_add(1, Ordering::Relaxed);
        } else if body[0] & 1 == 0 {
            received += 1;
            shared.types.lock().unwrap().push(body[4]);
            let mode = shared.mode.load(Ordering::Relaxed);
            let mut push = |type_id: u8, count: u8, cause: u8, payload: &[u8]| {
                reply.extend([0x68, 10 + payload.len() as u8]);
                reply.extend((sent << 1).to_le_bytes());
                reply.extend((received << 1).to_le_bytes());
                reply.extend([type_id, count, cause, 0, 1, 0]);
                reply.extend(payload);
                sent += 1;
            };
            if mode == NEGATIVE {
                push(100, 1, 7 | 0x40, &[0, 0, 0, 20]);
            } else {
                push(100, 1, 7, &[0, 0, 0, 20]);
                for (type_id, count, payload) in objects() {
                    push(type_id, count, 20, &payload);
                }
                push(100, 1, 10, &[0, 0, 0, 20]);
            }
            match mode {
                GARBAGE => reply = vec![0xFF; 8],
                SILENT => continue,
                CLOSE => return,
                _ => {}
            }
        }
        if !reply.is_empty() && s.write_all(&reply).await.is_err() {
            return;
        }
    }
}
