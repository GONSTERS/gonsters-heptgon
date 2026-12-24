//! An in-process BACnet/IP device with scripted objects and switchable faults.
#![allow(dead_code, unreachable_pub, clippy::unwrap_used)]

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_connector_bacnet::BacnetOptions;
use tokio::net::UdpSocket;
use tokio::task::JoinHandle;

pub const PLAIN: u8 = 0;
pub const GARBAGE: u8 = 1;
pub const SILENT: u8 = 2;
/// Drop every other request, as a lossy network would.
pub const LOSSY: u8 = 3;

#[derive(Default)]
pub struct Shared {
    pub mode: AtomicU8,
    /// Service choice of every request.
    pub services: Mutex<Vec<u8>>,
}

fn real(v: f32) -> Vec<u8> {
    let mut out = vec![0x44];
    out.extend(v.to_be_bytes());
    out
}

fn objects(kind: u32, instance: u32) -> Option<(Vec<u8>, u8)> {
    let mut name = vec![0x75, 6, 0];
    name.extend(b"hello");
    Some(match (kind, instance) {
        (0, 1) => (real(12.5), 0),
        (0, 2) => (real(1.0), 0x40),
        (0, 3) => (real(2.0), 0x10),
        (2, 1) => (vec![0x32, 0xFB, 0x2E], 0),
        (3, 1) => (vec![0x91, 1], 0),
        (13, 1) => (vec![0x21, 3], 0),
        (2, 9) => (name, 0),
        _ => return None,
    })
}

impl Shared {
    fn answer(&self, d: &[u8]) -> Vec<u8> {
        let (invoke, service, p) = (d[8], d[9], &d[10..]);
        self.services.lock().unwrap().push(service);
        let (mut kind, mut body) = (0x30u8, Vec::new());
        if service == 12 {
            body.extend(&p[..5]);
            body.extend([0x19, 75, 0x3E, 0xC4, 2, 0, 0, 1, 0x3F]);
        } else {
            let id = u32::from_be_bytes([p[1], p[2], p[3], p[4]]);
            match objects(id >> 22, id & 0x3F_FFFF) {
                Some((value, flags)) => {
                    body.extend(&p[..5]);
                    body.extend([0x1E, 0x29, 85, 0x4E]);
                    body.extend(value);
                    body.extend([0x4F, 0x29, 111, 0x4E, 0x82, 4, flags, 0x4F, 0x1F]);
                }
                None => {
                    kind = 0x50;
                    body.extend([0x91, 1, 0x91, 31]);
                }
            }
        }
        let mut apdu = vec![1, 0, kind, invoke, service];
        apdu.extend(body);
        let mut out = vec![0x81, 0x0A];
        out.extend((apdu.len() as u16 + 4).to_be_bytes());
        out.extend(apdu);
        out
    }
}

pub struct Device {
    pub port: u16,
    pub shared: Arc<Shared>,
    task: Option<JoinHandle<()>>,
}

impl Device {
    pub async fn start() -> Self {
        let mut d = Self {
            port: 0,
            shared: Arc::default(),
            task: None,
        };
        d.listen();
        d
    }

    pub fn options(&self) -> BacnetOptions {
        BacnetOptions {
            host: "127.0.0.1".into(),
            port: self.port,
            timeout: Duration::from_millis(600),
        }
    }

    pub fn listen(&mut self) {
        let std = std::net::UdpSocket::bind(("127.0.0.1", self.port)).unwrap();
        std.set_nonblocking(true).unwrap();
        self.port = std.local_addr().unwrap().port();
        let socket = UdpSocket::from_std(std).unwrap();
        let shared = self.shared.clone();
        self.task = Some(tokio::spawn(async move {
            let mut buf = [0u8; 1500];
            let mut seen = 0u32;
            while let Ok((n, peer)) = socket.recv_from(&mut buf).await {
                seen += 1;
                let reply = match shared.mode.load(Ordering::Relaxed) {
                    SILENT => continue,
                    LOSSY if seen % 2 == 1 => continue,
                    GARBAGE => vec![0x81, 0x0A, 0, 9, 1, 0, 0x30, buf[8], 14],
                    _ => shared.answer(&buf[..n]),
                };
                let _ = socket.send_to(&reply, peer).await;
            }
        }));
    }

    pub fn stop(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }
}
