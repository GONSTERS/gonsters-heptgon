//! Chaos tests (FR-R01, FR-R02, FR-R03, NFR-04): the real `heptgond`, a real Mosquitto broker
//! behind a fault proxy, and an independent C client (`mosquitto_sub`) that records what the
//! broker received. They cut the broker link, kill the daemon with SIGKILL and check the
//! delivery guarantees: nothing is lost, everything late is marked `replay`, replayed messages
//! are never retained.
//!
//! Needs the testenv broker (`just testenv-up`). Without a broker the tests are skipped, unless
//! `HEPTGON_REQUIRE_BROKER` is set (CI sets it). Tests wait on observed state, never on fixed
//! sleeps alone.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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

/// A TCP proxy between the daemon and the broker that can cut the link and bring it back.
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

/// One message as the recorder saw it.
#[derive(Debug, Clone)]
struct Seen {
    topic: String,
    doc: Json,
}

impl Seen {
    fn seq(&self) -> Option<u64> {
        self.doc["seq"].as_u64()
    }
    fn epoch(&self) -> Option<&str> {
        self.doc["ep"].as_str()
    }
    fn replay(&self) -> bool {
        self.doc["replay"].as_bool().unwrap_or(false)
    }
}

struct Chaos {
    enterprise: String,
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
    heartbeat_s: u32,
}

impl Chaos {
    /// `queue` is the inside of the sink's `queue:` block, `interval_ms` the poll interval.
    fn new(queue: &str, interval_ms: u32) -> Self {
        let enterprise = unique("chaos");
        let node = enterprise.replace("chaos", "edge");
        let dir = std::env::temp_dir().join(&enterprise);
        std::fs::create_dir_all(&dir).unwrap();
        let c = Self {
            enterprise,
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
            heartbeat_s: 2,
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
  enterprise: {ent}
  site: demo
  hierarchy: [line, asset]
  api: {{ bind: '127.0.0.1:{api}', token_file: {dir}/token }}
sinks:
  - id: json-uns
    type: mqtt-json
    url: mqtt://127.0.0.1:{proxy}
    qos: 1
    heartbeat_s: {hb}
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
            ent = self.enterprise,
            api = self.api_port,
            dir = self.dir.display(),
            proxy = self.proxy.port,
            queue = self.queue,
            hb = self.heartbeat_s,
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
                    &format!("{}/#", self.enterprise),
                    "-F",
                    "%r|%t|%p",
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
        // `free_port` can hand out a port that another test grabs before the daemon binds it.
        // The daemon then exits at once with "Address already in use": pick another and retry.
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

    fn seen(&self) -> Vec<Seen> {
        let text = std::fs::read_to_string(&self.capture).unwrap_or_default();
        text.lines()
            .filter_map(|l| {
                let mut parts = l.splitn(3, '|');
                let (_retain_flag, t, p) = (parts.next()?, parts.next()?, parts.next()?);
                Some(Seen {
                    topic: t.to_owned(),
                    doc: serde_json::from_str(p).ok()?,
                })
            })
            .collect()
    }

    /// Data messages of one point, in the order the broker delivered them.
    fn data(&self, point: &str) -> Vec<Seen> {
        let topic = format!("{}/demo/line1/press01/data/{point}", self.enterprise);
        self.seen()
            .into_iter()
            .filter(|m| m.topic == topic)
            .collect()
    }

    /// `GET path` on the API, with the token the daemon wrote.
    fn api(&self, path: &str) -> Option<Json> {
        let token = std::fs::read_to_string(self.dir.join("token")).ok()?;
        let mut s = TcpStream::connect(("127.0.0.1", self.api_port)).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        write!(
            s,
            "GET {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
            token.trim()
        )
        .ok()?;
        let mut raw = String::new();
        s.read_to_string(&mut raw).ok()?;
        serde_json::from_str(raw.split_once("\r\n\r\n")?.1).ok()
    }

    fn api_raw(&self, path: &str) -> String {
        let go = || -> std::io::Result<String> {
            let token = std::fs::read_to_string(self.dir.join("token"))?;
            let mut s = TcpStream::connect(("127.0.0.1", self.api_port))?;
            s.set_read_timeout(Some(Duration::from_secs(5)))?;
            write!(
                s,
                "GET {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
                token.trim()
            )?;
            let mut raw = String::new();
            s.read_to_string(&mut raw)?;
            Ok(raw)
        };
        go().unwrap_or_else(|e| format!("error: {e}"))
    }

    /// `POST path` on the API with an empty body.
    fn api_post(&self, path: &str) -> Option<Json> {
        let token = std::fs::read_to_string(self.dir.join("token")).ok()?;
        let mut s = TcpStream::connect(("127.0.0.1", self.api_port)).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(30))).ok()?;
        write!(
            s,
            "POST {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            token.trim()
        )
        .ok()?;
        let mut raw = String::new();
        s.read_to_string(&mut raw).ok()?;
        serde_json::from_str(raw.split_once("\r\n\r\n")?.1).ok()
    }

    /// Rewrites the config and asks the running daemon to reload it.
    fn reload(&self) -> Json {
        self.write_config();
        self.api_post("/v1/reload").expect("reload answer")
    }

    fn queue(&self) -> Json {
        self.api("/v1/sinks/json-uns")
            .map_or(Json::Null, |s| s["queue"].clone())
    }

    /// Records dropped so far, over all reasons.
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

    /// Resident memory of the daemon in KiB (Linux).
    fn rss_kib(&self) -> Option<u64> {
        let pid = self.daemon.as_ref()?.id();
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        status
            .lines()
            .find_map(|l| l.strip_prefix("VmRSS:"))?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    }

    fn queue_depth(&self) -> Option<u64> {
        self.api("/v1/sinks/json-uns")?["queue"]["depth"].as_u64()
    }

    fn finish(mut self) {
        if let Some(mut r) = self.recorder.take() {
            let _ = r.kill();
            let _ = r.wait();
        }
        if let Some(mut d) = self.daemon.take() {
            let _ = d.kill();
            let _ = d.wait();
        }
        // For the STOP GATE report: keep the capture when asked.
        if let Some(keep) = std::env::var_os("HEPTGON_CHAOS_KEEP") {
            let _ = std::fs::create_dir_all(&keep);
            let _ = std::fs::copy(
                &self.capture,
                PathBuf::from(keep).join(format!("{}.txt", self.enterprise)),
            );
        }
        // Retained messages of this enterprise must not stay on the shared broker.
        let _ = Command::new("timeout")
            .args([
                "20",
                "mosquitto_sub",
                "-h",
                &host(),
                "-p",
                &PLAIN.to_string(),
                "-t",
                &format!("{}/#", self.enterprise),
                "--retained-only",
                "--remove-retained",
                "-W",
                "4",
            ])
            .output();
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

fn wait_until(what: &str, timeout: Duration, mut cond: impl FnMut() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(start.elapsed() < timeout, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The delivery guarantee, per epoch: every `seq` from 1 to the highest seen arrived at least
/// once (no gap). Returns the seqs found per epoch. (The live recorder cannot see the retain flag
/// of forwarded messages, so retained state is checked separately by [`assert_retained_is_live`].)
fn check_delivery(c: &Chaos, point: &str) -> BTreeMap<String, BTreeSet<u64>> {
    let mut per_epoch: BTreeMap<String, BTreeSet<u64>> = BTreeMap::new();
    for m in c.data(point) {
        per_epoch
            .entry(m.epoch().unwrap().to_owned())
            .or_default()
            .insert(m.seq().unwrap());
    }
    for (epoch, seqs) in &per_epoch {
        let max = *seqs.iter().next_back().unwrap();
        let missing: Vec<u64> = (1..=max).filter(|n| !seqs.contains(n)).collect();
        assert!(
            missing.is_empty(),
            "epoch {epoch}: {} seq missing below {max}: {:?}\n{}",
            missing.len(),
            &missing[..missing.len().min(20)],
            c.log()
        );
    }
    per_epoch
}

/// What a new subscriber is told is retained: it must never be a replayed message. This is the
/// broker-side check of "replayed samples are published non-retained".
fn assert_retained_is_live(c: &Chaos) {
    let out = Command::new("timeout")
        .args([
            "20",
            "mosquitto_sub",
            "-h",
            &host(),
            "-p",
            &PLAIN.to_string(),
            "-t",
            &format!("{}/#", c.enterprise),
            "--retained-only",
            "-F",
            "%t|%p",
            "-W",
            "3",
        ])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let data: Vec<&str> = text.lines().filter(|l| l.contains("/data/")).collect();
    assert!(!data.is_empty(), "no retained data on the broker at all");
    for line in data {
        assert!(
            !line.contains("\"replay\":true"),
            "a replayed message is retained: {line}"
        );
    }
}

/// How often a message of `point` arrived with a lower `seq` than the one before it in the same
/// epoch. Zero means strict order. A restart after `kill -9` redelivers some records, so each
/// restart may add one.
fn descents(c: &Chaos, point: &str) -> usize {
    let mut last: BTreeMap<String, u64> = BTreeMap::new();
    let mut n = 0;
    for m in c.data(point) {
        let (e, q) = (m.epoch().unwrap().to_owned(), m.seq().unwrap());
        if last.get(&e).is_some_and(|prev| q < *prev) {
            n += 1;
        }
        last.insert(e, q);
    }
    n
}

/// How many daemon runs (epochs) published `counter` so far.
fn epochs_seen(c: &Chaos) -> usize {
    c.data("counter")
        .iter()
        .filter_map(|m| m.epoch().map(str::to_owned))
        .collect::<BTreeSet<_>>()
        .len()
}

#[test]
fn a_broker_outage_is_delivered_afterwards_as_replay() {
    if !broker_up() {
        return;
    }
    let mut c = Chaos::new("overflow: drop_oldest", 100);
    c.record(120);
    c.start_daemon();
    wait_until("live data", Duration::from_secs(30), || {
        c.data("counter").len() >= 10
    });
    let live_before = c.data("counter").len();
    assert!(
        c.data("counter").iter().all(|m| !m.replay()),
        "nothing is replay while the link is up"
    );

    c.proxy.cut();
    // The sim keeps producing while the broker is away: wait until the queue shows it.
    wait_until("a backlog in the queue", Duration::from_secs(30), || {
        c.queue_depth().is_some_and(|d| d >= 30)
    });
    c.proxy.restore();
    wait_until("the backlog as replay", Duration::from_secs(90), || {
        c.data("counter").iter().filter(|m| m.replay()).count() >= 20 && c.queue_depth() == Some(0)
    });
    // Live data resumes after the backlog.
    let replayed = c.data("counter").iter().filter(|m| m.replay()).count();
    let total = c.data("counter").len();
    wait_until(
        "live data after the replay",
        Duration::from_secs(30),
        || c.data("counter").len() >= total + 10,
    );
    c.stop_daemon();
    std::thread::sleep(Duration::from_secs(1));

    let epochs = check_delivery(&c, "counter");
    check_delivery(&c, "spindle/speed");
    assert_retained_is_live(&c);
    assert_eq!(epochs.len(), 1, "one daemon run, one epoch: {epochs:?}");
    // Backlog and live data arrive in per-point order, the live samples wait behind the backlog.
    // The one exception: records that were handed to the broker just before the cut and never
    // acknowledged are sent again from the head of the queue, so the order breaks once.
    assert!(descents(&c, "counter") <= 1, "{}", descents(&c, "counter"));
    assert!(descents(&c, "spindle/speed") <= 1);
    assert!(
        replayed >= 20,
        "{replayed} replayed of {live_before} live before"
    );
    c.finish();
}

#[test]
fn kill_9_with_a_backlog_loses_nothing_that_was_synced() {
    if !broker_up() {
        return;
    }
    // `fsync: always`: every record is on disk before the daemon moves on, so a SIGKILL may not
    // lose any of them.
    let mut c = Chaos::new("overflow: drop_oldest, fsync: always", 100);
    c.record(150);
    c.start_daemon();
    wait_until("live data", Duration::from_secs(30), || {
        c.data("counter").len() >= 10
    });
    c.proxy.cut();
    wait_until("a backlog in the queue", Duration::from_secs(30), || {
        c.queue_depth().is_some_and(|d| d >= 40)
    });
    c.kill9();
    c.proxy.restore();
    c.start_daemon();
    wait_until("the old backlog as replay", Duration::from_secs(90), || {
        c.data("counter").iter().filter(|m| m.replay()).count() >= 10 && c.queue_depth() == Some(0)
    });
    wait_until(
        "live data of the second run",
        Duration::from_secs(30),
        || epochs_seen(&c) == 2,
    );
    c.stop_daemon();
    std::thread::sleep(Duration::from_secs(1));

    let epochs = check_delivery(&c, "counter");
    check_delivery(&c, "spindle/speed");
    assert_retained_is_live(&c);
    assert_eq!(epochs.len(), 2, "two runs, two epochs: {epochs:?}");
    // The first run's records arrived as replay under the first epoch.
    let first = c.data("counter")[0].epoch().unwrap().to_owned();
    let replayed_old = c
        .data("counter")
        .iter()
        .filter(|m| m.replay() && m.epoch() == Some(first.as_str()))
        .count();
    assert!(replayed_old >= 10, "{replayed_old}");
    c.finish();
}

#[test]
fn kill_9_in_the_middle_of_a_replay_still_delivers_everything() {
    if !broker_up() {
        return;
    }
    // A slow replay (50 messages per second) leaves time to kill the daemon half way.
    let mut c = Chaos::new(
        "overflow: drop_oldest, fsync: always, replay_max_msgs_per_s: 50",
        100,
    );
    c.record(240);
    c.start_daemon();
    wait_until("live data", Duration::from_secs(30), || {
        c.data("counter").len() >= 10
    });
    c.proxy.cut();
    wait_until("a large backlog", Duration::from_secs(60), || {
        c.queue_depth().is_some_and(|d| d >= 300)
    });
    c.proxy.restore();
    wait_until("the replay to start", Duration::from_secs(60), || {
        c.data("counter").iter().filter(|m| m.replay()).count() >= 20
    });
    let depth = c.queue_depth().unwrap_or(0);
    assert!(
        depth > 50,
        "the replay should still be running (depth {depth})"
    );
    c.kill9();
    c.start_daemon();
    wait_until("everything delivered", Duration::from_secs(180), || {
        c.queue_depth() == Some(0)
    });
    // Let the recorder catch up with the last acknowledgements.
    std::thread::sleep(Duration::from_secs(2));
    wait_until(
        "live data of the second run",
        Duration::from_secs(30),
        || epochs_seen(&c) == 2,
    );
    c.stop_daemon();
    std::thread::sleep(Duration::from_secs(1));

    let epochs = check_delivery(&c, "counter");
    check_delivery(&c, "spindle/speed");
    assert_retained_is_live(&c);
    assert_eq!(epochs.len(), 2, "two runs, two epochs: {epochs:?}");
    // Two disruptions (the cut and the kill): the records that were handed out but not
    // acknowledged are sent again each time, so the order breaks at most twice per point.
    assert!(descents(&c, "counter") <= 2, "{}", descents(&c, "counter"));
    assert!(descents(&c, "spindle/speed") <= 2);
    // Some messages were delivered twice (at least once delivery), none were lost.
    let first = c.data("counter")[0].epoch().unwrap().to_owned();
    let all = c.data("counter");
    let of_first: Vec<&Seen> = all
        .iter()
        .filter(|m| m.epoch() == Some(first.as_str()))
        .collect();
    let unique: BTreeSet<u64> = of_first.iter().filter_map(|m| m.seq()).collect();
    assert!(of_first.len() >= unique.len());
    // The backlog held at least 300 records, two points and some events: >= 100 per point.
    assert!(unique.len() >= 100, "{}", unique.len());
    c.finish();
}

fn overflow_keeps_the_right_end(policy: &str) {
    if !broker_up() {
        return;
    }
    let mut c = Chaos::new(&format!("overflow: {policy}, max_bytes: 64KiB"), 50);
    c.record(150);
    c.start_daemon();
    wait_until("live data", Duration::from_secs(30), || {
        c.data("counter").len() >= 10
    });
    c.proxy.cut();
    wait_until("the queue to overflow", Duration::from_secs(120), || {
        c.dropped() > 0
    });
    // The bound holds while the broker is away.
    std::thread::sleep(Duration::from_secs(2));
    let bytes = c.queue()["bytes"].as_u64().unwrap();
    assert!(bytes <= 64 * 1024, "{bytes} bytes stored, limit is 64 KiB");
    c.proxy.restore();
    wait_until("the backlog as replay", Duration::from_secs(90), || {
        c.data("counter").iter().any(Seen::replay) && c.queue_depth() == Some(0)
    });
    let total = c.data("counter").len();
    wait_until(
        "live data after the replay",
        Duration::from_secs(30),
        || c.data("counter").len() >= total + 10,
    );
    assert!(c.alive());
    c.stop_daemon();
    std::thread::sleep(Duration::from_secs(1));

    let all = c.data("counter");
    let seqs: BTreeSet<u64> = all.iter().filter_map(Seen::seq).collect();
    let max = *seqs.iter().next_back().unwrap();
    let missing: Vec<u64> = (1..=max).filter(|n| !seqs.contains(n)).collect();
    assert!(
        !missing.is_empty(),
        "the overflow dropped nothing that was seen"
    );
    let replayed: Vec<u64> = all
        .iter()
        .filter(|m| m.replay())
        .filter_map(Seen::seq)
        .collect();
    assert!(!replayed.is_empty());
    let first_replayed = *replayed.iter().min().unwrap();
    match policy {
        // The oldest records were dropped, so the replay starts after the first hole.
        "drop_oldest" => assert!(
            first_replayed > missing[0],
            "first hole {}, replay starts at {first_replayed}",
            missing[0]
        ),
        // The oldest records were kept, so the replay starts right after what went out live,
        // before the first hole. (New records may fill room that the replay frees, so more
        // holes can follow.)
        _ => assert!(
            first_replayed < missing[0],
            "first hole {}, replay starts at {first_replayed}",
            missing[0]
        ),
    }
    // Live data went on after the gap.
    assert!(max > missing[0]);
    assert_retained_is_live(&c);
    c.finish();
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
    // Needs a small filesystem. CI mounts a tmpfs and sets the variable; locally:
    // `docker run --tmpfs /mnt/small:size=1m,uid=1000 ...` (see docs/operations.md).
    let Some(small) = std::env::var_os("HEPTGON_CHAOS_SMALL_FS") else {
        assert!(
            std::env::var_os("HEPTGON_REQUIRE_SMALL_FS").is_none(),
            "HEPTGON_CHAOS_SMALL_FS is not set and HEPTGON_REQUIRE_SMALL_FS is set"
        );
        eprintln!("SKIPPED: HEPTGON_CHAOS_SMALL_FS is not set");
        return;
    };
    let queue_dir = PathBuf::from(small).join(unique("q"));
    std::fs::create_dir_all(&queue_dir).unwrap();
    let mut c = Chaos::new(
        &format!(
            "overflow: drop_oldest, max_bytes: 512MiB, dir: {}",
            queue_dir.display()
        ),
        20,
    );
    c.record(150);
    c.start_daemon();
    wait_until("live data", Duration::from_secs(30), || {
        c.data("counter").len() >= 10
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
    let start = Instant::now();
    while c.queue_depth() != Some(0) {
        let log = c.log();
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "the queue did not drain: {}\n{}\nsink: {:?}\n{}",
            c.queue(),
            c.api("/readyz").unwrap_or(Json::Null),
            c.api_raw("/v1/sinks/json-uns"),
            &log[log.len().saturating_sub(3000)..]
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    wait_until("recovery", Duration::from_secs(60), || {
        c.ready() == Some(true)
    });
    let total = c.data("counter").len();
    let start = Instant::now();
    while c.data("counter").len() < total + 10 {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "no live data after recovery: {}\n{}\nfiles: {:?}",
            c.api_raw("/v1/sinks/json-uns"),
            c.api_raw("/readyz"),
            std::fs::read_dir(&queue_dir)
                .map(|d| d
                    .filter_map(|e| e.ok())
                    .map(|e| (e.file_name(), e.metadata().map(|m| m.len()).unwrap_or(0)))
                    .collect::<Vec<_>>())
                .unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    c.stop_daemon();
    let _ = std::fs::remove_dir_all(queue_dir);
    c.finish();
}

fn segment_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|r| r.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default();
    v.retain(|p| p.extension().is_some_and(|e| e == "log"));
    v.sort();
    v
}

#[test]
fn a_damaged_queue_is_skipped_and_a_missing_one_is_recreated() {
    if !broker_up() {
        return;
    }
    let mut c = Chaos::new("overflow: drop_oldest, fsync: always", 50);
    c.record(180);
    c.start_daemon();
    wait_until("live data", Duration::from_secs(30), || {
        c.data("counter").len() >= 10
    });
    c.proxy.cut();
    wait_until("a backlog in the queue", Duration::from_secs(30), || {
        c.queue_depth().is_some_and(|d| d >= 100)
    });
    c.kill9();
    let queue_dir = c.dir.join("state/queues/json-uns");
    let segments = segment_files(&queue_dir);
    assert!(!segments.is_empty(), "no queue segment in {queue_dir:?}");

    // Damage the middle of the newest segment.
    let last = segments.last().unwrap();
    let mut bytes = std::fs::read(last).unwrap();
    let mid = bytes.len() / 2;
    for b in &mut bytes[mid..mid + 64] {
        *b ^= 0xFF;
    }
    std::fs::write(last, bytes).unwrap();

    c.proxy.restore();
    c.start_daemon();
    wait_until("the second run to be live", Duration::from_secs(90), || {
        epochs_seen(&c) == 2 && c.queue_depth() == Some(0)
    });
    assert!(c.alive(), "{}", c.log());
    // The records before the damage were delivered, in order, without a gap.
    let first = c.data("counter")[0].epoch().unwrap().to_owned();
    let seqs: BTreeSet<u64> = c
        .data("counter")
        .iter()
        .filter(|m| m.epoch() == Some(first.as_str()))
        .filter_map(Seen::seq)
        .collect();
    let prefix = (1..).take_while(|n| seqs.contains(n)).count();
    assert!(
        prefix >= 20,
        "only {prefix} records before the damage were delivered"
    );
    assert!(c.queue()["corrupt_records"].as_u64().is_some());
    c.stop_daemon();

    // Now the whole queue directory is gone.
    std::fs::remove_dir_all(c.dir.join("state/queues")).unwrap();
    c.start_daemon();
    wait_until("the third run to be live", Duration::from_secs(60), || {
        epochs_seen(&c) == 3
    });
    assert!(c.alive(), "{}", c.log());
    c.stop_daemon();
    c.finish();
}

#[test]
fn reload_under_load_loses_no_sample() {
    if !broker_up() {
        return;
    }
    let mut c = Chaos::new("overflow: drop_oldest", 20);
    c.record(150);
    c.start_daemon();
    wait_until("live data", Duration::from_secs(30), || {
        c.data("counter").len() >= 50
    });

    // 1. A connection is added.
    c.second_connection = true;
    let r = c.reload();
    assert_eq!(r["added"], serde_json::json!(["connection:sim02"]), "{r}");
    let press02 = format!("{}/demo/line1/press02/data/counter", c.enterprise);
    wait_until("the new connection", Duration::from_secs(30), || {
        c.seen().iter().filter(|m| m.topic == press02).count() >= 20
    });
    // 2. The sink changes, so it restarts on the same queue.
    c.heartbeat_s = 3;
    let r = c.reload();
    assert_eq!(r["restarted"], serde_json::json!(["sink:json-uns"]), "{r}");
    let before = c.data("counter").len();
    wait_until(
        "data after the sink restart",
        Duration::from_secs(30),
        || c.data("counter").len() >= before + 30,
    );
    // 3. The connection goes away again.
    c.second_connection = false;
    let r = c.reload();
    assert_eq!(r["removed"], serde_json::json!(["connection:sim02"]), "{r}");
    let before = c.data("counter").len();
    wait_until("data after the removal", Duration::from_secs(30), || {
        c.data("counter").len() >= before + 30
    });
    assert!(c.alive());
    c.stop_daemon();
    std::thread::sleep(Duration::from_secs(1));

    // The untouched connection never skipped a number, through all three reloads.
    let epochs = check_delivery(&c, "counter");
    check_delivery(&c, "spindle/speed");
    assert_retained_is_live(&c);
    assert_eq!(
        epochs.len(),
        1,
        "a reload does not start a new epoch: {epochs:?}"
    );
    // The added one is contiguous too.
    let seqs: BTreeSet<u64> = c
        .seen()
        .iter()
        .filter(|m| m.topic == press02)
        .filter_map(Seen::seq)
        .collect();
    let max = *seqs.iter().next_back().unwrap();
    assert!((1..=max).all(|n| seqs.contains(&n)), "press02 has a gap");
    c.finish();
}

#[test]
fn a_slow_broker_does_not_grow_the_daemon() {
    if !broker_up() {
        return;
    }
    // Acknowledgements arrive 1.5 s late, so the queue grows faster than it drains.
    let mut c = Chaos::new("overflow: drop_oldest, max_bytes: 1MiB", 10);
    c.record(150);
    c.start_daemon();
    wait_until("live data", Duration::from_secs(30), || {
        c.data("counter").len() >= 10
    });
    std::thread::sleep(Duration::from_secs(3));
    let base = c.rss_kib().expect("VmRSS");
    c.proxy.set_delay(1500);
    let mut peak = base;
    for _ in 0..40 {
        std::thread::sleep(Duration::from_secs(1));
        peak = peak.max(c.rss_kib().expect("VmRSS"));
        assert!(c.alive(), "{}", c.log());
        let bytes = c.queue()["bytes"].as_u64().unwrap_or(0);
        assert!(bytes <= 1024 * 1024, "{bytes} bytes queued, limit is 1 MiB");
    }
    assert!(
        c.dropped() > 0,
        "the queue should have overflowed: {}",
        c.queue()
    );
    assert!(
        peak - base < 40 * 1024,
        "resident memory grew from {base} KiB to {peak} KiB"
    );
    c.proxy.set_delay(0);
    // The sim keeps producing 200 records a second, so the queue is never exactly empty: it is
    // drained when only the records in flight are left.
    wait_until("the backlog to drain", Duration::from_secs(120), || {
        c.queue_depth().is_some_and(|d| d <= 64)
    });
    c.stop_daemon();
    c.finish();
}

/// Retained data seen by a new subscriber right now, as documents.
fn retained_data(c: &Chaos) -> Vec<Json> {
    let out = Command::new("timeout")
        .args([
            "20",
            "mosquitto_sub",
            "-h",
            &host(),
            "-p",
            &PLAIN.to_string(),
            "-t",
            &format!("{}/demo/line1/press01/data/#", c.enterprise),
            "--retained-only",
            "-F",
            "%p",
            "-W",
            "3",
        ])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

#[test]
fn a_subscriber_that_joins_during_a_replay_only_ever_gets_live_retained_state() {
    if !broker_up() {
        return;
    }
    // 20 messages a second keep the replay going for a long time.
    let mut c = Chaos::new(
        "overflow: drop_oldest, fsync: always, replay_max_msgs_per_s: 20",
        50,
    );
    c.record(150);
    c.start_daemon();
    wait_until("live data", Duration::from_secs(30), || {
        c.data("counter").len() >= 10
    });
    c.proxy.cut();
    wait_until("a backlog in the queue", Duration::from_secs(60), || {
        c.queue_depth().is_some_and(|d| d >= 200)
    });
    c.proxy.restore();
    wait_until("the replay to start", Duration::from_secs(60), || {
        c.data("counter").iter().filter(|m| m.replay()).count() >= 5
    });
    // Three subscribers join while the backlog is being replayed.
    for round in 0..3 {
        assert!(
            c.queue_depth().unwrap_or(0) > 50,
            "round {round}: the replay must still be running"
        );
        let state = retained_data(&c);
        assert!(!state.is_empty(), "round {round}: no retained state at all");
        for doc in &state {
            assert_ne!(
                doc["replay"].as_bool(),
                Some(true),
                "round {round}: replayed data is retained: {doc}"
            );
        }
    }
    // After the backlog, the retained value of every point is the newest one that was delivered.
    wait_until("the backlog to drain", Duration::from_secs(240), || {
        c.queue_depth().is_some_and(|d| d <= 5)
    });
    std::thread::sleep(Duration::from_secs(2));
    let newest = c
        .data("counter")
        .iter()
        .filter_map(Seen::seq)
        .max()
        .unwrap();
    let retained = retained_data(&c);
    let counter = retained
        .iter()
        .filter(|d| d["v"].is_i64() || d["v"].is_u64())
        .filter_map(|d| d["seq"].as_u64())
        .max()
        .unwrap();
    assert!(
        counter + 20 >= newest,
        "retained counter is at seq {counter}, the newest delivered is {newest}"
    );
    c.stop_daemon();
    c.finish();
}
