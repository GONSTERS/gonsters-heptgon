//! Chaos tests for the real connectors (Phase 3 plan sections 6.4, 6.5 and 6.7): the real
//! `heptgond`, a real Mosquitto broker behind a fault proxy, a test server behind a second proxy,
//! and `mosquitto_sub` as the independent recorder.
//!
//! * **Broker outage, one run per connector:** the sink loses the broker while the connector keeps
//!   reading; afterwards the backlog arrives as `replay` with no gap in `seq`, and nothing replayed
//!   is retained.
//! * **Server outages, 20 cycles per connector:** the server link is cut and restored 20 times; every
//!   cycle gives bad quality, then good values again; the daemon never panics and `seq` has no gap.
//! * **Secrets:** a password and a private key never appear in the daemon log, the config dump, the
//!   status or the connection list.
//!
//! The read-only proof on the wire is `testenv/check-no-writes.sh` over the test servers' logs (CI
//! and the stop gate run it after these tests).
//!
//! Needs the broker and the test servers (see `connectors_e2e.rs`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{BROKER, Proxy, broker_up, free_port, host, server, unique, wait_until};
use serde_json::Value as Json;

/// How many times the server link is cut in the outage test.
const CYCLES: usize = 20;

/// One connection to test. `block` has `PORT` for the proxy port of the server.
struct Case {
    name: &'static str,
    block: String,
    /// `(address, path, type)`.
    points: Vec<(String, &'static str, &'static str)>,
    /// A proxy in front of the server, or `None` when the broker is the source.
    server: Arc<Proxy>,
}

struct Seen {
    topic: String,
    replay: bool,
    retain: bool,
    doc: Json,
}

struct Harness {
    group: String,
    dir: PathBuf,
    api_port: u16,
    broker: Arc<Proxy>,
    daemon: Option<Child>,
    recorder: Option<Child>,
    asset: String,
}

impl Harness {
    fn new(case: &Case, extra: &str) -> Self {
        let group = unique("c3ch");
        let dir = std::env::temp_dir().join(&group);
        std::fs::create_dir_all(&dir).unwrap();
        let h = Self {
            asset: format!("line1/{}", case.name),
            group,
            dir,
            api_port: free_port(),
            broker: Proxy::start((host(), BROKER)),
            daemon: None,
            recorder: None,
        };
        let node = h.group.replace("c3ch", "edge");
        let points: String = case
            .points
            .iter()
            .map(|(a, p, t)| format!("      - {{ path: {p}, address: '{a}', type: {t} }}\n"))
            .collect();
        let yaml = format!(
            "\
node:
  id: {node}
  enterprise: {group}
  site: demo
  hierarchy: [line, asset]
  api: {{ bind: '127.0.0.1:{api}', token_file: {dir}/token }}
sinks:
  - id: json-uns
    type: mqtt-json
    url: mqtt://127.0.0.1:{bp}
    qos: 1
    heartbeat_s: 2
    queue: {{ overflow: drop_oldest }}
connections:
  - id: {name}
    asset: {asset}
    interval_ms: 200
    timeout_ms: 1000
{block}    points:
{points}",
            group = h.group,
            api = h.api_port,
            dir = h.dir.display(),
            bp = h.broker.port,
            name = case.name,
            asset = h.asset,
            block = case.block.replace("PORT", &case.server.port.to_string()) + extra,
        );
        std::fs::write(h.dir.join("config.yaml"), yaml).unwrap();
        h
    }

    fn topic(&self, path: &str) -> String {
        format!("{}/demo/{}/data/{path}", self.group, self.asset)
    }

    fn start(&mut self, seconds: u32) {
        // Start the daemon only once the broker has acknowledged the subscription, or the first
        // messages are missed. `-d` prints the SUBACK; `stdbuf` makes it appear at once.
        for attempt in 1..=5 {
            let out = std::fs::File::create(self.dir.join("capture.txt")).unwrap();
            let rec = Command::new("stdbuf")
                .args([
                    "-oL",
                    "mosquitto_sub",
                    "-d",
                    "-h",
                    &host(),
                    "-p",
                    &BROKER.to_string(),
                    "-q",
                    "1",
                    "-t",
                    &format!("{}/#", self.group),
                    "-F",
                    "%r|%t|%p",
                    "-W",
                    &seconds.to_string(),
                ])
                .stdout(out)
                .spawn()
                .unwrap();
            self.recorder = Some(rec);
            let deadline = Instant::now() + Duration::from_secs(10);
            let capture = self.dir.join("capture.txt");
            let subscribed = loop {
                let text = std::fs::read_to_string(&capture).unwrap_or_default();
                if text.contains("SUBACK") {
                    break true;
                }
                if Instant::now() > deadline {
                    break false;
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            if subscribed {
                break;
            }
            if let Some(mut failed) = self.recorder.take() {
                let _ = failed.kill();
                let _ = failed.wait();
            }
            assert!(attempt < 5, "mosquitto_sub does not subscribe");
        }
        self.daemon = Some(
            Command::new(env!("CARGO_BIN_EXE_heptgond"))
                .args([
                    "--config",
                    self.dir.join("config.yaml").to_str().unwrap(),
                    "--log-format",
                    "json",
                ])
                .env("STATE_DIRECTORY", self.dir.join("state"))
                .env("HEPTGON_TEST_SECRET", "s3cr3t-value-for-test-7f3a9c")
                .stdout(Stdio::null())
                .stderr(std::fs::File::create(self.dir.join("daemon.log")).unwrap())
                .spawn()
                .unwrap(),
        );
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("daemon.log")).unwrap_or_default()
    }

    fn seen(&self) -> Vec<Seen> {
        std::fs::read_to_string(self.dir.join("capture.txt"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let mut p = l.splitn(3, '|');
                let (r, t, body) = (p.next()?, p.next()?, p.next()?);
                let doc: Json = serde_json::from_str(body).ok()?;
                Some(Seen {
                    topic: t.to_owned(),
                    replay: doc["replay"] == true,
                    retain: r == "1",
                    doc,
                })
            })
            .collect()
    }

    fn api(&self, path: &str) -> String {
        let token = std::fs::read_to_string(self.dir.join("token")).unwrap_or_default();
        self.api_with(path, token.trim())
    }

    /// A GET with the given bearer token (a wrong one, to see the audit entry).
    fn api_with(&self, path: &str, token: &str) -> String {
        let Ok(mut s) = TcpStream::connect(("127.0.0.1", self.api_port)) else {
            return String::new();
        };
        s.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let _ = write!(
            s,
            "GET {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        );
        let mut raw = String::new();
        let _ = s.read_to_string(&mut raw);
        raw
    }

    fn stop(&mut self) {
        if let Some(mut d) = self.daemon.take() {
            Command::new("sh")
                .args(["-c", &format!("kill -TERM {}", d.id())])
                .status()
                .unwrap();
            let start = Instant::now();
            let status = loop {
                if let Some(s) = d.try_wait().unwrap() {
                    break s;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(20),
                    "daemon did not stop"
                );
                std::thread::sleep(Duration::from_millis(50));
            };
            assert!(status.success(), "exit {status:?}\n{}", self.log());
        }
        std::thread::sleep(Duration::from_millis(800));
    }

    /// Like `wait_until`, but a timeout also shows the daemon log and what was seen.
    fn wait(&self, what: &str, timeout: Duration, mut cond: impl FnMut() -> bool) {
        let start = Instant::now();
        while !cond() {
            assert!(
                start.elapsed() < timeout,
                "timed out waiting for {what}; {} messages seen, last: {:?}; connections: {}; daemon log:\n{}",
                self.seen().len(),
                self.seen()
                    .iter()
                    .rev()
                    .take(6)
                    .map(|m| (m.topic.clone(), m.doc["q"].clone(), m.retain, m.replay))
                    .collect::<Vec<_>>(),
                self.api("/v1/connections"),
                self.log()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn finish(mut self) {
        if let Some(mut r) = self.recorder.take() {
            let _ = r.kill();
            let _ = r.wait();
        }
        assert!(!self.log().contains("panicked"), "{}", self.log());
        let _ = Command::new("timeout")
            .args([
                "20",
                "mosquitto_sub",
                "-h",
                &host(),
                "-p",
                &BROKER.to_string(),
                "-t",
                &format!("{}/#", self.group),
                "--retained-only",
                "--remove-retained",
                "-W",
                "3",
            ])
            .output();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        for c in [self.daemon.as_mut(), self.recorder.as_mut()]
            .into_iter()
            .flatten()
        {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// `seq` of every sample of every point, per epoch: no gap below the highest number.
fn assert_no_gap(h: &Harness, case: &Case) {
    for (_, path, _) in &case.points {
        let mut per_epoch: BTreeMap<String, BTreeSet<u64>> = BTreeMap::new();
        for m in h.seen().iter().filter(|m| m.topic == h.topic(path)) {
            per_epoch
                .entry(m.doc["ep"].as_str().unwrap().to_owned())
                .or_default()
                .insert(m.doc["seq"].as_u64().unwrap());
        }
        assert!(!per_epoch.is_empty(), "no data for {path}\n{}", h.log());
        for (epoch, seqs) in per_epoch {
            let max = *seqs.iter().next_back().unwrap();
            let missing: Vec<u64> = (1..=max).filter(|n| !seqs.contains(n)).collect();
            assert!(
                missing.is_empty(),
                "{}/{path} epoch {epoch}: {} seq missing below {max}: {:?}\n{}",
                case.name,
                missing.len(),
                &missing[..missing.len().min(20)],
                h.log()
            );
        }
    }
}

fn broker_outage(case: &Case) {
    if !broker_up() {
        return;
    }
    let mut h = Harness::new(case, "");
    h.start(180);
    let count = |h: &Harness, path: &str, replay: bool| {
        h.seen()
            .iter()
            .filter(|m| m.topic == h.topic(path) && m.replay == replay)
            .count()
    };
    let paths: Vec<&str> = case.points.iter().map(|(_, p, _)| *p).collect();
    h.wait(
        &format!("{}: live data", case.name),
        Duration::from_secs(60),
        || paths.iter().all(|p| count(&h, p, false) >= 4),
    );
    // Samples taken before the broker link was up are rightly flagged replay, so count from here.
    let before: Vec<usize> = paths.iter().map(|p| count(&h, p, true)).collect();
    h.broker.cut();
    // The connector keeps reading; the samples wait in the queue.
    std::thread::sleep(Duration::from_secs(9));
    h.broker.restore();
    h.wait(
        &format!("{}: the backlog as replay", case.name),
        Duration::from_secs(90),
        || {
            paths
                .iter()
                .zip(&before)
                .all(|(p, n)| count(&h, p, true) >= n + 4)
        },
    );
    let live_after = paths.iter().map(|p| count(&h, p, false)).sum::<usize>();
    h.wait(
        &format!("{}: live data after the replay", case.name),
        Duration::from_secs(60),
        || paths.iter().map(|p| count(&h, p, false)).sum::<usize>() >= live_after + paths.len() * 2,
    );
    h.stop();
    assert_no_gap(&h, case);
    // The broker side: a message that was delivered as a retained message is never a replay.
    let retained = Command::new("timeout")
        .args([
            "20",
            "mosquitto_sub",
            "-h",
            &host(),
            "-p",
            &BROKER.to_string(),
            "-t",
            &format!("{}/#", h.group),
            "--retained-only",
            "-F",
            "%t|%p",
            "-W",
            "3",
        ])
        .output()
        .unwrap();
    for line in String::from_utf8_lossy(&retained.stdout)
        .lines()
        .filter(|l| l.contains("/data/"))
    {
        assert!(!line.contains("\"replay\":true"), "retained replay: {line}");
    }
    assert!(h.seen().iter().filter(|m| m.replay).all(|m| !m.retain));
    h.finish();
}

fn server_outages(case: &Case) {
    if !broker_up() {
        return;
    }
    let mut h = Harness::new(case, "");
    h.start(600);
    let paths: Vec<&str> = case.points.iter().map(|(_, p, _)| *p).collect();
    let quality_since = |h: &Harness, from: usize, q: &str| {
        let seen = h.seen();
        paths.iter().all(|p| {
            seen[from.min(seen.len())..]
                .iter()
                .any(|m| m.topic == h.topic(p) && m.doc["q"] == q)
        })
    };
    h.wait(
        &format!("{}: first good values", case.name),
        Duration::from_secs(60),
        || quality_since(&h, 0, "good"),
    );
    for cycle in 1..=CYCLES {
        let from = h.seen().len();
        case.server.cut();
        h.wait(
            &format!("{}: cycle {cycle}: bad quality", case.name),
            Duration::from_secs(40),
            || quality_since(&h, from, "bad"),
        );
        let mid = h.seen().len();
        case.server.restore();
        h.wait(
            &format!("{}: cycle {cycle}: good again", case.name),
            Duration::from_secs(60),
            || quality_since(&h, mid, "good"),
        );
        assert!(
            h.daemon.as_mut().unwrap().try_wait().unwrap().is_none(),
            "daemon died in cycle {cycle}"
        );
    }
    // The connection is online at the end and the daemon still answers.
    let conns = h.api("/v1/connections");
    assert!(conns.contains("\"online\""), "{conns}");
    h.stop();
    assert_no_gap(&h, case);
    h.finish();
}

fn modbus_case() -> Option<Case> {
    let upstream = server("HEPTGON_TEST_MODBUS", None)?;
    Some(Case {
        name: "modbus01",
        block: "    connector: modbus\n    modbus: { transport: tcp, host: 127.0.0.1, port: PORT, unit_id: 1, byte_order: big, word_order: big, address_base: 0 }\n".into(),
        points: vec![
            ("hr:100".into(), "f32", "float32"),
            ("hr:102".into(), "i32", "int32"),
            ("co:0".into(), "coil", "bool"),
        ],
        server: Proxy::start(upstream),
    })
}

fn opcua_case() -> Option<Case> {
    let (h, _) = server("HEPTGON_TEST_OPCUA", Some(14840))?;
    Some(Case {
        name: "opcua01",
        block: "    connector: opcua\n    opcua: { endpoint: 'opc.tcp://127.0.0.1:PORT/heptgon', sampling_ms: 200, publishing_ms: 200 }\n".into(),
        // These two change every second, so a subscription has something to push.
        points: vec![
            ("ns=2;s=Counter".into(), "counter", "int32"),
            ("ns=2;s=Temp".into(), "temp", "float64"),
        ],
        server: Proxy::start((h, 14840)),
    })
}

fn s7_case() -> Option<Case> {
    let upstream = server("HEPTGON_TEST_S7", None)?;
    Some(Case {
        name: "s701",
        block: "    connector: s7\n    s7: { host: 127.0.0.1, port: PORT, rack: 0, slot: 1 }\n"
            .into(),
        points: vec![
            ("DB1.DBD0".into(), "real", "float32"),
            ("DB1.DBW4".into(), "int", "int16"),
            ("I0.1".into(), "in1", "bool"),
        ],
        server: Proxy::start(upstream),
    })
}

fn slmp_case() -> Option<Case> {
    let upstream = server("HEPTGON_TEST_SLMP", None)?;
    Some(Case {
        name: "slmp01",
        block: "    connector: slmp\n    slmp: { host: 127.0.0.1, port: PORT }\n".into(),
        points: vec![
            ("D0".into(), "real", "float32"),
            ("D2".into(), "int", "int16"),
            ("X1F".into(), "in1", "bool"),
        ],
        server: Proxy::start(upstream),
    })
}

fn fins_case() -> Option<Case> {
    let upstream = server("HEPTGON_TEST_FINS", None)?;
    Some(Case {
        name: "fins01",
        block: "    connector: fins\n    fins: { host: 127.0.0.1, port: PORT }\n".into(),
        points: vec![
            ("D0".into(), "real", "float32"),
            ("D2".into(), "int", "int16"),
            ("CIO0.02".into(), "in1", "bool"),
        ],
        server: Proxy::start(upstream),
    })
}

fn eip_case() -> Option<Case> {
    let upstream = server("HEPTGON_TEST_EIP", None)?;
    Some(Case {
        name: "eip01",
        block: "    connector: eip\n    eip: { host: 127.0.0.1, port: PORT }\n".into(),
        points: vec![
            ("Real".into(), "real", "float32"),
            ("Int".into(), "int", "int16"),
            ("Flag".into(), "in1", "bool"),
        ],
        server: Proxy::start(upstream),
    })
}

fn ads_case() -> Option<Case> {
    let upstream = server("HEPTGON_TEST_ADS", None)?;
    Some(Case {
        name: "ads01",
        block: "    connector: ads\n    ads: { host: 127.0.0.1, port: PORT, target_net_id: '5.1.2.3.1.1' }\n".into(),
        points: vec![
            ("MAIN.Real".into(), "real", "float32"),
            ("MAIN.Int".into(), "int", "int16"),
            ("MAIN.Flag".into(), "in1", "bool"),
        ],
        server: Proxy::start(upstream),
    })
}

fn iec104_case() -> Option<Case> {
    let upstream = server("HEPTGON_TEST_IEC104", None)?;
    Some(Case {
        name: "iec10401",
        block: "    connector: iec104\n    iec104: { host: 127.0.0.1, port: PORT, common_address: 1 }\n".into(),
        points: vec![
            ("400".into(), "real", "float32"),
            ("300".into(), "int", "int16"),
            ("100".into(), "in1", "bool"),
        ],
        server: Proxy::start(upstream),
    })
}

fn bacnet_case() -> Option<Case> {
    let upstream = server("HEPTGON_TEST_BACNET", None)?;
    Some(Case {
        name: "bacnet01",
        block: "    connector: bacnet\n    bacnet: { host: 127.0.0.1, port: PORT }\n".into(),
        points: vec![
            ("ai:1".into(), "real", "float32"),
            ("bi:1".into(), "in1", "bool"),
        ],
        server: Proxy::start_udp(upstream),
    })
}

fn snmp_case() -> Option<Case> {
    let upstream = server("HEPTGON_TEST_SNMP", None)?;
    Some(Case {
        name: "snmp01",
        block: "    connector: snmp\n    snmp: { host: 127.0.0.1, port: PORT, username: heptgon, auth_password: '${env:HEPTGON_TEST_SNMP_AUTH}', priv_password: '${env:HEPTGON_TEST_SNMP_PRIV}' }\n".into(),
        points: vec![
            ("1.3.6.1.4.1.99999.1.0".into(), "int", "int32"),
            ("1.3.6.1.4.1.99999.4.0".into(), "in1", "bool"),
        ],
        server: Proxy::start_udp(upstream),
    })
}

fn dnp3_case() -> Option<Case> {
    let upstream = server("HEPTGON_TEST_DNP3", None)?;
    Some(Case {
        name: "dnp301",
        block: "    connector: dnp3\n    dnp3: { host: 127.0.0.1, port: PORT, outstation_address: 10 }\n".into(),
        points: vec![
            ("ai:0".into(), "int", "int32"),
            ("bi:0".into(), "in1", "bool"),
        ],
        server: Proxy::start(upstream),
    })
}

fn mtconnect_case() -> Option<Case> {
    let upstream = server("HEPTGON_TEST_MTCONNECT", None)?;
    Some(Case {
        name: "mtconnect01",
        block: "    connector: mtconnect\n    mtconnect: { host: 127.0.0.1, port: PORT }\n".into(),
        points: vec![
            ("parts".into(), "int", "int32"),
            ("power".into(), "in1", "bool"),
        ],
        server: Proxy::start(upstream),
    })
}

fn hostlink_case() -> Option<Case> {
    let upstream = server("HEPTGON_TEST_HOSTLINK", None)?;
    Some(Case {
        name: "kv01",
        block: "    connector: hostlink\n    hostlink: { host: 127.0.0.1, port: PORT }\n".into(),
        points: vec![
            ("DM0".into(), "real", "float32"),
            ("DM2".into(), "int", "int16"),
            ("MR102".into(), "in1", "bool"),
        ],
        server: Proxy::start(upstream),
    })
}

fn mewtocol_case() -> Option<Case> {
    let upstream = server("HEPTGON_TEST_MEWTOCOL", None)?;
    Some(Case {
        name: "fp01",
        block: "    connector: mewtocol\n    mewtocol: { host: 127.0.0.1, port: PORT }\n".into(),
        points: vec![
            ("DT0".into(), "real", "float32"),
            ("DT2".into(), "int", "int16"),
            ("R102".into(), "in1", "bool"),
        ],
        server: Proxy::start(upstream),
    })
}

fn http_case() -> Option<Case> {
    let upstream = server("HEPTGON_TEST_HTTP", None)?;
    Some(Case {
        name: "web01",
        block: "    connector: http\n    http: { url: 'http://127.0.0.1:PORT/data.json' }\n".into(),
        points: vec![
            ("/press/temp".into(), "real", "float32"),
            ("/press/count".into(), "int", "int16"),
            ("/press/running".into(), "in1", "bool"),
        ],
        server: Proxy::start(upstream),
    })
}

fn mbus_case() -> Option<Case> {
    let upstream = server("HEPTGON_TEST_MBUS", None)?;
    Some(Case {
        name: "mbus01",
        block: "    connector: mbus\n    mbus: { host: 127.0.0.1, port: PORT }\n".into(),
        points: vec![
            ("1:0".into(), "int", "int32"),
            ("1:1".into(), "temp", "float32"),
        ],
        server: Proxy::start(upstream),
    })
}

/// A feeder that publishes to the "source" broker; the returned flag stops it.
fn mqtt_case() -> Option<(
    Case,
    Arc<std::sync::atomic::AtomicBool>,
    std::thread::JoinHandle<()>,
)> {
    if !broker_up() {
        return None;
    }
    let topic = unique("ext/chaos");
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let feeder = {
        let (stop, topic) = (stop.clone(), topic.clone());
        std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                // `timeout`: a connect that hangs under load must not stop the feed for good.
                let _ = Command::new("timeout")
                    .args(["3", "mosquitto_pub"])
                    .args([
                        "-h",
                        &host(),
                        "-p",
                        &BROKER.to_string(),
                        "-t",
                        &topic,
                        "-m",
                        r#"{"t":21.5,"n":7}"#,
                    ])
                    .status();
                std::thread::sleep(Duration::from_millis(150));
            }
        })
    };
    Some((
        Case {
            name: "mqtt01",
            block: "    connector: mqtt\n    mqtt: { url: 'mqtt://127.0.0.1:PORT' }\n".into(),
            points: vec![
                (format!("{topic}|/t"), "temp", "float64"),
                (format!("{topic}|/n"), "n", "int32"),
            ],
            server: Proxy::start((host(), BROKER)),
        },
        stop,
        feeder,
    ))
}

fn with_mqtt(f: impl Fn(&Case)) {
    if let Some((case, stop, feeder)) = mqtt_case() {
        f(&case);
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        feeder.join().unwrap();
    }
}

#[test]
fn modbus_broker_outage_is_replayed() {
    modbus_case().iter().for_each(broker_outage);
}

#[test]
fn opcua_broker_outage_is_replayed() {
    opcua_case().iter().for_each(broker_outage);
}

#[test]
fn s7_broker_outage_is_replayed() {
    s7_case().iter().for_each(broker_outage);
}

#[test]
fn slmp_broker_outage_is_replayed() {
    slmp_case().iter().for_each(broker_outage);
}

#[test]
fn fins_broker_outage_is_replayed() {
    fins_case().iter().for_each(broker_outage);
}

#[test]
fn eip_broker_outage_is_replayed() {
    eip_case().iter().for_each(broker_outage);
}

#[test]
fn ads_broker_outage_is_replayed() {
    ads_case().iter().for_each(broker_outage);
}

#[test]
fn iec104_broker_outage_is_replayed() {
    iec104_case().iter().for_each(broker_outage);
}

#[test]
fn bacnet_broker_outage_is_replayed() {
    bacnet_case().iter().for_each(broker_outage);
}

#[test]
fn snmp_broker_outage_is_replayed() {
    snmp_case().iter().for_each(broker_outage);
}

#[test]
fn dnp3_broker_outage_is_replayed() {
    dnp3_case().iter().for_each(broker_outage);
}

#[test]
fn mtconnect_broker_outage_is_replayed() {
    mtconnect_case().iter().for_each(broker_outage);
}

#[test]
fn hostlink_broker_outage_is_replayed() {
    hostlink_case().iter().for_each(broker_outage);
}

#[test]
fn mewtocol_broker_outage_is_replayed() {
    mewtocol_case().iter().for_each(broker_outage);
}

#[test]
fn http_broker_outage_is_replayed() {
    http_case().iter().for_each(broker_outage);
}

#[test]
fn mbus_broker_outage_is_replayed() {
    mbus_case().iter().for_each(broker_outage);
}

#[test]
fn mqtt_broker_outage_is_replayed() {
    with_mqtt(broker_outage);
}

#[test]
fn modbus_survives_20_server_outages() {
    modbus_case().iter().for_each(server_outages);
}

#[test]
fn opcua_survives_20_server_outages() {
    opcua_case().iter().for_each(server_outages);
}

#[test]
fn s7_survives_20_server_outages() {
    s7_case().iter().for_each(server_outages);
}

#[test]
fn slmp_survives_20_server_outages() {
    slmp_case().iter().for_each(server_outages);
}

#[test]
fn fins_survives_20_server_outages() {
    fins_case().iter().for_each(server_outages);
}

#[test]
fn eip_survives_20_server_outages() {
    eip_case().iter().for_each(server_outages);
}

#[test]
fn ads_survives_20_server_outages() {
    ads_case().iter().for_each(server_outages);
}

#[test]
fn iec104_survives_20_server_outages() {
    iec104_case().iter().for_each(server_outages);
}

#[test]
fn bacnet_survives_20_server_outages() {
    bacnet_case().iter().for_each(server_outages);
}

#[test]
fn snmp_survives_20_server_outages() {
    snmp_case().iter().for_each(server_outages);
}

#[test]
fn dnp3_survives_20_server_outages() {
    dnp3_case().iter().for_each(server_outages);
}

#[test]
fn mtconnect_survives_20_server_outages() {
    mtconnect_case().iter().for_each(server_outages);
}

#[test]
fn hostlink_survives_20_server_outages() {
    hostlink_case().iter().for_each(server_outages);
}

#[test]
fn mewtocol_survives_20_server_outages() {
    mewtocol_case().iter().for_each(server_outages);
}

#[test]
fn http_survives_20_server_outages() {
    http_case().iter().for_each(server_outages);
}

#[test]
fn mbus_survives_20_server_outages() {
    mbus_case().iter().for_each(server_outages);
}

#[test]
fn mqtt_survives_20_source_outages() {
    with_mqtt(server_outages);
}

/// A server, or someone in between, that sends damaged answers: the daemon does not panic (debug
/// build, so arithmetic overflow counts) and reads good values again afterwards.
fn hostile_server(case: &Case) {
    if !broker_up() {
        return;
    }
    let mut h = Harness::new(case, "");
    h.start(180);
    let topic = h.topic(case.points[0].1);
    let good = |h: &Harness| {
        h.seen()
            .iter()
            .filter(|m| m.topic == topic && m.doc["q"] == "good")
            .count()
    };
    h.wait("first good value", Duration::from_secs(60), || good(&h) > 0);
    // Damage, then cut and restore so that connection setup is damaged too.
    case.server.garble(true);
    for _ in 0..4 {
        std::thread::sleep(Duration::from_secs(5));
        case.server.cut();
        case.server.restore();
    }
    case.server.garble(false);
    // The damage must have reached the connector, or this test proves nothing.
    assert!(
        h.seen()
            .iter()
            .any(|m| m.topic == topic && m.doc["q"] != "good"),
        "{}: nothing was damaged\n{}",
        case.name,
        h.log()
    );
    let before = good(&h);
    h.wait("good values again", Duration::from_secs(90), || {
        good(&h) > before + 3
    });
    h.stop();
    h.finish();
}

#[test]
fn hostile_answers_do_not_panic_any_connector() {
    let cases: [fn() -> Option<Case>; 16] = [
        modbus_case,
        opcua_case,
        s7_case,
        slmp_case,
        fins_case,
        eip_case,
        ads_case,
        iec104_case,
        bacnet_case,
        snmp_case,
        dnp3_case,
        mtconnect_case,
        mbus_case,
        hostlink_case,
        mewtocol_case,
        http_case,
    ];
    // At once: each run is mostly waiting.
    std::thread::scope(|scope| {
        let runs: Vec<_> = cases
            .iter()
            .map(|c| scope.spawn(|| c().iter().for_each(hostile_server)))
            .collect();
        for (i, run) in runs.into_iter().enumerate() {
            assert!(run.join().is_ok(), "case {i} failed, see above");
        }
    });
}

/// A password and a private key must not leave the process: not in the log, not in the API.
#[test]
fn secrets_never_appear_in_logs_or_the_api() {
    let Some((h_host, _)) = server("HEPTGON_TEST_OPCUA", Some(14840)) else {
        return;
    };
    if !broker_up() {
        return;
    }
    let certs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testenv/simulators/certs");
    assert!(
        certs.join("client.key.pem").exists() || !common::require("HEPTGON_REQUIRE_SIMS"),
        "run testenv/simulators/gen-opcua-certs.sh first"
    );
    if !certs.join("client.key.pem").exists() {
        eprintln!("SKIPPED: no test certificates");
        return;
    }
    let key = std::fs::read_to_string(certs.join("client.key.pem")).unwrap();
    // A line from the middle of the key body: the whole key and any of its lines must stay out.
    let key_line = key.lines().nth(3).unwrap().trim().to_owned();
    assert!(key_line.len() > 20);
    let proxy = Proxy::start((h_host, 14841));
    let case = Case {
        name: "opcua01",
        block: format!(
            "    connector: opcua\n    opcua:\n      endpoint: 'opc.tcp://127.0.0.1:PORT/heptgon'\n      security_policy: basic256sha256\n      security_mode: sign_and_encrypt\n      application_uri: 'urn:heptgon:test-client'\n      client_certificate: {c}/client.pem\n      private_key: {c}/client.key.pem\n      trust_store: {c}/trust\n",
            c = certs.display()
        ),
        points: vec![("ns=2;s=Fixed".into(), "fixed", "float32")],
        server: proxy,
    };
    // The MQTT sink password is a secret too, taken from the environment.
    let extra = "";
    let mut h = Harness::new(&case, extra);
    // Add a password to the JSON sink: the broker accepts anonymous and ignores it.
    let cfg = std::fs::read_to_string(h.dir.join("config.yaml")).unwrap();
    std::fs::write(
        h.dir.join("config.yaml"),
        cfg.replacen(
            "    qos: 1\n    heartbeat_s: 2\n",
            "    qos: 1\n    username: edge\n    password: ${env:HEPTGON_TEST_SECRET}\n    allow_password_without_tls: true\n    heartbeat_s: 2\n",
            1,
        ),
    )
    .unwrap();
    h.start(120);
    let paths = ["fixed"];
    wait_until(
        "a good value over the secure channel",
        Duration::from_secs(60),
        || {
            h.seen()
                .iter()
                .any(|m| m.topic == h.topic(paths[0]) && m.doc["q"] == "good")
        },
    );
    let secret = "s3cr3t-value-for-test-7f3a9c";
    let everything = [
        h.api("/v1/config"),
        h.api("/v1/status"),
        h.api("/v1/connections"),
        h.api("/v1/sinks"),
        h.api("/metrics"),
    ]
    .join("\n");
    assert!(everything.contains("HTTP/1.1 200"), "{everything}");
    let denied = h.api_with("/v1/config", "not-the-token-0123456789");
    assert!(denied.contains("HTTP/1.1 401"), "{denied}");
    // Cut the link to give the daemon something to log about.
    case.server.cut();
    std::thread::sleep(Duration::from_secs(3));
    case.server.restore();
    std::thread::sleep(Duration::from_secs(3));
    h.stop();
    let log = h.log();
    // The audit trail names the actions and never a token.
    for needle in [
        r#""action":"config-view""#,
        r#""action":"auth""#,
        r#""result":"denied""#,
    ] {
        assert!(log.contains(needle), "no audit entry {needle}\n{log}");
    }
    let real_token = std::fs::read_to_string(h.dir.join("token")).unwrap_or_default();
    assert!(
        !log.contains(real_token.trim()),
        "the API token is in the log"
    );
    assert!(
        !log.contains("not-the-token-0123456789"),
        "a wrong token is in the log"
    );
    for (what, text) in [("log", log.as_str()), ("api", everything.as_str())] {
        assert!(!text.contains(secret), "the password is in the {what}");
        assert!(
            !text.contains(&key_line),
            "the private key is in the {what}"
        );
        assert!(
            !text.contains("BEGIN"),
            "key or certificate text is in the {what}"
        );
    }
    assert!(
        everything.contains("HEPTGON_TEST_SECRET"),
        "the config shows the reference"
    );
    h.finish();
}
