//! An in-process Host Link server with the same data as `testenv/simulators/hostlink`.
#![allow(dead_code, unreachable_pub, clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Plain,
    Garbage,
    Silent,
    /// Two answers for one request.
    Twice,
}

#[derive(Default)]
struct Shared {
    mode: Mutex<Mode>,
    commands: Mutex<Vec<String>>,
}

pub struct Plc {
    pub port: u16,
    shared: Arc<Shared>,
    tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

fn word(device: &str, n: u32) -> u16 {
    let dm = [
        0x0000, 0x4148, 0xFB2E, 65000, 0x7960, 0xFFFE, 0x2800, 0xEE6B, 0, 0, 0, 4,
    ];
    match device {
        "DM" => dm.get(n as usize).copied().unwrap_or(0),
        "W" if n == 0x1F => 31,
        "MR" if n == 16 || n == 18 => 1,
        _ => 0,
    }
}

fn answer(line: &str) -> String {
    // Start of communication, sent over a serial line only.
    if line == "CR" {
        return "CC".into();
    }
    let parts: Vec<_> = line.split(' ').collect();
    let ["RDS", target, count] = parts.as_slice() else {
        return "E1".into();
    };
    let target = target.strip_suffix(".U").unwrap_or(target);
    let split = target.find(|c: char| c.is_ascii_digit()).unwrap_or(0);
    let (device, number) = target.split_at(split);
    let radix = if device == "W" { 16 } else { 10 };
    let (Ok(n), Ok(count)) = (u32::from_str_radix(number, radix), count.parse::<u32>()) else {
        return "E1".into();
    };
    let first = if device == "MR" {
        n / 100 * 16 + n % 100
    } else {
        n
    };
    if first + count > 1024 {
        return "E0".into();
    }
    let values: Vec<_> = (first..first + count)
        .map(|n| word(device, n).to_string())
        .collect();
    values.join(" ")
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, shared: Arc<Shared>) {
    let mut buf = Vec::new();
    let mut part = [0u8; 512];
    while let Ok(n @ 1..) = s.read(&mut part).await {
        buf.extend(&part[..n]);
        while let Some(end) = buf.iter().position(|b| *b == b'\r') {
            let line = String::from_utf8_lossy(&buf[..end]).into_owned();
            buf.drain(..=end);
            shared.commands.lock().unwrap().push(line.clone());
            let mode = *shared.mode.lock().unwrap();
            let reply = match mode {
                Mode::Plain => format!("{}\r\n", answer(&line)),
                Mode::Garbage => "?!\r\n".into(),
                Mode::Silent => continue,
                Mode::Twice => format!("{0}\r\n{0}\r\n", answer(&line)),
            };
            if s.write_all(reply.as_bytes()).await.is_err() {
                return;
            }
        }
    }
}

impl Plc {
    /// The same device on a pseudo-terminal; gives the path of the serial line.
    pub fn serial(&self) -> String {
        let (device, path) = heptgon_serial::pty().unwrap();
        tokio::spawn(serve(device, self.shared.clone()));
        path
    }

    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut plc = Self {
            port: listener.local_addr().unwrap().port(),
            shared: Arc::default(),
            tasks: Arc::default(),
        };
        drop(listener);
        plc.listen();
        plc
    }

    pub fn listen(&mut self) {
        let std = std::net::TcpListener::bind(("127.0.0.1", self.port)).unwrap();
        std.set_nonblocking(true).unwrap();
        let listener = TcpListener::from_std(std).unwrap();
        let (shared, tasks) = (self.shared.clone(), self.tasks.clone());
        let accept = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let h = tokio::spawn(serve(stream, shared.clone()));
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

    pub fn set(&self, mode: Mode) {
        *self.shared.mode.lock().unwrap() = mode;
    }

    pub fn commands(&self) -> Vec<String> {
        self.shared.commands.lock().unwrap().clone()
    }
}
