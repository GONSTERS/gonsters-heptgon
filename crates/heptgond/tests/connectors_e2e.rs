//! End-to-end for the real connectors (Phase 3 plan section 6.4): the real `heptgond` binary reads
//! a test server and publishes through **both** sinks to a real Mosquitto broker, and independent
//! clients (`mosquitto_sub`) record what arrives. For each connector:
//!
//! * the points reach the JSON UNS with the right value, `good` quality and a timestamp, and the
//!   Sparkplug B DBIRTH names them with the right datatype;
//! * when the server goes away the points turn `bad`, and when it is back they are `good` again.
//!
//! The servers are the test servers of `testenv/` (Modbus: pymodbus, OPC UA: asyncua, S7: Snap7) or
//! the broker itself (MQTT ingest). A small TCP proxy sits between the daemon and the server so
//! the test can cut and restore the connection. A pass says Heptgond works with these test
//! servers, not with any real device.
//!
//! Environment: `HEPTGON_TEST_MODBUS=host:port`, `HEPTGON_TEST_OPCUA=host` (ports 14840), and
//! `HEPTGON_TEST_S7=host:port`, plus the broker (`HEPTGON_REQUIRE_BROKER`, `HEPTGON_REQUIRE_SIMS`
//! turn a missing server into a failure).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use heptgon_sink_sparkplug::proto::{Payload, datatype};
use serde_json::Value as Json;

const BROKER: u16 = 11883;

fn host() -> String {
    std::env::var("HEPTGON_TEST_MQTT_HOST").unwrap_or_else(|_| "127.0.0.1".into())
}

fn require(var: &str) -> bool {
    std::env::var_os(var).is_some()
}

fn broker_up() -> bool {
    let up = (host().as_str(), BROKER)
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
        .is_some_and(|a| TcpStream::connect_timeout(&a, Duration::from_secs(2)).is_ok());
    if !up {
        assert!(
            !require("HEPTGON_REQUIRE_BROKER"),
            "broker not reachable on {}:{BROKER} and HEPTGON_REQUIRE_BROKER is set",
            host()
        );
        eprintln!("SKIPPED: no broker (run: just testenv-up)");
    }
    up
}

/// `host:port` of a test server from the environment, or `None` (skip) when it is not set.
fn server(var: &str, default_port: Option<u16>) -> Option<(String, u16)> {
    match std::env::var(var) {
        Ok(v) => match v.rsplit_once(':') {
            Some((h, p)) => Some((h.to_owned(), p.parse().unwrap())),
            None => Some((v, default_port.unwrap())),
        },
        Err(_) => {
            assert!(
                !require("HEPTGON_REQUIRE_SIMS"),
                "HEPTGON_REQUIRE_SIMS is set but {var} is not"
            );
            eprintln!("SKIPPED: {var} is not set");
            None
        }
    }
}

fn unique(prefix: &str) -> String {
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let c = COUNTER.fetch_add(1, Ordering::Relaxed);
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

/// A TCP proxy the test can cut and restore, so the "server" can go away without touching it.
struct Proxy {
    port: u16,
    upstream: (String, u16),
    stop: Arc<AtomicBool>,
    running: Mutex<bool>,
}

impl Proxy {
    fn start(upstream: (String, u16)) -> Arc<Self> {
        let p = Arc::new(Self {
            port: free_port(),
            upstream,
            stop: Arc::new(AtomicBool::new(false)),
            running: Mutex::new(false),
        });
        p.restore();
        p
    }

    fn restore(self: &Arc<Self>) {
        let mut running = self.running.lock().unwrap();
        if *running {
            return;
        }
        self.stop.store(false, Ordering::SeqCst);
        let listener = loop {
            match TcpListener::bind(("127.0.0.1", self.port)) {
                Ok(l) => break l,
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        listener.set_nonblocking(true).unwrap();
        *running = true;
        let (stop, upstream) = (self.stop.clone(), self.upstream.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((down, _)) => {
                        let Ok(up) = TcpStream::connect((upstream.0.as_str(), upstream.1)) else {
                            continue;
                        };
                        for (a, b) in [
                            (down.try_clone().unwrap(), up.try_clone().unwrap()),
                            (up, down),
                        ] {
                            let stop = stop.clone();
                            std::thread::spawn(move || pipe(a, b, &stop));
                        }
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        });
    }

    fn cut(&self) {
        self.stop.store(true, Ordering::SeqCst);
        *self.running.lock().unwrap() = false;
        // The accept loop notices within 20 ms, the pipes within their read timeout.
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn pipe(mut from: TcpStream, mut to: TcpStream, stop: &AtomicBool) {
    from.set_read_timeout(Some(Duration::from_millis(100))).ok();
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::SeqCst) {
        match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if to.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }
    let _ = from.shutdown(std::net::Shutdown::Both);
    let _ = to.shutdown(std::net::Shutdown::Both);
}

/// What a point must show.
struct Expect {
    path: &'static str,
    /// The `type` of the config and the Sparkplug datatype.
    ty: &'static str,
    datatype: u32,
    value: Json,
}

fn expect(path: &'static str, ty: &'static str, datatype: u32, value: Json) -> Expect {
    Expect {
        path,
        ty,
        datatype,
        value,
    }
}

struct Run {
    name: &'static str,
    /// The connection block (without `points`), with `PORT` standing for the proxy port.
    block: String,
    points: Vec<(String, Expect)>,
    proxy: Arc<Proxy>,
}

struct Capture {
    json: Vec<(String, Json)>,
    sparkplug: Vec<(String, Payload)>,
}

fn decode_hex(h: &str) -> Option<Vec<u8>> {
    (0..h.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(h.get(i..i + 2)?, 16).ok())
        .collect()
}

fn read_capture(path: &Path, group: &str) -> Capture {
    let mut c = Capture {
        json: Vec::new(),
        sparkplug: Vec::new(),
    };
    for line in std::fs::read_to_string(path).unwrap_or_default().lines() {
        let Some((topic, hex)) = line.split_once('|') else {
            continue;
        };
        let Some(bytes) = decode_hex(hex) else {
            continue;
        };
        if topic.starts_with(&format!("spBv1.0/{group}/")) {
            if let Ok(p) = Payload::from_bytes(&bytes) {
                c.sparkplug.push((topic.to_owned(), p));
            }
        } else if let Ok(j) = serde_json::from_slice(&bytes) {
            c.json.push((topic.to_owned(), j));
        }
    }
    c
}

fn values_match(got: &Json, want: &Json) -> bool {
    match (got.as_f64(), want.as_f64()) {
        (Some(a), Some(b)) => (a - b).abs() < 1e-6,
        _ => got == want,
    }
}

fn run_connector(r: &Run) {
    if !broker_up() {
        return;
    }
    let group = unique("c3e2e");
    let node = group.replace("c3e2e", "edge");
    let dir = std::env::temp_dir().join(&group);
    std::fs::create_dir_all(&dir).unwrap();
    let points_yaml: String = r
        .points
        .iter()
        .map(|(address, e)| {
            format!(
                "      - {{ path: {}, address: '{address}', type: {} }}\n",
                e.path, e.ty
            )
        })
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
    url: mqtt://{host}:{BROKER}
    qos: 1
    queue: {{ overflow: drop_oldest }}
  - id: sparkplug
    type: mqtt-sparkplug
    url: mqtt://{host}:{BROKER}
    group_id: {group}
    edge_node_id: {node}
    qos: 1
    queue: {{ overflow: drop_oldest }}
connections:
  - id: {name}
    asset: line1/{name}
    interval_ms: 200
    timeout_ms: 1000
{block}    points:
{points_yaml}",
        api = free_port(),
        dir = dir.display(),
        host = host(),
        name = r.name,
        block = r.block.replace("PORT", &r.proxy.port.to_string()),
    );
    let config = dir.join("config.yaml");
    std::fs::write(&config, yaml).unwrap();

    let capture = dir.join("capture.txt");
    let mut recorder = Command::new("mosquitto_sub")
        .args([
            "-h",
            &host(),
            "-p",
            &BROKER.to_string(),
            "-q",
            "1",
            "-t",
            &format!("spBv1.0/{group}/#"),
            "-t",
            &format!("{group}/#"),
            "-F",
            "%t|%x",
            "-W",
            "60",
        ])
        .stdout(std::fs::File::create(&capture).unwrap())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(800));
    let log = dir.join("daemon.log");
    let mut daemon = Command::new(env!("CARGO_BIN_EXE_heptgond"))
        .args(["--config", config.to_str().unwrap(), "--log-format", "json"])
        .env("STATE_DIRECTORY", dir.join("state"))
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();

    let topic = |path: &str| format!("{group}/demo/line1/{}/data/{path}", r.name);
    let latest = |path: &str, c: &Capture| {
        c.json
            .iter()
            .rev()
            .find(|(t, _)| *t == topic(path))
            .map(|(_, j)| j.clone())
    };
    let daemon_log = || std::fs::read_to_string(&log).unwrap_or_default();

    // 1. Every point is good with the scripted value.
    wait_until(
        &format!("{}: every point good with its value", r.name),
        Duration::from_secs(40),
        || {
            let c = read_capture(&capture, &group);
            r.points.iter().all(|(_, e)| {
                latest(e.path, &c).is_some_and(|j| {
                    j["q"] == "good" && values_match(&j["v"], &e.value) && j["ts"].is_string()
                })
            })
        },
    );

    // 2. The Sparkplug DBIRTH names every point with the right datatype.
    wait_until(
        &format!("{}: DBIRTH", r.name),
        Duration::from_secs(20),
        || {
            read_capture(&capture, &group)
                .sparkplug
                .iter()
                .any(|(t, _)| t.contains("/DBIRTH/"))
        },
    );
    let c = read_capture(&capture, &group);
    let (_, birth) = c
        .sparkplug
        .iter()
        .find(|(t, _)| t.contains("/DBIRTH/"))
        .unwrap();
    for (_, e) in &r.points {
        let m = birth
            .metrics
            .iter()
            .find(|m| m.name.as_deref() == Some(e.path))
            .unwrap_or_else(|| unreachable!("DBIRTH has no metric {}", e.path));
        assert_eq!(m.datatype, Some(e.datatype), "{}", e.path);
    }

    // 3. The server goes away: the points turn bad. It comes back: they are good again.
    let before = read_capture(&capture, &group).json.len();
    r.proxy.cut();
    wait_until(
        &format!("{}: bad while the server is away", r.name),
        Duration::from_secs(40),
        || {
            let c = read_capture(&capture, &group);
            r.points.iter().all(|(_, e)| {
                c.json[before..]
                    .iter()
                    .any(|(t, j)| *t == topic(e.path) && j["q"] == "bad" && j["v"].is_null())
            })
        },
    );
    let mid = read_capture(&capture, &group).json.len();
    r.proxy.restore();
    wait_until(
        &format!("{}: good again after the server is back", r.name),
        Duration::from_secs(60),
        || {
            let c = read_capture(&capture, &group);
            r.points.iter().all(|(_, e)| {
                c.json[mid..].iter().any(|(t, j)| {
                    *t == topic(e.path) && j["q"] == "good" && values_match(&j["v"], &e.value)
                })
            })
        },
    );

    // 4. A clean stop.
    let pid = daemon.id();
    Command::new("sh")
        .args(["-c", &format!("kill -TERM {pid}")])
        .status()
        .unwrap();
    let start = Instant::now();
    let status = loop {
        if let Some(s) = daemon.try_wait().unwrap() {
            break s;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "daemon did not stop"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "exit {status:?}\n{}", daemon_log());
    let _ = recorder.kill();
    let _ = recorder.wait();
    // The log must not hold the host names or ports of secrets; there are none here, but it must
    // not carry a panic either.
    assert!(!daemon_log().contains("panicked"), "{}", daemon_log());
    cleanup(&dir, &group);
}

fn cleanup(dir: &PathBuf, group: &str) {
    let _ = std::fs::remove_dir_all(dir);
    // Nothing is retained for Sparkplug; the JSON status topics are retained: remove them.
    let _ = Command::new("mosquitto_sub")
        .args([
            "-h",
            &host(),
            "-p",
            &BROKER.to_string(),
            "-t",
            &format!("{group}/#"),
            "--retained-only",
            "--remove-retained",
            "-W",
            "3",
        ])
        .output();
}

#[test]
fn modbus_tcp_reaches_both_sinks_and_survives_a_server_outage() {
    let Some(upstream) = server("HEPTGON_TEST_MODBUS", None) else {
        return;
    };
    let proxy = Proxy::start(upstream);
    run_connector(&Run {
        name: "modbus01",
        block: "    connector: modbus\n    modbus: { transport: tcp, host: 127.0.0.1, port: PORT, unit_id: 1, byte_order: big, word_order: big, address_base: 0 }\n".into(),
        points: vec![
            ("hr:100".into(), expect("f32", "float32", datatype::FLOAT, 24.0.into())),
            ("hr:102".into(), expect("i32", "int32", datatype::INT32, (-1).into())),
            ("hr:200".into(), expect("u32", "uint32", datatype::UINT32, 0x1234_5678u32.into())),
            ("co:0".into(), expect("coil", "bool", datatype::BOOLEAN, true.into())),
        ],
        proxy,
    });
}

#[test]
fn opcua_reaches_both_sinks_and_survives_a_server_outage() {
    let Some((h, _)) = server("HEPTGON_TEST_OPCUA", Some(14840)) else {
        return;
    };
    let proxy = Proxy::start((h, 14840));
    run_connector(&Run {
        name: "opcua01",
        block:
            "    connector: opcua\n    opcua: { endpoint: 'opc.tcp://127.0.0.1:PORT/heptgon' }\n"
                .into(),
        points: vec![
            (
                "ns=2;s=Fixed".into(),
                expect("fixed", "float32", datatype::FLOAT, 3.5.into()),
            ),
            (
                "ns=2;s=Name".into(),
                expect("name", "string", datatype::STRING, "heptgon".into()),
            ),
            (
                "ns=2;s=Flag".into(),
                expect("flag", "bool", datatype::BOOLEAN, true.into()),
            ),
        ],
        proxy,
    });
}

#[test]
fn s7_reaches_both_sinks_and_survives_a_server_outage() {
    let Some(upstream) = server("HEPTGON_TEST_S7", None) else {
        return;
    };
    let proxy = Proxy::start(upstream);
    run_connector(&Run {
        name: "s701",
        block: "    connector: s7\n    s7: { host: 127.0.0.1, port: PORT, rack: 0, slot: 1 }\n"
            .into(),
        points: vec![
            (
                "DB1.DBD0".into(),
                expect("real", "float32", datatype::FLOAT, 12.5.into()),
            ),
            (
                "DB1.DBW4".into(),
                expect("int", "int16", datatype::INT16, (-1234).into()),
            ),
            (
                "MW0".into(),
                expect("mw0", "int16", datatype::INT16, 77.into()),
            ),
            (
                "I0.1".into(),
                expect("in1", "bool", datatype::BOOLEAN, true.into()),
            ),
        ],
        proxy,
    });
}

#[test]
fn mqtt_ingest_reaches_both_sinks_and_survives_a_source_outage() {
    if !broker_up() {
        return;
    }
    let topic = unique("ext/src");
    // A publisher feeds the "source" broker (the same Mosquitto) through the proxy's upstream.
    let stop = Arc::new(AtomicBool::new(false));
    let feeder = {
        let (stop, topic) = (stop.clone(), topic.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let _ = Command::new("mosquitto_pub")
                    .args([
                        "-h",
                        &host(),
                        "-p",
                        &BROKER.to_string(),
                        "-t",
                        &topic,
                        "-m",
                        r#"{"t":21.5,"s":"run","n":7}"#,
                    ])
                    .status();
                std::thread::sleep(Duration::from_millis(150));
            }
        })
    };
    let proxy = Proxy::start((host(), BROKER));
    run_connector(&Run {
        name: "mqtt01",
        block: "    connector: mqtt\n    mqtt: { url: 'mqtt://127.0.0.1:PORT' }\n".into(),
        points: vec![
            (
                format!("{topic}|/t"),
                expect("temp", "float64", datatype::DOUBLE, 21.5.into()),
            ),
            (
                format!("{topic}|/s"),
                expect("state", "string", datatype::STRING, "run".into()),
            ),
            (
                format!("{topic}|/n"),
                expect("n", "int32", datatype::INT32, 7.into()),
            ),
        ],
        proxy,
    });
    stop.store(true, Ordering::SeqCst);
    feeder.join().unwrap();
}
