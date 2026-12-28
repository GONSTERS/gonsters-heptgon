//! In-process meters with switchable faults.
#![allow(dead_code, unreachable_pub, clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Garbage,
    Silent,
    Close,
}

#[derive(Default)]
struct Shared {
    fault: Mutex<Option<Fault>>,
    controls: Mutex<Vec<u8>>,
}

pub struct Mock {
    pub port: u16,
    shared: Arc<Shared>,
    tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

/// The same data as `testenv/simulators/mbus`.
fn response(address: u8) -> Vec<u8> {
    let (status, records): (u8, Vec<u8>) = if address == 1 {
        let mut r = vec![0x04, 0x03];
        r.extend(12345i32.to_le_bytes());
        r.extend([0x02, 0x5A, 215, 0]);
        r.extend([0x0C, 0x14, 0x34, 0x12, 0x00, 0x00]);
        (0, r)
    } else {
        let mut r = vec![0x02, 0xFD, 0x48];
        r.extend(2294i16.to_le_bytes());
        r.extend([0x04, 0x2B]);
        r.extend((-1500i32).to_le_bytes());
        (0x10, r)
    };
    let mut body = vec![0x08, address, 0x72];
    body.extend([
        0x78, 0x56, 0x34, 0x12, 0x24, 0x40, 0x01, 0x04, 0x55, status, 0, 0,
    ]);
    body.extend(records);
    let n = body.len() as u8;
    let sum = body.iter().fold(0u8, |a, b| a.wrapping_add(*b));
    let mut out = vec![0x68, n, n, 0x68];
    out.extend(body);
    out.extend([sum, 0x16]);
    out
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, shared: Arc<Shared>) -> Option<()> {
    loop {
        let mut request = [0u8; 5];
        s.read_exact(&mut request).await.ok()?;
        let (control, address) = (request[1], request[2]);
        shared.controls.lock().unwrap().push(control);
        let fault = *shared.fault.lock().unwrap();
        let out = match fault {
            Some(Fault::Garbage) => vec![0xFF; 8],
            Some(Fault::Silent) => continue,
            Some(Fault::Close) => return None,
            None if address > 2 => continue,
            None if control == 0x40 => vec![0xE5],
            None => response(address),
        };
        s.write_all(&out).await.ok()?;
    }
}

impl Mock {
    /// The same device on a pseudo-terminal; gives the path of the serial line.
    pub fn serial(&self) -> String {
        let (device, path) = heptgon_serial::pty().unwrap();
        tokio::spawn(serve(device, self.shared.clone()));
        path
    }

    pub async fn start() -> Self {
        let mut mock = Self {
            port: 0,
            shared: Arc::default(),
            tasks: Arc::default(),
        };
        mock.listen();
        mock
    }

    pub fn listen(&mut self) {
        let std = std::net::TcpListener::bind(("127.0.0.1", self.port)).unwrap();
        std.set_nonblocking(true).unwrap();
        self.port = std.local_addr().unwrap().port();
        let listener = TcpListener::from_std(std).unwrap();
        let (shared, tasks) = (self.shared.clone(), self.tasks.clone());
        let accept = tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                let shared = shared.clone();
                let h = tokio::spawn(async move {
                    serve(s, shared).await;
                });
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

    pub fn set(&self, fault: Option<Fault>) {
        *self.shared.fault.lock().unwrap() = fault;
    }

    pub fn controls(&self) -> Vec<u8> {
        self.shared.controls.lock().unwrap().clone()
    }
}
