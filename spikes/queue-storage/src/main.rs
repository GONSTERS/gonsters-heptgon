//! Spike for ADR-0009: compare queue storage engines under a FIFO workload.
//! Usage: spike bench <engine> | spike crash <engine> | spike writer <engine> <dir>
//! Engines: log, redb, fjall, sqlite.
#![allow(clippy::all, missing_docs)]

mod engines;

use engines::{Q, open};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const REC: usize = 200;

fn payload(seq: u64) -> Vec<u8> {
    let mut v = vec![0u8; REC];
    v[..8].copy_from_slice(&seq.to_be_bytes());
    for (i, b) in v[8..].iter_mut().enumerate() {
        *b = (seq as usize + i) as u8;
    }
    v
}

fn dir_size(p: &std::path::Path) -> u64 {
    let mut t = 0;
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            let m = e.metadata().unwrap();
            t += if m.is_dir() { dir_size(&e.path()) } else { m.len() };
        }
    }
    t
}

fn bench(engine: &str) {
    const N: u64 = 500_000;
    const BATCH: u64 = 1000;
    for durable in [false, true] {
        let dir = std::env::temp_dir().join(format!("spike-{engine}-{durable}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut q = open(engine, &dir);
        let t = Instant::now();
        let mut seq = 1;
        while seq <= N {
            for _ in 0..BATCH {
                q.push(&payload(seq));
                seq += 1;
            }
            q.commit(durable);
        }
        let w = t.elapsed();
        let size = dir_size(&dir);
        drop(q);
        let t = Instant::now();
        let mut q = open(engine, &dir);
        let reopen = t.elapsed();
        let t = Instant::now();
        let mut got = 0u64;
        let mut last = 0;
        loop {
            let b = q.pop_batch(500, durable);
            if b.is_empty() {
                break;
            }
            for (s, _) in &b {
                assert!(*s > last, "order");
                last = *s;
            }
            got += b.len() as u64;
        }
        let r = t.elapsed();
        assert_eq!(got, N, "{engine}: lost records");
        println!(
            "{engine:7} fsync-per-1000={durable:5}  write {:>8.0} rec/s  read+ack {:>8.0} rec/s  reopen {:>6.0} ms  disk {:>5.1} MiB",
            N as f64 / w.as_secs_f64(),
            N as f64 / r.as_secs_f64(),
            reopen.as_secs_f64() * 1000.0,
            size as f64 / 1048576.0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn small(engine: &str) {
    for batch in [1u64, 10, 100] {
        let dir = std::env::temp_dir().join(format!("spike-small-{engine}-{batch}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut q = open(engine, &dir);
        let n = 20_000u64;
        let t = Instant::now();
        let mut seq = 1;
        while seq <= n {
            for _ in 0..batch {
                q.push(&payload(seq));
                seq += 1;
            }
            q.commit(true);
        }
        println!("{engine:7} durable commit every {batch:>3} records: {:>8.0} rec/s", n as f64 / t.elapsed().as_secs_f64());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn writer(engine: &str, dir: &str) {
    let mut q = open(engine, std::path::Path::new(dir));
    let mut seq = 1;
    let out = std::io::stdout();
    loop {
        for _ in 0..100 {
            q.push(&payload(seq));
            seq += 1;
        }
        q.commit(std::env::var("DURABLE").map(|v| v != "0").unwrap_or(true));
        if std::env::var("DURABLE").map(|v| v == "0").unwrap_or(false) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut o = out.lock();
        writeln!(o, "C {}", seq - 1).unwrap();
        o.flush().unwrap();
    }
}

fn crash(engine: &str) {
    let exe = std::env::current_exe().unwrap();
    let mut failures = 0;
    let rounds = if std::env::var("DURABLE").map(|v| v == "0").unwrap_or(false) { 10 } else { 20 };
    let mut shortfall: Vec<u64> = Vec::new();
    let mut seed = 0x9E3779B97F4A7C15u64 ^ std::process::id() as u64;
    for round in 0..rounds {
        let dir = std::env::temp_dir().join(format!("spike-crash-{engine}-{}-{round}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut child = Command::new(&exe)
            .args(["writer", engine, dir.to_str().unwrap()])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut rd = BufReader::new(child.stdout.take().unwrap());
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let stop_after = Duration::from_millis(300 + seed % 1500);
        let start = Instant::now();
        let mut committed = 0u64;
        let mut line = String::new();
        while start.elapsed() < stop_after {
            line.clear();
            if rd.read_line(&mut line).unwrap() == 0 {
                break;
            }
            if let Some(n) = line.strip_prefix("C ") {
                committed = n.trim().parse().unwrap();
            }
        }
        child.kill().unwrap(); // SIGKILL
        child.wait().unwrap();
        let mut q = open(engine, &dir);
        let mut expect = 1;
        let mut ok = true;
        loop {
            let b = q.pop_batch(500, false);
            if b.is_empty() {
                break;
            }
            for (s, p) in b {
                if s != expect || p != payload(s) {
                    ok = false;
                }
                expect = s + 1;
            }
        }
        let recovered = expect - 1;
        let nondurable = std::env::var("DURABLE").map(|v| v == "0").unwrap_or(false);
        if nondurable {
            shortfall.push(committed.saturating_sub(recovered));
        } else if recovered < committed {
            ok = false;
        }
        if !ok {
            failures += 1;
            println!("  round {round}: FAIL committed={committed} recovered={recovered}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
    if shortfall.is_empty() {
        println!("{engine:7} kill -9 durable commits: rounds={rounds} failures={failures}");
    } else {
        println!("{engine:7} kill -9 NON-durable commits: rounds={rounds} corrupt={failures} acked-but-lost records per round: {shortfall:?}");
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a[1].as_str() {
        "bench" => bench(&a[2]),
        "crash" => crash(&a[2]),
        "small" => small(&a[2]),
        "writer" => writer(&a[2], &a[3]),
        _ => panic!("usage"),
    }
}
