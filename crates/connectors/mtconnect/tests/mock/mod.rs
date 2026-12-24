//! An in-process agent with switchable faults.
#![allow(dead_code, unreachable_pub, clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Garbage,
    Silent,
    Close,
    Redirect,
    NotFound,
    Huge,
}

#[derive(Default)]
struct Shared {
    fault: Mutex<Option<Fault>>,
    requests: Mutex<Vec<String>>,
}

pub struct Mock {
    pub port: u16,
    shared: Arc<Shared>,
    tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

const DOCUMENT: &str = r#"<?xml version="1.0"?><MTConnectStreams><Streams><DeviceStream name="mill">
<ComponentStream><Samples><Position dataItemId="xpos" timestamp="2026-01-02T03:04:05.5Z">-12.25</Position></Samples>
<Events><PartCount dataItemId="parts" timestamp="2026-01-02T03:04:05Z">42</PartCount>
<Execution dataItemId="exec" timestamp="not a time">ACTIVE</Execution>
<PowerState dataItemId="power">ON</PowerState><Program dataItemId="program">UNAVAILABLE</Program></Events>
<Condition><Fault dataItemId="system">alarm</Fault></Condition>
</ComponentStream></DeviceStream></Streams></MTConnectStreams>"#;

async fn serve(mut s: TcpStream, shared: Arc<Shared>) -> Option<()> {
    let mut request = Vec::new();
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        let mut buf = [0u8; 1024];
        let n = s.read(&mut buf).await.ok().filter(|n| *n > 0)?;
        request.extend(&buf[..n]);
    }
    let line = String::from_utf8_lossy(&request).lines().next()?.to_owned();
    shared.requests.lock().unwrap().push(line);
    let head = |status: &str, len: usize| {
        format!("HTTP/1.1 {status}\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n")
    };
    let fault = *shared.fault.lock().unwrap();
    let out = match fault {
        None => head("200 OK", DOCUMENT.len()) + DOCUMENT,
        Some(Fault::Garbage) => "\u{1}\u{2}garbage\r\n\r\n".to_owned(),
        Some(Fault::Silent) => {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            return None;
        }
        Some(Fault::Close) => return None,
        Some(Fault::Redirect) => {
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 0\r\n\r\n"
                .into()
        }
        Some(Fault::NotFound) => head("404 Not Found", 0),
        Some(Fault::Huge) => head("200 OK", 9 << 20) + &" ".repeat(9 << 20),
    };
    s.write_all(out.as_bytes()).await.ok()?;
    s.shutdown().await.ok()
}

impl Mock {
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

    pub fn requests(&self) -> Vec<String> {
        self.shared.requests.lock().unwrap().clone()
    }
}
