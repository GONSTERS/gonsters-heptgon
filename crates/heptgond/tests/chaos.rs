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
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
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
        let (d, st, o) = (Arc::clone(&down), Arc::clone(&stop), Arc::clone(&open));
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
                pipe(&client, &upstream);
                pipe(&upstream, &client);
            }
        });
        Self {
            port,
            down,
            open,
            stop,
        }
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
fn pipe(from: &TcpStream, to: &TcpStream) {
    let (mut from, mut to) = (from.try_clone().unwrap(), to.try_clone().unwrap());
    std::thread::spawn(move || {
        let mut buf = [0_u8; 16 * 1024];
        while let Ok(n) = from.read(&mut buf) {
            if n == 0 || to.write_all(&buf[..n]).is_err() {
                break;
            }
        }
        let _ = from.shutdown(Shutdown::Both);
        let _ = to.shutdown(Shutdown::Both);
    });
}

fn unique(prefix: &str) -> String {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{prefix}{}x{n}", std::process::id())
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
    retained: bool,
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
}

impl Chaos {
    /// `queue_extra` is added to the sink's `queue:` block, `interval_ms` is the poll interval.
    fn new(queue_extra: &str, interval_ms: u32) -> Self {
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
        };
        c.write_config(queue_extra, interval_ms);
        c
    }

    fn config_path(&self) -> PathBuf {
        self.dir.join("config.yaml")
    }

    fn write_config(&self, queue_extra: &str, interval_ms: u32) {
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
    heartbeat_s: 2
    queue: {{ overflow: drop_oldest{extra} }}
connections:
  - id: sim01
    connector: sim
    asset: line1/press01
    interval_ms: {interval_ms}
    points:
      - {{ path: counter, address: 'counter:step=1', type: int32 }}
      - {{ path: spindle/speed, address: 'ramp:min=0,max=3000,period_s=5', type: float64, unit: rpm }}
",
            node = self.node,
            ent = self.enterprise,
            api = self.api_port,
            dir = self.dir.display(),
            proxy = self.proxy.port,
            extra = if queue_extra.is_empty() {
                String::new()
            } else {
                format!(", {queue_extra}")
            },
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
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("daemon.log"))
            .unwrap();
        self.daemon = Some(
            Command::new(env!("CARGO_BIN_EXE_heptgond"))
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
                .unwrap(),
        );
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
                let (r, t, p) = (parts.next()?, parts.next()?, parts.next()?);
                Some(Seen {
                    retained: r == "1",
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
        // Retained messages of this enterprise must not stay on the shared broker.
        let _ = Command::new("mosquitto_sub")
            .args([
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

fn wait_until(what: &str, timeout: Duration, mut cond: impl FnMut() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(start.elapsed() < timeout, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The delivery guarantees, per epoch: every `seq` from 1 to the highest seen arrived at least
/// once (no gap), every replayed message is non-retained, and a retained message is never a
/// replay. Returns the epochs found.
fn check_delivery(c: &Chaos, point: &str) -> BTreeMap<String, BTreeSet<u64>> {
    let mut per_epoch: BTreeMap<String, BTreeSet<u64>> = BTreeMap::new();
    for m in c.data(point) {
        assert!(
            !(m.retained && m.replay()),
            "a replayed message was retained: {:?}",
            m.doc
        );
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
    let mut c = Chaos::new("", 100);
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
    assert_eq!(epochs.len(), 1, "one daemon run, one epoch: {epochs:?}");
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
    let mut c = Chaos::new("fsync: always", 100);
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
    let mut c = Chaos::new("fsync: always, replay_max_msgs_per_s: 50", 100);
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
    assert_eq!(epochs.len(), 2, "two runs, two epochs: {epochs:?}");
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
