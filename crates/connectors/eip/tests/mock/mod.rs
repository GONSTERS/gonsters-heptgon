//! An in-process EtherNet/IP server with scripted tags and switchable faults.
#![allow(dead_code, unreachable_pub, clippy::unwrap_used)]

use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_eip::EipOptions;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

pub const PLAIN: u8 = 0;
pub const GARBAGE: u8 = 1;
pub const SILENT: u8 = 2;
pub const CLOSE: u8 = 3;

#[derive(Default)]
pub struct Shared {
    pub mode: AtomicU8,
    pub connections: AtomicUsize,
    /// Every CIP service seen, envelopes included.
    pub services: Mutex<Vec<u8>>,
    /// Number of `SendRRData` requests.
    pub requests: AtomicUsize,
}

fn tag(path: &[u8]) -> Option<Vec<u8>> {
    let name = |n: &str| {
        let mut p = vec![0x91, n.len() as u8];
        p.extend(n.as_bytes());
        if n.len() % 2 == 1 {
            p.push(0);
        }
        p
    };
    let typed = |code: u8, data: &[u8]| {
        let mut v = vec![code, 0];
        v.extend(data);
        v
    };
    let mut string = vec![0xA0, 0x02, 0xCE, 0x0F, 5, 0, 0, 0];
    string.extend(b"hello");
    string.resize(8 + 84, 0);
    let mut element = name("Line");
    element.extend([0x28, 3]);
    element.extend(name("Count"));
    let mut program = name("Program:Main");
    program.extend(name("Speed"));
    let table = [
        (name("Real"), typed(0xCA, &12.5f32.to_le_bytes())),
        (name("Int"), typed(0xC3, &(-1234i16).to_le_bytes())),
        (name("Dint"), typed(0xC4, &(-100_000i32).to_le_bytes())),
        (
            name("Lint"),
            typed(0xC5, &(-5_000_000_000i64).to_le_bytes()),
        ),
        (name("Lreal"), typed(0xCB, &2.25f64.to_le_bytes())),
        (name("Flag"), typed(0xC1, &[1])),
        (name("Word"), typed(0xC4, &0x200i32.to_le_bytes())),
        (name("Name"), string),
        (element, typed(0xC4, &77i32.to_le_bytes())),
        (program, typed(0xC3, &1500i16.to_le_bytes())),
    ];
    table.into_iter().find(|(p, _)| p == path).map(|(_, v)| v)
}

impl Shared {
    fn cip(&self, m: &[u8]) -> Vec<u8> {
        let (service, words) = (m[0], usize::from(m[1]));
        let (path, data) = m[2..].split_at(words * 2);
        self.services.lock().unwrap().push(service);
        let mut r = vec![service | 0x80, 0, 0, 0];
        match service {
            0x52 => {
                let size = usize::from(u16::from_le_bytes([data[2], data[3]]));
                return self.cip(&data[4..4 + size]);
            }
            0x0A => {
                let at =
                    |i: usize| usize::from(u16::from_le_bytes([data[2 + 2 * i], data[3 + 2 * i]]));
                let n = usize::from(u16::from_le_bytes([data[0], data[1]]));
                let replies: Vec<_> = (0..n)
                    .map(|i| {
                        let end = if i + 1 < n { at(i + 1) } else { data.len() };
                        self.cip(&data[at(i)..end])
                    })
                    .collect();
                if replies.iter().any(|r| r[2] != 0) {
                    r[2] = 0x1E;
                }
                r.extend((n as u16).to_le_bytes());
                let mut offset = 2 + 2 * n;
                for reply in &replies {
                    r.extend((offset as u16).to_le_bytes());
                    offset += reply.len();
                }
                r.extend(replies.concat());
            }
            0x4C => match tag(path) {
                Some(v) => r.extend(v),
                None => r[2] = 0x04,
            },
            0x55 => {
                // Instance, name, type, by scope. Three to a page.
                let program = path.len() > 6;
                let start = u32::from(u16::from_le_bytes([
                    path[path.len() - 2],
                    path[path.len() - 1],
                ]));
                let all: &[(u32, &str, u16)] = if program {
                    &[(1, "Speed", 0x00C3)]
                } else {
                    &[
                        (1, "Real", 0x00CA),
                        (2, "Name", 0x8FCE),
                        (3, "Motor", 0x8123),
                        (5, "Counts", 0x20C4),
                        (9, "__internal", 0x00C4),
                        (12, "System", 0x10C4),
                        (20, "Program:Main", 0x1068),
                    ]
                };
                let left: Vec<_> = all.iter().filter(|e| e.0 >= start).collect();
                for (instance, name, kind) in left.iter().take(3).copied() {
                    r.extend(instance.to_le_bytes());
                    r.extend((name.len() as u16).to_le_bytes());
                    r.extend(name.as_bytes());
                    r.extend(kind.to_le_bytes());
                }
                if left.len() > 3 {
                    r[2] = 6;
                }
            }
            _ => r[2] = 0x08,
        }
        r
    }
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

    pub fn options(&self) -> EipOptions {
        EipOptions {
            host: "127.0.0.1".into(),
            port: self.port,
            slot: None,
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

async fn serve(mut s: TcpStream, shared: Arc<Shared>) {
    loop {
        let mut head = [0u8; 24];
        if s.read_exact(&mut head).await.is_err() {
            return;
        }
        let mut body = vec![0u8; usize::from(u16::from_le_bytes([head[2], head[3]]))];
        if s.read_exact(&mut body).await.is_err() {
            return;
        }
        let mut reply = head.to_vec();
        let out = match head[0] {
            0x65 => {
                reply[4..8].copy_from_slice(&0x1234u32.to_le_bytes());
                body
            }
            0x6F => {
                shared.requests.fetch_add(1, Ordering::Relaxed);
                let size = usize::from(u16::from_le_bytes([body[14], body[15]]));
                let answer = shared.cip(&body[16..16 + size]);
                let mut d = vec![0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0xB2, 0];
                d.extend((answer.len() as u16).to_le_bytes());
                d.extend(answer);
                d
            }
            _ => return,
        };
        reply[2..4].copy_from_slice(&(out.len() as u16).to_le_bytes());
        reply.extend(out);
        match shared.mode.load(Ordering::Relaxed) {
            GARBAGE => reply = vec![0xFF; 24],
            SILENT => continue,
            CLOSE => return,
            _ => {}
        }
        if s.write_all(&reply).await.is_err() {
            return;
        }
    }
}
