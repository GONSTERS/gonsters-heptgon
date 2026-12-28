//! An in-process MEWTOCOL server with the same data as `testenv/simulators/mewtocol`.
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

fn word(area: &str, n: u32) -> u16 {
    let dt = [
        0x0000, 0x4148, 0xFB2E, 65000, 0x7960, 0xFFFE, 0x2800, 0xEE6B, 0, 0, 0, 4,
    ];
    match area {
        "D" => dt.get(n as usize).copied().unwrap_or(0),
        "L" if n == 5 => 31,
        // R100 and R102: word 10, bits 0 and 2.
        "R" if n == 10 => 0b101,
        _ => 0,
    }
}

fn check(body: &str) -> String {
    format!("{body}{:02X}", body.bytes().fold(0, |a, b| a ^ b))
}

fn answer(line: &str) -> String {
    let error = |code: &str| check(&format!("%01!{code}"));
    let Some(body) = line.get(..line.len().saturating_sub(2)) else {
        return error("41");
    };
    if check(body) != line {
        return error("40");
    }
    let (command, area, fields, width) = if let Some(rest) = body.strip_prefix("%01#RCC") {
        ("RC", rest.get(..1), rest.get(1..), 4)
    } else if let Some(rest) = body.strip_prefix("%01#RD") {
        ("RD", rest.get(..1), rest.get(1..), 5)
    } else {
        return error("42");
    };
    let (Some(area), Some(fields)) = (area, fields) else {
        return error("41");
    };
    let number = |range| fields.get(range).and_then(|s: &str| s.parse::<u32>().ok());
    let (Some(first), Some(last)) = (number(0..width), number(width..2 * width)) else {
        return error("41");
    };
    if last < first || last >= 1024 {
        return error("61");
    }
    let data: String = (first..=last)
        .map(|n| format!("{:04X}", word(area, n).swap_bytes()))
        .collect();
    check(&format!("%01${command}{data}"))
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
                Mode::Plain => format!("{}\r", answer(&line)),
                Mode::Garbage => "?!\r".into(),
                Mode::Silent => continue,
                Mode::Twice => format!("{0}\r{0}\r", answer(&line)),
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
