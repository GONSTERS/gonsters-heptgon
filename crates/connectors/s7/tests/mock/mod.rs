//! An in-process S7 server for tests: a scripted memory map, a request log, and fault switches.
#![allow(dead_code, unreachable_pub, clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use heptgon_connector_s7::S7Options;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub const PLAIN: u8 = 0;
pub const GARBAGE: u8 = 1;
pub const SILENT: u8 = 2;
pub const CLOSE: u8 = 3;
pub const WRONG_REFERENCE: u8 = 4;
pub const HEADER_ERROR: u8 = 5;

/// Area byte of the request and the data of that area (`db` is 0 outside data blocks).
pub type Memory = HashMap<(u8, u16), Vec<u8>>;

pub struct Plc {
    pub port: u16,
    pub mem: Arc<Mutex<Memory>>,
    /// S7 function code of every job received.
    pub functions: Arc<Mutex<Vec<u8>>>,
    /// Item counts of the read jobs received.
    pub reads: Arc<Mutex<Vec<usize>>>,
    pub mode: Arc<AtomicU8>,
    pub connections: Arc<AtomicUsize>,
    task: Option<JoinHandle<()>>,
    pdu: u16,
}

fn frame(payload: &[u8]) -> Vec<u8> {
    let mut v = vec![3, 0];
    v.extend_from_slice(&u16::try_from(payload.len() + 4).unwrap().to_be_bytes());
    v.extend_from_slice(payload);
    v
}

fn answer(reference: [u8; 2], params: &[u8], data: &[u8], error: [u8; 2]) -> Vec<u8> {
    let mut v = vec![2, 0xF0, 0x80, 0x32, 3, 0, 0, reference[0], reference[1]];
    v.extend_from_slice(&u16::try_from(params.len()).unwrap().to_be_bytes());
    v.extend_from_slice(&u16::try_from(data.len()).unwrap().to_be_bytes());
    v.extend_from_slice(&error);
    v.extend_from_slice(params);
    v.extend_from_slice(data);
    frame(&v)
}

impl Plc {
    pub fn standard_memory() -> Memory {
        let mut db1 = vec![0u8; 256];
        db1[0..4].copy_from_slice(&12.5f32.to_be_bytes());
        db1[4..6].copy_from_slice(&(-1234i16).to_be_bytes());
        db1[6..8].copy_from_slice(&65000u16.to_be_bytes());
        db1[8..12].copy_from_slice(&(-100_000i32).to_be_bytes());
        db1[12..16].copy_from_slice(&4_000_000_000u32.to_be_bytes());
        db1[16] = 0b0000_0101;
        db1[20] = 8;
        db1[21] = 5;
        db1[22..27].copy_from_slice(b"hello");
        let mut mem = Memory::new();
        mem.insert((0x84, 1), db1);
        let mut m = vec![0u8; 64];
        m[0..2].copy_from_slice(&77i16.to_be_bytes());
        mem.insert((0x83, 0), m);
        mem.insert((0x81, 0), vec![0b11, 0, 0, 0, 0, 0, 0, 0]);
        mem.insert((0x82, 0), vec![0b1, 0, 0, 0, 0, 0, 0, 0]);
        mem
    }

    pub async fn start(pdu: u16) -> Self {
        let mut plc = Self {
            port: 0,
            mem: Arc::new(Mutex::new(Self::standard_memory())),
            functions: Arc::default(),
            reads: Arc::default(),
            mode: Arc::new(AtomicU8::new(PLAIN)),
            connections: Arc::default(),
            task: None,
            pdu,
        };
        plc.listen();
        plc
    }

    /// Starts (or restarts, on the same port) the listener.
    pub fn listen(&mut self) {
        let listener = loop {
            // The port may still be closing after a stop: retry for a moment.
            match std::net::TcpListener::bind(("127.0.0.1", self.port)) {
                Ok(l) => break l,
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
            }
        };
        listener.set_nonblocking(true).unwrap();
        let listener = TcpListener::from_std(listener).unwrap();
        self.port = listener.local_addr().unwrap().port();
        let (mem, functions, reads, mode, connections, pdu) = (
            self.mem.clone(),
            self.functions.clone(),
            self.reads.clone(),
            self.mode.clone(),
            self.connections.clone(),
            self.pdu,
        );
        self.task = Some(tokio::spawn(async move {
            let mut clients = tokio::task::JoinSet::new();
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                connections.fetch_add(1, Ordering::Relaxed);
                let (mem, functions, reads, mode) =
                    (mem.clone(), functions.clone(), reads.clone(), mode.clone());
                clients.spawn(async move {
                    loop {
                        let mut head = [0u8; 4];
                        if sock.read_exact(&mut head).await.is_err() {
                            return;
                        }
                        let n = usize::from(u16::from_be_bytes([head[2], head[3]])) - 4;
                        let mut body = vec![0u8; n];
                        if sock.read_exact(&mut body).await.is_err() {
                            return;
                        }
                        let reply = if body.get(1) == Some(&0xE0) {
                            frame(&[6, 0xD0, 0, 1, 0, 0, 0])
                        } else {
                            let s7 = &body[3..];
                            let reference = [s7[4], s7[5]];
                            let plen = usize::from(u16::from_be_bytes([s7[6], s7[7]]));
                            let params = &s7[10..10 + plen];
                            functions.lock().unwrap().push(params[0]);
                            match (mode.load(Ordering::Relaxed), params[0]) {
                                (SILENT, 4) => continue,
                                (CLOSE, 4) => return,
                                (GARBAGE, 4) => frame(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13]),
                                (HEADER_ERROR, 4) => answer(reference, &[], &[], [0x81, 0x04]),
                                (m, 240) | (m, 4) => {
                                    let reference = if m == WRONG_REFERENCE && params[0] == 4 {
                                        [0xFF, 0xFF]
                                    } else {
                                        reference
                                    };
                                    if params[0] == 240 {
                                        let asked = u16::from_be_bytes([params[6], params[7]]);
                                        let mut p = vec![240, 0, 0, 1, 0, 1];
                                        p.extend_from_slice(&asked.min(pdu).to_be_bytes());
                                        answer(reference, &p, &[], [0, 0])
                                    } else {
                                        reads.lock().unwrap().push(usize::from(params[1]));
                                        read(&mem.lock().unwrap(), params, reference)
                                    }
                                }
                                _ => answer(reference, &[params[0], 0], &[], [0x81, 0x04]),
                            }
                        };
                        if sock.write_all(&reply).await.is_err() {
                            return;
                        }
                    }
                });
            }
        }));
    }

    /// Stops accepting and drops every connection.
    pub fn stop(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }

    pub fn options(&self) -> S7Options {
        S7Options {
            host: "127.0.0.1".into(),
            port: self.port,
            rack: 0,
            slot: 1,
            pdu_size: 480,
            timeout: std::time::Duration::from_secs(2),
        }
    }
}

impl Drop for Plc {
    fn drop(&mut self) {
        self.stop();
    }
}

fn read(mem: &Memory, params: &[u8], reference: [u8; 2]) -> Vec<u8> {
    let count = usize::from(params[1]);
    let mut data = Vec::new();
    for i in 0..count {
        let it = &params[2 + i * 12..2 + (i + 1) * 12];
        let len = usize::from(u16::from_be_bytes([it[4], it[5]]));
        let db = if it[8] == 0x84 {
            u16::from_be_bytes([it[6], it[7]])
        } else {
            0
        };
        let start = (usize::from(it[9]) << 16 | usize::from(it[10]) << 8 | usize::from(it[11])) / 8;
        let bytes = mem
            .get(&(it[8], db))
            .and_then(|area| area.get(start..start + len));
        match bytes {
            Some(b) => {
                data.extend_from_slice(&[0xFF, 4]);
                data.extend_from_slice(&u16::try_from(len * 8).unwrap().to_be_bytes());
                data.extend_from_slice(b);
                if len % 2 == 1 && i + 1 < count {
                    data.push(0);
                }
            }
            None => data.extend_from_slice(&[
                if mem.contains_key(&(it[8], db)) {
                    5
                } else {
                    0x0A
                },
                0,
                0,
                0,
            ]),
        }
    }
    answer(reference, &[4, params[1]], &data, [0, 0])
}
