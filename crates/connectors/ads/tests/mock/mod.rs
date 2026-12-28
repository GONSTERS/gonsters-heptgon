//! An in-process ADS server with scripted variables and switchable faults.
#![allow(dead_code, unreachable_pub, clippy::unwrap_used)]

use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_ads::AdsOptions;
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
    /// (command, index group) of every request.
    pub requests: Mutex<Vec<(u16, u32)>>,
}

fn symbols() -> Vec<(&'static str, u32, Vec<u8>)> {
    let mut name = b"hello".to_vec();
    name.resize(81, 0);
    vec![
        ("MAIN.Real", 4, 12.5f32.to_le_bytes().to_vec()),
        ("MAIN.Int", 2, (-1234i16).to_le_bytes().to_vec()),
        ("MAIN.Dint", 3, (-100_000i32).to_le_bytes().to_vec()),
        ("MAIN.Lreal", 5, 2.25f64.to_le_bytes().to_vec()),
        ("MAIN.Name", 30, name),
        ("MAIN.Flag", 33, vec![1]),
    ]
}

fn le(d: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]])
}

impl Shared {
    fn answer(&self, command: u16, data: &[u8]) -> (u32, Vec<u8>) {
        let (group, offset) = (le(data, 0), le(data, 4));
        self.requests.lock().unwrap().push((command, group));
        let table = symbols();
        if command == 2 {
            let mut list = Vec::new();
            // MAIN.Motor is a structure (type 65).
            let all = table
                .iter()
                .map(|s| (s.0, s.1, s.2.len()))
                .chain([("MAIN.Motor", 65, 8)]);
            for (name, kind, size) in all {
                let entry = 30 + name.len() + 3;
                for v in [entry as u32, 0x4020, 0, size as u32, kind, 0] {
                    list.extend(v.to_le_bytes());
                }
                for v in [name.len() as u16, 0, 0] {
                    list.extend(v.to_le_bytes());
                }
                list.extend(name.as_bytes());
                list.extend([0; 3]);
            }
            return match group {
                0xF00C => {
                    let mut info = 7u32.to_le_bytes().to_vec();
                    info.extend((list.len() as u32).to_le_bytes());
                    (0, info)
                }
                0xF00B => (0, list),
                _ => (0x702, Vec::new()),
            };
        }
        let write = &data[16..];
        let mut out = Vec::new();
        match group {
            0xF009 => {
                let name = std::str::from_utf8(&write[..write.len() - 1]).unwrap();
                let Some(i) = table.iter().position(|s| s.0 == name) else {
                    return (0x710, out);
                };
                for v in [33, 0x4020, i as u32, table[i].2.len() as u32, table[i].1, 0] {
                    out.extend(v.to_le_bytes());
                }
                out.extend([0; 9]);
            }
            _ => {
                let mut values: Vec<u8> = Vec::new();
                for i in 0..offset as usize {
                    let item = le(write, 12 * i + 4) as usize;
                    out.extend(0u32.to_le_bytes());
                    values.extend(&table[item].2);
                }
                out.extend(values);
            }
        }
        (0, out)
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

    pub fn options(&self) -> AdsOptions {
        AdsOptions {
            host: "127.0.0.1".into(),
            port: self.port,
            target_net_id: [5, 1, 2, 3, 1, 1],
            target_port: 851,
            source_net_id: None,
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
        let mut head = [0u8; 38];
        if s.read_exact(&mut head).await.is_err() {
            return;
        }
        let mut data = vec![0u8; le(&head, 26) as usize];
        if s.read_exact(&mut data).await.is_err() {
            return;
        }
        let command = u16::from_le_bytes([head[22], head[23]]);
        let (code, payload) = shared.answer(command, &data);
        let mut body = code.to_le_bytes().to_vec();
        body.extend((payload.len() as u32).to_le_bytes());
        body.extend(payload);
        let mut reply = vec![0, 0];
        reply.extend((32 + body.len() as u32).to_le_bytes());
        reply.extend(&head[14..22]);
        reply.extend(&head[6..14]);
        reply.extend(command.to_le_bytes());
        reply.extend(5u16.to_le_bytes());
        reply.extend((body.len() as u32).to_le_bytes());
        reply.extend(0u32.to_le_bytes());
        reply.extend(&head[34..38]);
        reply.extend(body);
        match shared.mode.load(Ordering::Relaxed) {
            GARBAGE => reply = vec![0xFF; 38],
            SILENT => continue,
            CLOSE => return,
            _ => {}
        }
        if s.write_all(&reply).await.is_err() {
            return;
        }
    }
}
