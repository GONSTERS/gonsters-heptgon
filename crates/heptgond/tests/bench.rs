//! Benchmark for NFR-01 (throughput), NFR-02 (latency) and NFR-03 (memory). It is `#[ignore]`: it
//! runs for minutes and needs a broker, so it is not part of `cargo test`. Run it on the machine
//! you want to measure, from the repository root:
//!
//! ```text
//! BENCH_POINTS=5000 BENCH_INTERVAL_MS=100 BENCH_SECONDS=60 HEPTGON_TEST_MQTT_HOST=127.0.0.1 \
//!   cargo test --release -p heptgond --test bench -- --ignored --nocapture
//! ```
//!
//! Points x (1000 / interval) is the offered load in samples per second. The sim connector
//! produces a new value for every sample, so nothing is suppressed. The probe is a plain MQTT
//! 3.1.1 subscriber on the same host: latency is the receive time minus the sample's `ets` (the
//! edge receipt time, millisecond precision, same clock). That is edge receipt to a subscriber
//! behind the broker, so it is slightly more than "edge receipt to publish" (NFR-02).
//!
//! Options: `BENCH_TLS_CA=<ca.crt>` sends the sink over `mqtts://` to the test broker's TLS port (18883);
//! `BENCH_SPARKPLUG=1` adds a Sparkplug B sink next to the JSON UNS sink (the probe still counts only
//! JSON UNS data; read the Sparkplug sink's `acked` in the sink report). `recovery_after_kill9` measures
//! NFR-04 (see its comment).
//!
//! It reports what it measured. It does not decide pass or fail, and a run on other hardware than
//! the reference one is not evidence for the NFRs (docs/testing/phase-4/).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::print_stderr,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

mod common;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::{BROKER, broker_up, free_port, host, unique};

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// Milliseconds since the epoch of `YYYY-MM-DDTHH:MM:SS.mmmZ`.
fn iso_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() != 24 || b[10] != b'T' || b[23] != b'Z' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (hh, mm, ss, ms) = (n(11..13)?, n(14..16)?, n(17..19)?, n(20..23)?);
    // days from civil (Howard Hinnant)
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + hh) * 60 + mm) * 60_000 + ss * 1000 + ms)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u16).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn put_len(out: &mut Vec<u8>, mut n: usize) {
    loop {
        let mut byte = (n % 128) as u8;
        n /= 128;
        if n > 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if n == 0 {
            break;
        }
    }
}

/// What the probe saw.
#[derive(Default)]
struct Seen {
    /// Messages on data topics after the warm-up.
    messages: u64,
    /// Latency in milliseconds of each of them.
    latency_ms: Vec<u32>,
}

/// A QoS 0 subscriber to `{filter}`. Counts and times every data message once `measure` is set.
fn probe(filter: String, measure: Arc<AtomicBool>, stop: Arc<AtomicBool>, seen: Arc<Mutex<Seen>>) {
    let mut s = TcpStream::connect((host().as_str(), BROKER)).unwrap();
    s.set_nodelay(true).ok();
    let mut connect = Vec::new();
    put_str(&mut connect, "MQTT");
    connect.extend_from_slice(&[4, 0x02, 0, 60]); // level 4, clean session, keep alive 60
    put_str(&mut connect, &unique("bench-probe"));
    let mut pkt = vec![0x10];
    put_len(&mut pkt, connect.len());
    pkt.extend(connect);
    s.write_all(&pkt).unwrap();
    let mut sub = vec![0, 1];
    put_str(&mut sub, &filter);
    sub.push(0); // QoS 0
    let mut pkt = vec![0x82];
    put_len(&mut pkt, sub.len());
    pkt.extend(sub);
    s.write_all(&pkt).unwrap();
    s.set_read_timeout(Some(Duration::from_millis(500))).ok();

    let mut buf: Vec<u8> = Vec::with_capacity(1 << 20);
    let mut chunk = vec![0u8; 1 << 16];
    while !stop.load(Ordering::Relaxed) {
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
        let received = now_ms();
        let mut at = 0;
        loop {
            // fixed header: type byte, then the remaining length (1 to 4 bytes)
            let rest = &buf[at..];
            if rest.len() < 2 {
                break;
            }
            let (mut len, mut mult, mut i) = (0usize, 1usize, 1usize);
            let complete = loop {
                let Some(&b) = rest.get(i) else {
                    break false;
                };
                len += usize::from(b & 0x7f) * mult;
                mult *= 128;
                i += 1;
                if b & 0x80 == 0 {
                    break true;
                }
                if i > 4 {
                    break false;
                }
            };
            if !complete || rest.len() < i + len {
                break;
            }
            let (first, body) = (rest[0], &rest[i..i + len]);
            at += i + len;
            if first >> 4 != 3 || body.len() < 2 {
                continue; // not a PUBLISH
            }
            let tlen = usize::from(u16::from_be_bytes([body[0], body[1]]));
            let qos = (first >> 1) & 3;
            let payload_at = 2 + tlen + if qos > 0 { 2 } else { 0 };
            let (Some(topic), Some(payload)) = (body.get(2..2 + tlen), body.get(payload_at..))
            else {
                continue;
            };
            if !measure.load(Ordering::Relaxed) || !topic.windows(6).any(|w| w == b"/data/") {
                continue;
            }
            let ets = serde_json::from_slice::<serde_json::Value>(payload)
                .ok()
                .and_then(|v| v["ets"].as_str().and_then(iso_ms));
            let mut g = seen.lock().unwrap();
            g.messages += 1;
            if let Some(ets) = ets {
                g.latency_ms.push((received - ets).clamp(0, 600_000) as u32);
            }
        }
        buf.drain(..at);
    }
}

/// `(resident MiB, peak MiB, CPU ticks)` of a process, from /proc.
fn proc_stats(pid: u32) -> (f64, f64, u64) {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    let kb = |key: &str| {
        status
            .lines()
            .find(|l| l.starts_with(key))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0)
            / 1024.0
    };
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    // the fields after the command name, which is in parentheses and may contain spaces
    let after = stat.rsplit_once(')').map_or("", |(_, r)| r);
    let f: Vec<&str> = after.split_whitespace().collect();
    let ticks = f.get(11).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0)
        + f.get(12).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    (kb("VmRSS:"), kb("VmHWM:"), ticks)
}

fn percentile(sorted: &[u32], p: f64) -> u32 {
    if sorted.is_empty() {
        return 0;
    }
    let i = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[i]
}

fn cpu_model() -> String {
    std::fs::read_to_string("/proc/cpuinfo")
        .unwrap_or_default()
        .lines()
        .find(|l| {
            l.starts_with("model name") || l.starts_with("Model") || l.starts_with("Hardware")
        })
        .and_then(|l| l.split(':').nth(1))
        .map_or_else(|| "unknown".into(), |s| s.trim().to_owned())
}

#[test]
#[ignore = "benchmark: minutes long, needs a broker; see the module comment"]
fn throughput_latency_and_memory() {
    if !broker_up() {
        return;
    }
    let points = env_u64("BENCH_POINTS", 1000);
    let interval_ms = env_u64("BENCH_INTERVAL_MS", 100);
    let seconds = env_u64("BENCH_SECONDS", 60);
    let warmup = env_u64("BENCH_WARMUP_SECONDS", 10);
    let inflight = env_u64("BENCH_INFLIGHT", 32);
    let per_connection = 500;
    let group = unique("bench");
    let dir = std::env::temp_dir().join(&group);
    std::fs::create_dir_all(&dir).unwrap();
    let api_port = free_port();

    let (sink_url, tls_line) = match std::env::var("BENCH_TLS_CA") {
        Ok(ca) => (
            format!("mqtts://{}:18883", host()),
            format!("    ca_file: {ca}\n"),
        ),
        Err(_) => (format!("mqtt://{}:{BROKER}", host()), String::new()),
    };
    let sparkplug = if std::env::var("BENCH_SPARKPLUG").is_ok() {
        format!(
            "  - id: sparkplug\n    type: mqtt-sparkplug\n    url: {sink_url}\n{tls_line}    qos: 1\n    queue: {{ overflow: drop_oldest, inflight: {inflight} }}\n"
        )
    } else {
        String::new()
    };
    let mut yaml = format!(
        "node:\n  id: bench\n  enterprise: {group}\n  site: s\n  hierarchy: [line, asset]\n  api: {{ bind: '127.0.0.1:{api_port}', token_file: {dir}/token }}\n\
         sinks:\n  - id: json-uns\n    type: mqtt-json\n    url: {sink_url}\n{tls_line}    qos: 1\n    queue: {{ overflow: drop_oldest, inflight: {inflight} }}\n{sparkplug}connections:\n",
        dir = dir.display(),
    );
    let mut left = points;
    let mut c = 0;
    while left > 0 {
        let n = left.min(per_connection);
        yaml += &format!(
            "  - id: c{c}\n    connector: sim\n    asset: line1/a{c}\n    interval_ms: {interval_ms}\n    points:\n"
        );
        for p in 0..n {
            yaml += &format!("    - {{ path: p{p}, address: 'counter:step=1', type: int32 }}\n");
        }
        left -= n;
        c += 1;
    }
    assert!(
        yaml.len() < 1_000_000,
        "the config would exceed the 1 MiB file limit; use fewer points and a shorter interval"
    );
    std::fs::write(dir.join("config.yaml"), yaml).unwrap();

    let (measure, stop) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let seen = Arc::new(Mutex::new(Seen::default()));
    let probe_thread = {
        let (m, s, v, f) = (
            measure.clone(),
            stop.clone(),
            seen.clone(),
            format!("{group}/#"),
        );
        std::thread::spawn(move || probe(f, m, s, v))
    };
    std::thread::sleep(Duration::from_millis(500));

    let mut daemon = Command::new(env!("CARGO_BIN_EXE_heptgond"))
        .args(["--config", dir.join("config.yaml").to_str().unwrap()])
        .args(["--log-format", "json"])
        .env("STATE_DIRECTORY", dir.join("state"))
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(dir.join("daemon.log")).unwrap())
        .spawn()
        .unwrap();
    let pid = daemon.id();

    std::thread::sleep(Duration::from_secs(warmup));
    assert!(daemon.try_wait().unwrap().is_none(), "the daemon exited");
    let (_, _, ticks0) = proc_stats(pid);
    measure.store(true, Ordering::SeqCst);
    let t0 = Instant::now();
    let mut peak_rss = 0.0f64;
    let mut last_rss = 0.0f64;
    while t0.elapsed() < Duration::from_secs(seconds) {
        std::thread::sleep(Duration::from_secs(1));
        last_rss = proc_stats(pid).0;
        peak_rss = peak_rss.max(last_rss);
    }
    measure.store(false, Ordering::SeqCst);
    let elapsed = t0.elapsed().as_secs_f64();
    let (_, hwm, ticks1) = proc_stats(pid);
    let ticks_per_s = 100.0; // CLK_TCK is 100 on every Linux we run on
    let cpu_pct = (ticks1 - ticks0) as f64 / ticks_per_s / elapsed * 100.0;
    let alive = daemon.try_wait().unwrap().is_none();
    let sink_report = {
        let token = std::fs::read_to_string(dir.join("token")).unwrap_or_default();
        let mut raw = String::new();
        if let Ok(mut s) = TcpStream::connect(("127.0.0.1", api_port)) {
            s.set_read_timeout(Some(Duration::from_secs(5))).ok();
            let _ = write!(
                s,
                "GET /v1/sinks HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
                token.trim()
            );
            let _ = s.read_to_string(&mut raw);
        }
        raw.split("\r\n\r\n").nth(1).unwrap_or("").to_owned()
    };

    // `sh -c` because the dev container has the shell built-in but no `kill` binary.
    let _ = Command::new("sh")
        .args(["-c", &format!("kill -TERM {pid}")])
        .status();
    let _ = daemon.wait();
    stop.store(true, Ordering::SeqCst);
    probe_thread.join().unwrap();

    let g = seen.lock().unwrap();
    let mut lat = g.latency_ms.clone();
    lat.sort_unstable();
    let offered = points as f64 * 1000.0 / interval_ms as f64;
    let report = format!(
        "BENCH points={points} interval_ms={interval_ms} offered={offered:.0}/s window={elapsed:.0}s inflight={inflight}\n\
         BENCH delivered={:.0}/s ({} messages) daemon_alive={alive}\n\
         BENCH latency_ms p50={} p95={} p99={} max={} (n={})\n\
         BENCH rss_MiB last={last_rss:.1} peak_in_window={peak_rss:.1} VmHWM={hwm:.1}; cpu={cpu_pct:.0}% of one core\n\
         BENCH host cpu=\"{}\" cores={}\n\
         BENCH sink report: {sink_report}",
        g.messages as f64 / elapsed,
        g.messages,
        percentile(&lat, 0.50),
        percentile(&lat, 0.95),
        percentile(&lat, 0.99),
        lat.last().copied().unwrap_or(0),
        lat.len(),
        cpu_model(),
        std::thread::available_parallelism().map_or(0, std::num::NonZero::get),
    );
    eprintln!("{report}");
    if let Ok(path) = std::env::var("BENCH_OUT") {
        std::fs::write(path, &report).unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
    // The only hard assertion: the daemon must have survived the run.
    assert!(alive, "the daemon died during the benchmark");
}

/// GET `path` from the daemon's API; the body, or `None` while it is not reachable.
fn api_get(port: u16, token: &str, path: &str) -> Option<String> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut raw = String::new();
    s.read_to_string(&mut raw).ok()?;
    raw.split("\r\n\r\n").nth(1).map(str::to_owned)
}

/// (queue depth, acked) of the JSON UNS sink.
fn sink_state(port: u16, token: &str) -> Option<(u64, u64)> {
    let v: serde_json::Value =
        serde_json::from_str(&api_get(port, token, "/v1/sinks/json-uns")?).ok()?;
    Some((v["queue"]["depth"].as_u64()?, v["acked"].as_u64()?))
}

/// NFR-04, recovery time. The sink points at a port where nothing listens, so the simulator fills
/// the durable queue at 50,000 records/s (`RECOVERY_RECORDS`, default 200,000). Then SIGKILL. Then a new daemon starts on
/// the same state directory with the sink pointing at the test broker and the simulator at
/// 2,500 records/s (a light live load, so the backlog can drain). Reports, from the start of
/// the new process: the first answer of the API, the records found in the queue, the first
/// acknowledged record, and the time until the backlog is drained (depth below 2,000: a few live records
/// keep arriving). `RECOVERY_REPLAY_RATE` is the sink's `replay_max_msgs_per_s`
/// (default 1000, the config default; 0 = no limit).
///
/// ```text
/// RECOVERY_RECORDS=200000 RECOVERY_REPLAY_RATE=0 HEPTGON_TEST_MQTT_HOST=127.0.0.1 \
///   cargo test --release -p heptgond --test bench recovery_after_kill9 -- --ignored --nocapture
/// ```
#[test]
#[ignore = "benchmark: minutes long, needs a broker; see the module comment"]
fn recovery_after_kill9() {
    if !broker_up() {
        return;
    }
    let records = env_u64("RECOVERY_RECORDS", 200_000);
    let rate = env_u64("RECOVERY_REPLAY_RATE", 1000);
    let group = unique("recov");
    let dir = std::env::temp_dir().join(&group);
    std::fs::create_dir_all(&dir).unwrap();
    let api_port = free_port();
    let dead_port = free_port();
    let config = |url: &str, interval_ms: u64| {
        let mut y = format!(
            "node:\n  id: recov\n  enterprise: {group}\n  site: s\n  hierarchy: [line, asset]\n  api: {{ bind: '127.0.0.1:{api_port}', token_file: {dir}/token }}\n\
             sinks:\n  - id: json-uns\n    type: mqtt-json\n    url: {url}\n    qos: 1\n    queue: {{ overflow: drop_oldest, replay_max_msgs_per_s: {rate} }}\n\
             connections:\n  - id: c0\n    connector: sim\n    asset: line1/a0\n    interval_ms: {interval_ms}\n    points:\n",
            dir = dir.display()
        );
        for p in 0..500 {
            y += &format!("    - {{ path: p{p}, address: 'counter:step=1', type: int32 }}\n");
        }
        y
    };
    let dead = dir.join("dead.yaml");
    let live = dir.join("live.yaml");
    std::fs::write(&dead, config(&format!("mqtt://127.0.0.1:{dead_port}"), 10)).unwrap();
    std::fs::write(&live, config(&format!("mqtt://{}:{BROKER}", host()), 200)).unwrap();
    let spawn = |cfg: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_heptgond"))
            .args(["--config", cfg.to_str().unwrap(), "--log-format", "json"])
            .env("STATE_DIRECTORY", dir.join("state"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };

    let mut d1 = spawn(&dead);
    let token = || std::fs::read_to_string(dir.join("token")).unwrap_or_default();
    let t_fill = Instant::now();
    let mut depth_at_kill = 0;
    while depth_at_kill < records {
        assert!(
            t_fill.elapsed() < Duration::from_secs(300),
            "the queue did not fill"
        );
        if let Some((depth, _)) = sink_state(api_port, token().trim()) {
            depth_at_kill = depth;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    d1.kill().unwrap(); // SIGKILL: no shutdown code runs
    let _ = d1.wait();
    let queue_bytes: u64 = std::fs::read_dir(dir.join("state"))
        .map(|_| {
            Command::new("du")
                .args(["-sk", dir.join("state").to_str().unwrap()])
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .and_then(|t| {
                    t.split_whitespace()
                        .next()
                        .and_then(|n| n.parse::<u64>().ok())
                })
                .unwrap_or(0)
                * 1024
        })
        .unwrap_or(0);

    let t0 = Instant::now();
    let mut d2 = spawn(&live);
    let (mut t_api, mut found, mut t_first_ack, mut t_drain) = (None, None, None, None);
    while t0.elapsed() < Duration::from_secs(600) && t_drain.is_none() {
        if let Some((depth, acked)) = sink_state(api_port, token().trim()) {
            t_api.get_or_insert(t0.elapsed());
            found.get_or_insert(depth);
            if acked > 0 {
                t_first_ack.get_or_insert(t0.elapsed());
            }
            if t_first_ack.is_some() && depth < 2_000 {
                t_drain = Some(t0.elapsed());
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = Command::new("sh")
        .args(["-c", &format!("kill -TERM {}", d2.id())])
        .status();
    let _ = d2.wait();
    let secs =
        |d: Option<Duration>| d.map_or("n/a".to_owned(), |d| format!("{:.2}", d.as_secs_f64()));
    let report = format!(
        "RECOVERY records_in_queue_at_kill={depth_at_kill} state_dir_bytes={queue_bytes} replay_max_msgs_per_s={rate}\n\
         RECOVERY found_after_restart={} api_up_s={} first_ack_s={} drained_s={}\n\
         RECOVERY host cpu=\"{}\" cores={}",
        found.map_or("n/a".to_owned(), |f| f.to_string()),
        secs(t_api),
        secs(t_first_ack),
        secs(t_drain),
        cpu_model(),
        std::thread::available_parallelism().map_or(0, std::num::NonZero::get),
    );
    eprintln!("{report}");
    if let Ok(path) = std::env::var("BENCH_OUT") {
        std::fs::write(path, &report).unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        t_drain.is_some(),
        "the backlog was not delivered within 600 s"
    );
}
