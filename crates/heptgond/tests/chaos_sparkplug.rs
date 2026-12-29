//! Chaos tests for the Sparkplug B sink (FR-R01, FR-R02, FR-R03, FR-S02, FR-S03): the real
//! `heptgond`, a real Mosquitto broker behind a fault proxy, and `mosquitto_sub` as the independent
//! recorder (captures are `topic|hex payload`, decoded here with the product's own protobuf types
//! and, in CI, replayed through the Tahu validator: `testenv/sparkplug/run-e2e.sh`).
//!
//! They cut the broker link, kill the daemon with SIGKILL, overflow the queue, fill a disk and
//! reload under load. The `counter` point counts 1, 2, 3 ... per run, so a gap in the values
//! means a lost sample.
//!
//! Needs the testenv broker (`just testenv-up`). Without it the tests are skipped, unless
//! `HEPTGON_REQUIRE_BROKER` is set (CI sets it).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use heptgon_sink_sparkplug::proto::{Payload, metric};
use serde_json::Value as Json;

const PLAIN: u16 = 11883;

fn host() -> String {
    std::env::var("HEPTGON_TEST_MQTT_HOST").unwrap_or_else(|_| "127.0.0.1".into())
}

fn broker_up() -> bool {
    let up = (host().as_str(), PLAIN)
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
        .is_some_and(|a| TcpStream::connect_timeout(&a, Duration::from_secs(2)).is_ok());
    if !up {
        assert!(
            std::env::var_os("HEPTGON_REQUIRE_BROKER").is_none(),
            "broker not reachable on {}:{PLAIN} and HEPTGON_REQUIRE_BROKER is set",
            host()
        );
        eprintln!(
            "SKIPPED: no broker on {}:{PLAIN} (run: just testenv-up)",
            host()
        );
    }
    up
}

#[allow(dead_code)]
struct FaultProxy {
    port: u16,
    down: Arc<AtomicBool>,
    open: Arc<Mutex<Vec<TcpStream>>>,
    stop: Arc<AtomicBool>,
    /// Milliseconds every chunk from the broker to the daemon is held back (slow broker).
    delay_ms: Arc<AtomicU64>,
}

impl FaultProxy {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (down, stop) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let open: Arc<Mutex<Vec<TcpStream>>> = Arc::default();
        let delay_ms = Arc::new(AtomicU64::new(0));
        let (d, st, o, dl) = (
            Arc::clone(&down),
            Arc::clone(&stop),
            Arc::clone(&open),
            Arc::clone(&delay_ms),
        );
        std::thread::spawn(move || {
            while !st.load(Ordering::Relaxed) {
                let Ok((client, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                };
                let _ = client.set_nonblocking(false);
                if d.load(Ordering::Relaxed) {
                    let _ = client.shutdown(Shutdown::Both);
                    continue;
                }
                let Ok(upstream) = TcpStream::connect((host().as_str(), PLAIN)) else {
                    continue;
                };
                for s in [&client, &upstream] {
                    if let Ok(c) = s.try_clone() {
                        o.lock().unwrap().push(c);
                    }
                }
                pipe(&client, &upstream, None);
                pipe(&upstream, &client, Some(Arc::clone(&dl)));
            }
        });
        Self {
            port,
            down,
            open,
            stop,
            delay_ms,
        }
    }

    #[allow(dead_code)]
    fn set_delay(&self, ms: u64) {
        self.delay_ms.store(ms, Ordering::Relaxed);
    }

    /// Cuts every connection and refuses new ones until [`restore`](Self::restore).
    fn cut(&self) {
        self.down.store(true, Ordering::Relaxed);
        for s in self.open.lock().unwrap().drain(..) {
            let _ = s.shutdown(Shutdown::Both);
        }
    }

    fn restore(&self) {
        self.down.store(false, Ordering::Relaxed);
    }
}

impl Drop for FaultProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.cut();
    }
}

/// Copies bytes from `from` to `to` on its own thread until either side closes.
fn pipe(from: &TcpStream, to: &TcpStream, delay: Option<Arc<AtomicU64>>) {
    let (mut from, mut to) = (from.try_clone().unwrap(), to.try_clone().unwrap());
    std::thread::spawn(move || {
        let mut buf = [0_u8; 16 * 1024];
        while let Ok(n) = from.read(&mut buf) {
            if let Some(d) = &delay {
                let ms = d.load(Ordering::Relaxed);
                if ms > 0 {
                    std::thread::sleep(Duration::from_millis(ms));
                }
            }
            if n == 0 || to.write_all(&buf[..n]).is_err() {
                break;
            }
        }
        let _ = from.shutdown(Shutdown::Both);
        let _ = to.shutdown(Shutdown::Both);
    });
}
fn unique(prefix: &str) -> String {
    // The clock of a virtual machine can be coarse, so parallel tests need more than the time
    // to get different names (they share the temp directory and the broker).
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let c = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{prefix}{}x{n}x{c}", std::process::id())
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn wait_until(what: &str, timeout: Duration, mut cond: impl FnMut() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(start.elapsed() < timeout, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// One captured Sparkplug message.
struct Msg {
    topic: String,
    payload: Payload,
}

impl Msg {
    fn kind(&self) -> &str {
        self.topic.split('/').nth(2).unwrap_or("")
    }
    fn device(&self) -> Option<&str> {
        self.topic.split('/').nth(4)
    }
    /// The `counter` values (the only int metric) with their historical flag.
    fn ints(&self) -> Vec<(u32, bool)> {
        self.payload
            .metrics
            .iter()
            .filter_map(|m| match m.value {
                Some(metric::Value::IntValue(v)) => Some((v, m.is_historical.unwrap_or(false))),
                _ => None,
            })
            .collect()
    }
    /// The number of metrics that are flagged historical.
    fn historical(&self) -> usize {
        self.payload
            .metrics
            .iter()
            .filter(|m| m.is_historical == Some(true))
            .count()
    }
}

struct Chaos {
    group: String,
    node: String,
    dir: PathBuf,
    api_port: u16,
    proxy: FaultProxy,
    daemon: Option<Child>,
    recorder: Option<Child>,
    capture: PathBuf,
    queue: String,
    interval_ms: u32,
    second_connection: bool,
    rebirth_min_interval_s: u32,
}

impl Chaos {
    /// `queue` is the inside of the sink's `queue:` block, `interval_ms` the poll interval.
    fn new(queue: &str, interval_ms: u32) -> Self {
        let group = unique("spchaos");
        let node = group.replace("spchaos", "edge");
        let dir = std::env::temp_dir().join(&group);
        std::fs::create_dir_all(&dir).unwrap();
        let c = Self {
            group,
            node,
            dir,
            api_port: free_port(),
            proxy: FaultProxy::start(),
            daemon: None,
            recorder: None,
            capture: PathBuf::new(),
            queue: queue.to_owned(),
            interval_ms,
            second_connection: false,
            rebirth_min_interval_s: 1,
        };
        c.write_config();
        c
    }

    fn config_path(&self) -> PathBuf {
        self.dir.join("config.yaml")
    }

    fn write_config(&self) {
        let second = if self.second_connection {
            format!(
                "  - id: sim02\n    connector: sim\n    asset: line1/press02\n    interval_ms: {}\n    points:\n      - {{ path: counter, address: 'counter:step=1', type: int32 }}\n",
                self.interval_ms
            )
        } else {
            String::new()
        };
        let yaml = format!(
            "\
node:
  id: {node}
  enterprise: {group}
  site: demo
  hierarchy: [line, asset]
  api: {{ bind: '127.0.0.1:{api}', token_file: {dir}/token }}
sinks:
  - id: sparkplug
    type: mqtt-sparkplug
    url: mqtt://127.0.0.1:{proxy}
    group_id: {group}
    edge_node_id: {node}
    qos: 1
    rebirth_min_interval_s: {rebirth}
    queue: {{ {queue} }}
connections:
  - id: sim01
    connector: sim
    asset: line1/press01
    interval_ms: {interval_ms}
    points:
      - {{ path: counter, address: 'counter:step=1', type: int32 }}
      - {{ path: spindle/speed, address: 'ramp:min=0,max=3000,period_s=5', type: float64, unit: rpm }}
{second}",
            node = self.node,
            group = self.group,
            api = self.api_port,
            dir = self.dir.display(),
            proxy = self.proxy.port,
            queue = self.queue,
            rebirth = self.rebirth_min_interval_s,
            interval_ms = self.interval_ms,
        );
        std::fs::write(self.config_path(), yaml).unwrap();
    }

    /// Starts the recorder, which subscribes straight to the broker (not through the proxy).
    fn record(&mut self, seconds: u32) {
        self.capture = self.dir.join("capture.txt");
        let file = std::fs::File::create(&self.capture).unwrap();
        self.recorder = Some(
            Command::new("mosquitto_sub")
                .args([
                    "-h",
                    &host(),
                    "-p",
                    &PLAIN.to_string(),
                    "-q",
                    "1",
                    "-t",
                    &format!("spBv1.0/{}/#", self.group),
                    "-F",
                    "%t|%x",
                    "-W",
                    &seconds.to_string(),
                ])
                .stdout(file)
                .spawn()
                .unwrap(),
        );
        std::thread::sleep(Duration::from_millis(1500));
    }

    fn start_daemon(&mut self) {
        // `free_port` can hand out a port that another test grabs first: pick another and retry.
        for _ in 0..8 {
            let log_path = self.dir.join("daemon.log");
            let before = std::fs::metadata(&log_path).map_or(0, |m| m.len());
            let log = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
                .unwrap();
            let mut child = Command::new(env!("CARGO_BIN_EXE_heptgond"))
                .args([
                    "--config",
                    self.config_path().to_str().unwrap(),
                    "--log-format",
                    "json",
                ])
                .env("STATE_DIRECTORY", self.dir.join("state"))
                .stdout(Stdio::null())
                .stderr(log)
                .spawn()
                .unwrap();
            let start = Instant::now();
            let port_taken = loop {
                let text = std::fs::read_to_string(&log_path).unwrap_or_default();
                let fresh = &text[usize::try_from(before).unwrap_or(0).min(text.len())..];
                if fresh.contains("management API listening") {
                    break false;
                }
                if child.try_wait().unwrap().is_some() {
                    break fresh.contains("Address already in use");
                }
                // The daemon runs without its API: this run needs another port.
                if fresh.contains("Address already in use") {
                    let _ = child.kill();
                    let _ = child.wait();
                    break true;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(20),
                    "the daemon did not start\n{text}"
                );
                std::thread::sleep(Duration::from_millis(20));
            };
            if !port_taken {
                self.daemon = Some(child);
                return;
            }
            self.api_port = free_port();
            self.write_config();
        }
        unreachable!("no free API port after 8 tries");
    }

    /// SIGKILL: no shutdown code runs.
    fn kill9(&mut self) {
        let mut d = self.daemon.take().unwrap();
        d.kill().unwrap();
        let _ = d.wait();
    }

    /// SIGTERM and wait for a clean exit.
    fn stop_daemon(&mut self) {
        let mut d = self.daemon.take().unwrap();
        let status = Command::new("sh")
            .args(["-c", &format!("kill -TERM {}", d.id())])
            .status()
            .unwrap();
        assert!(status.success());
        let start = Instant::now();
        loop {
            if let Some(s) = d.try_wait().unwrap() {
                assert!(s.success(), "exit {s:?}\n{}", self.log());
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "the daemon did not exit\n{}",
                self.log()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("daemon.log")).unwrap_or_default()
    }

    fn msgs(&self) -> Vec<Msg> {
        std::fs::read_to_string(&self.capture)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let (topic, hex) = l.split_once('|')?;
                let bytes: Option<Vec<u8>> = (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
                    .collect();
                Some(Msg {
                    topic: topic.to_owned(),
                    payload: Payload::from_bytes(&bytes?).ok()?,
                })
            })
            .collect()
    }

    fn count(&self, kind: &str) -> usize {
        self.msgs().iter().filter(|m| m.kind() == kind).count()
    }

    /// Every `counter` value of one device, in arrival order, with its historical flag.
    fn counter(&self, device: &str) -> Vec<(u32, bool)> {
        self.msgs()
            .iter()
            .filter(|m| m.kind() == "DDATA" && m.device() == Some(device))
            .flat_map(Msg::ints)
            .collect()
    }

    fn historical_total(&self) -> usize {
        self.msgs().iter().map(Msg::historical).sum()
    }

    fn http(&self, method: &str, path: &str) -> Option<Json> {
        let token = std::fs::read_to_string(self.dir.join("token")).ok()?;
        let mut s = TcpStream::connect(("127.0.0.1", self.api_port)).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(30))).ok()?;
        write!(
            s,
            "{method} {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            token.trim()
        )
        .ok()?;
        let mut raw = String::new();
        s.read_to_string(&mut raw).ok()?;
        serde_json::from_str(raw.split_once("\r\n\r\n")?.1).ok()
    }

    fn api(&self, path: &str) -> Option<Json> {
        self.http("GET", path)
    }

    /// Rewrites the config and asks the running daemon to reload it.
    fn reload(&self) -> Json {
        self.write_config();
        self.http("POST", "/v1/reload").expect("reload answer")
    }

    fn queue(&self) -> Json {
        self.api("/v1/sinks/sparkplug")
            .map_or(Json::Null, |s| s["queue"].clone())
    }

    fn queue_depth(&self) -> Option<u64> {
        self.api("/v1/sinks/sparkplug")?["queue"]["depth"].as_u64()
    }

    fn dropped(&self) -> u64 {
        self.queue()["dropped"]
            .as_object()
            .map_or(0, |m| m.values().filter_map(Json::as_u64).sum())
    }

    fn dropped_for(&self, reason: &str) -> u64 {
        self.queue()["dropped"][reason].as_u64().unwrap_or(0)
    }

    fn ready(&self) -> Option<bool> {
        self.api("/readyz")?["ready"].as_bool()
    }

    fn alive(&mut self) -> bool {
        self.daemon
            .as_mut()
            .is_some_and(|d| d.try_wait().ok().flatten().is_none())
    }

    /// Retained Sparkplug messages of this group: there must be none, replayed or not.
    fn assert_nothing_retained(&self) {
        let out = Command::new("timeout")
            .args([
                "20",
                "mosquitto_sub",
                "-h",
                &host(),
                "-p",
                &PLAIN.to_string(),
                "-t",
                &format!("spBv1.0/{}/#", self.group),
                "--retained-only",
                "-F",
                "%t",
                "-W",
                "3",
            ])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.trim().is_empty(),
            "retained Sparkplug messages: {text}"
        );
    }

    fn finish(mut self, name: &str) {
        if let Some(mut r) = self.recorder.take() {
            let _ = r.kill();
            let _ = r.wait();
        }
        if let Some(mut d) = self.daemon.take() {
            let _ = d.kill();
            let _ = d.wait();
        }
        if let Some(keep) = std::env::var_os("HEPTGON_SPARKPLUG_CAPTURE_DIR") {
            let keep = PathBuf::from(keep);
            let _ = std::fs::create_dir_all(&keep);
            let _ = std::fs::copy(&self.capture, keep.join(format!("chaos-{name}.txt")));
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Drop for Chaos {
    /// A failed test must not leave a daemon or a recorder behind.
    fn drop(&mut self) {
        for child in [self.daemon.take(), self.recorder.take()]
            .into_iter()
            .flatten()
        {
            let mut child = child;
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

const PRESS01: &str = "line1.press01";
const PRESS02: &str = "line1.press02";

/// Every number from the smallest to the largest value arrived at least once.
fn assert_no_gap(values: &[(u32, bool)], what: &str, log: &str) {
    let set: BTreeSet<u32> = values.iter().map(|v| v.0).collect();
    let (min, max) = (
        *set.iter().next().unwrap(),
        *set.iter().next_back().unwrap(),
    );
    let missing: Vec<u32> = (min..=max).filter(|n| !set.contains(n)).collect();
    assert!(
        missing.is_empty(),
        "{what}: {} values missing between {min} and {max}: {:?}\n{log}",
        missing.len(),
        &missing[..missing.len().min(20)]
    );
}

#[test]
fn a_broker_outage_is_delivered_afterwards_as_historical_data() {
    if !broker_up() {
        return;
    }
    let mut c = Chaos::new("overflow: drop_oldest", 100);
    c.record(120);
    c.start_daemon();
    wait_until("live data", Duration::from_secs(30), || {
        c.counter(PRESS01).len() >= 10
    });
    assert!(
        c.counter(PRESS01).iter().all(|v| !v.1),
        "nothing is historical while the link is up"
    );
    let births = c.count("NBIRTH");

    c.proxy.cut();
    wait_until("a backlog in the queue", Duration::from_secs(30), || {
        c.queue_depth().is_some_and(|d| d >= 30)
    });
    c.proxy.restore();
    wait_until("the backlog as history", Duration::from_secs(90), || {
        c.counter(PRESS01).iter().filter(|v| v.1).count() >= 20 && c.queue_depth() == Some(0)
    });
    let total = c.counter(PRESS01).len();
    wait_until(
        "live data after the replay",
        Duration::from_secs(30),
        || c.counter(PRESS01).len() >= total + 10,
    );
    assert!(
        c.counter(PRESS01).last().is_some_and(|v| !v.1),
        "live again"
    );
    c.stop_daemon();
    std::thread::sleep(Duration::from_secs(1));

    assert_no_gap(&c.counter(PRESS01), "counter", &c.log());
    assert!(
        c.count("NBIRTH") > births,
        "the node was born again on the new session"
    );
    // Data of the new session comes after its births, in the capture order.
    let kinds: Vec<String> = c.msgs().iter().map(|m| m.kind().to_owned()).collect();
    let rebirth = kinds.iter().rposition(|k| k == "NBIRTH").unwrap();
    assert_eq!(kinds[rebirth + 1], "DBIRTH", "{kinds:?}");
    c.assert_nothing_retained();
    c.finish("outage");
}

#[test]
fn kill_9_with_a_backlog_loses_nothing_that_was_synced() {
    if !broker_up() {
        return;
    }
    // `fsync: always`: every record is on disk before the daemon moves on.
    let mut c = Chaos::new("overflow: drop_oldest, fsync: always", 100);
    c.record(150);
    c.start_daemon();
    wait_until("live data", Duration::from_secs(30), || {
        c.counter(PRESS01).len() >= 10
    });
    c.proxy.cut();
    wait_until("a backlog in the queue", Duration::from_secs(30), || {
        c.queue_depth().is_some_and(|d| d >= 40)
    });
    let backlog = c.queue_depth().unwrap();
    let before = c.historical_total();
    c.kill9();
    c.proxy.restore();
    c.start_daemon();
    // Every metric that was queued when the daemon died comes out as history in the new run
    // (at least once: records that were in flight may go out twice).
    wait_until(
        "the old backlog as history",
        Duration::from_secs(90),
        || {
            c.historical_total() >= before + usize::try_from(backlog).unwrap()
                && c.queue_depth() == Some(0)
        },
    );
    let after = c.counter(PRESS01).len();
    wait_until(
        "live data of the second run",
        Duration::from_secs(30),
        || c.counter(PRESS01).len() >= after + 10,
    );
    c.stop_daemon();
    std::thread::sleep(Duration::from_secs(1));

    assert!(c.count("NBIRTH") >= 2, "the second run has its own session");
    assert!(
        c.count("NDEATH") >= 2,
        "the will of the killed run and the clean one"
    );
    c.assert_nothing_retained();
    c.finish("kill9");
}

fn overflow_keeps_the_right_end(policy: &str) {
    if !broker_up() {
        return;
    }
    let mut c = Chaos::new(&format!("overflow: {policy}, max_bytes: 64KiB"), 50);
    c.record(150);
    c.start_daemon();
    wait_until("live data", Duration::from_secs(30), || {
        c.counter(PRESS01).len() >= 10
    });
    c.proxy.cut();
    wait_until("the queue to overflow", Duration::from_secs(120), || {
        c.dropped() > 0
    });
    std::thread::sleep(Duration::from_secs(2));
    let bytes = c.queue()["bytes"].as_u64().unwrap();
    assert!(bytes <= 64 * 1024, "{bytes} bytes stored, limit is 64 KiB");
    c.proxy.restore();
    wait_until("the backlog as history", Duration::from_secs(90), || {
        c.counter(PRESS01).iter().any(|v| v.1) && c.queue_depth() == Some(0)
    });
    let total = c.counter(PRESS01).len();
    wait_until(
        "live data after the replay",
        Duration::from_secs(30),
        || c.counter(PRESS01).len() >= total + 10,
    );
    assert!(c.alive());
    c.stop_daemon();
    std::thread::sleep(Duration::from_secs(1));

    let all = c.counter(PRESS01);
    let set: BTreeSet<u32> = all.iter().map(|v| v.0).collect();
    let max = *set.iter().next_back().unwrap();
    let missing: Vec<u32> = (1..=max).filter(|n| !set.contains(n)).collect();
    assert!(
        !missing.is_empty(),
        "the overflow dropped nothing that was seen"
    );
    let first_historical = all.iter().filter(|v| v.1).map(|v| v.0).min().unwrap();
    match policy {
        // The oldest records were dropped, so the history starts after the first hole.
        "drop_oldest" => assert!(
            first_historical > missing[0],
            "first hole {}, history starts at {first_historical}",
            missing[0]
        ),
        // The oldest were kept, so the history starts right after what went out live.
        _ => assert!(
            first_historical < missing[0],
            "first hole {}, history starts at {first_historical}",
            missing[0]
        ),
    }
    assert!(max > missing[0], "live data went on after the gap");
    c.assert_nothing_retained();
    c.finish(policy);
}

#[test]
fn overflow_with_drop_oldest_keeps_the_newest_records() {
    overflow_keeps_the_right_end("drop_oldest");
}

#[test]
fn overflow_with_drop_newest_keeps_the_oldest_records() {
    overflow_keeps_the_right_end("drop_newest");
}

#[test]
fn a_full_disk_degrades_the_queue_and_never_stops_the_daemon() {
    if !broker_up() {
        return;
    }
    // Needs a small filesystem (CI mounts a tmpfs; docs/operations.md shows how to do it locally).
    let Some(small) = std::env::var_os("HEPTGON_CHAOS_SMALL_FS") else {
        assert!(
            std::env::var_os("HEPTGON_REQUIRE_SMALL_FS").is_none(),
            "HEPTGON_CHAOS_SMALL_FS is not set and HEPTGON_REQUIRE_SMALL_FS is set"
        );
        eprintln!("SKIPPED: HEPTGON_CHAOS_SMALL_FS is not set");
        return;
    };
    let queue_dir = PathBuf::from(small).join(unique("spq"));
    std::fs::create_dir_all(&queue_dir).unwrap();
    let mut c = Chaos::new(
        &format!(
            "overflow: drop_oldest, max_bytes: 512MiB, dir: {}",
            queue_dir.display()
        ),
        20,
    );
    // Filling a 1 MiB disk takes minutes: the recorder must outlive it.
    c.record(420);
    c.start_daemon();
    wait_until("live data", Duration::from_secs(30), || {
        c.counter(PRESS01).len() >= 10
    });
    c.proxy.cut();
    wait_until("the disk to fill up", Duration::from_secs(180), || {
        c.dropped_for("io_error") > 0
    });
    assert!(
        c.alive(),
        "the daemon must survive a full disk\n{}",
        c.log()
    );
    assert_eq!(c.ready(), Some(false), "a full disk must show in /readyz");
    assert!(c.api("/healthz").is_some(), "the API still answers");
    c.proxy.restore();
    wait_until("the queue to drain", Duration::from_secs(120), || {
        c.queue_depth() == Some(0)
    });
    wait_until("recovery", Duration::from_secs(60), || {
        c.ready() == Some(true)
    });
    let total = c.counter(PRESS01).len();
    let start = Instant::now();
    while c.counter(PRESS01).len() < total + 10 {
        let log = c.log();
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "no live data after recovery\nsink: {:?}\nready: {:?}\n{}",
            c.api("/v1/sinks/sparkplug"),
            c.api("/readyz"),
            &log[log.len().saturating_sub(3000)..]
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    c.stop_daemon();
    let _ = std::fs::remove_dir_all(queue_dir);
    c.finish("full-disk");
}

#[test]
fn reload_under_load_loses_no_sample_and_does_not_rebirth_the_node() {
    if !broker_up() {
        return;
    }
    let mut c = Chaos::new("overflow: drop_oldest", 20);
    c.record(150);
    c.start_daemon();
    wait_until("live data", Duration::from_secs(30), || {
        c.counter(PRESS01).len() >= 50
    });
    assert_eq!(c.count("NBIRTH"), 1);

    // 1. A connection (a new device) is added: it is born, the node is not.
    c.second_connection = true;
    let r = c.reload();
    assert_eq!(r["added"], serde_json::json!(["connection:sim02"]), "{r}");
    wait_until("the new device", Duration::from_secs(30), || {
        c.counter(PRESS02).len() >= 20
    });
    assert_eq!(c.count("NBIRTH"), 1, "a new device is not a node rebirth");
    let births: Vec<String> = c
        .msgs()
        .iter()
        .filter(|m| m.kind() == "DBIRTH")
        .filter_map(|m| m.device().map(str::to_owned))
        .collect();
    assert!(births.iter().any(|d| d == PRESS02), "{births:?}");

    // 2. The sink changes, so it restarts on the same queue (a new session).
    c.rebirth_min_interval_s = 2;
    let r = c.reload();
    assert_eq!(r["restarted"], serde_json::json!(["sink:sparkplug"]), "{r}");
    let before = c.counter(PRESS01).len();
    wait_until(
        "data after the sink restart",
        Duration::from_secs(30),
        || c.counter(PRESS01).len() >= before + 30,
    );

    // 3. The connection goes away again: its device dies.
    c.second_connection = false;
    let r = c.reload();
    assert_eq!(r["removed"], serde_json::json!(["connection:sim02"]), "{r}");
    wait_until("the device death", Duration::from_secs(30), || {
        c.msgs()
            .iter()
            .any(|m| m.kind() == "DDEATH" && m.device() == Some(PRESS02))
    });
    let before = c.counter(PRESS01).len();
    wait_until("data after the removal", Duration::from_secs(30), || {
        c.counter(PRESS01).len() >= before + 30
    });
    assert!(c.alive());
    c.stop_daemon();
    std::thread::sleep(Duration::from_secs(1));

    assert_no_gap(&c.counter(PRESS01), "press01 counter", &c.log());
    assert_no_gap(&c.counter(PRESS02), "press02 counter", &c.log());
    c.assert_nothing_retained();
    c.finish("reload");
}
