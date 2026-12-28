//! An in-process DNP3 outstation that does the awkward things: asks for link status, sends
//! confirmed user data, splits the answer in two fragments that need confirming, and sends an
//! unsolicited response in between. It has its own framing code, apart from the crate's.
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
    functions: Mutex<Vec<u8>>,
}

pub struct Mock {
    pub addr: String,
    shared: Arc<Shared>,
    tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

fn crc(data: &[u8]) -> [u8; 2] {
    let mut c = 0u16;
    for b in data {
        c ^= u16::from(*b);
        for _ in 0..8 {
            c = if c & 1 == 1 {
                (c >> 1) ^ 0xA6BC
            } else {
                c >> 1
            };
        }
    }
    (!c).to_le_bytes()
}

fn frame(control: u8, user: &[u8]) -> Vec<u8> {
    // Destination is the master (1), source the outstation (10).
    let mut out = vec![0x05, 0x64, 5 + user.len() as u8, control, 1, 0, 10, 0];
    out.extend(crc(&out));
    for block in user.chunks(16) {
        out.extend(block);
        out.extend(crc(block));
    }
    out
}

/// `segment` is the transport sequence; every answer here fits one segment.
fn fragment(control: u8, link: u8, segment: &mut u8, app: &[u8]) -> Vec<u8> {
    let mut user = vec![0xC0 | *segment];
    *segment = (*segment + 1) & 0x3F;
    user.extend(app);
    frame(link | control, &user)
}

/// The same values as `testenv/simulators/dnp3`, in two halves.
fn objects() -> [Vec<u8>; 2] {
    let mut a = vec![1, 2, 0x00, 0, 1, 0x81, 0x01];
    a.extend([30, 1, 0x00, 0, 0, 0x01]);
    a.extend((-1234i32).to_le_bytes());
    a.extend([30, 5, 0x00, 1, 1, 0x01]);
    a.extend(21.5f32.to_le_bytes());
    let mut b = vec![30, 1, 0x00, 2, 2, 0x00, 0, 0, 0, 0];
    b.extend([20, 1, 0x28, 1, 0, 0, 0, 0x01]);
    b.extend(4_000_000_000u32.to_le_bytes());
    b.extend([40, 2, 0x17, 1, 0, 0x01, 7, 0]);
    [a, b]
}

async fn read_frame<S: AsyncRead + Unpin>(s: &mut S) -> Option<(u8, u16, Vec<u8>)> {
    let mut head = [0u8; 10];
    s.read_exact(&mut head).await.ok()?;
    assert_eq!(crc(&head[..8]), [head[8], head[9]], "header CRC");
    let n = usize::from(head[2]) - 5;
    let mut body = vec![0u8; n + 2 * n.div_ceil(16)];
    s.read_exact(&mut body).await.ok()?;
    let user = body
        .chunks(18)
        .flat_map(|b| {
            assert_eq!(crc(&b[..b.len() - 2]), [b[b.len() - 2], b[b.len() - 1]]);
            b[..b.len() - 2].to_vec()
        })
        .collect();
    Some((head[3], u16::from_le_bytes([head[4], head[5]]), user))
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, shared: Arc<Shared>) -> Option<()> {
    let mut segment = 0;
    loop {
        let (control, destination, user) = read_frame(&mut s).await?;
        if destination != 10 || control & 0x0F != 4 || user.len() < 3 {
            continue;
        }
        let (sequence, function) = (user[1] & 0x0F, user[2]);
        shared.functions.lock().unwrap().push(function);
        if function != 1 {
            continue;
        }
        let fault = *shared.fault.lock().unwrap();
        match fault {
            Some(Fault::Garbage) => {
                s.write_all(&[0xFF; 10]).await.ok()?;
                continue;
            }
            Some(Fault::Silent) => continue,
            Some(Fault::Close) => return Some(()),
            None => {}
        }
        let [a, b] = objects();
        // Request link status, then an unsolicited response that wants a confirm.
        s.write_all(&frame(0x49, &[])).await.ok()?;
        let unsolicited = [0xF0, 0x82, 0, 0];
        s.write_all(&fragment(0x04, 0x40, &mut segment, &unsolicited))
            .await
            .ok()?;
        // First fragment as confirmed user data, asking for an application confirm.
        let mut first = vec![0x80 | 0x20 | sequence, 0x81, 0, 0];
        first.extend(a);
        s.write_all(&fragment(0x03, 0x40, &mut segment, &first))
            .await
            .ok()?;
        let mut last = vec![0x40 | ((sequence + 1) & 0x0F), 0x81, 0, 0];
        last.extend(b);
        s.write_all(&fragment(0x04, 0x40, &mut segment, &last))
            .await
            .ok()?;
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
        let mock = Self {
            addr: String::new(),
            shared: Arc::default(),
            tasks: Arc::default(),
        };
        let mut mock = mock;
        mock.listen();
        mock
    }

    pub fn listen(&mut self) {
        let at = if self.addr.is_empty() {
            "127.0.0.1:0"
        } else {
            &self.addr
        };
        let std = std::net::TcpListener::bind(at).unwrap();
        std.set_nonblocking(true).unwrap();
        self.addr = std.local_addr().unwrap().to_string();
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

    pub fn functions(&self) -> Vec<u8> {
        self.shared.functions.lock().unwrap().clone()
    }
}
