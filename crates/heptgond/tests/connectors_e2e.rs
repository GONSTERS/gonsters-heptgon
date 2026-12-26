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
//! `HEPTGON_TEST_S7=host:port`, `HEPTGON_TEST_SLMP=host:port`, plus the broker (`HEPTGON_REQUIRE_BROKER`, `HEPTGON_REQUIRE_SIMS`
//! turn a missing server into a failure).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use heptgon_sink_sparkplug::proto::{Payload, datatype};
use serde_json::Value as Json;

mod common;

use common::{BROKER, Proxy, broker_up, free_port, host, server, unique, wait_until};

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
    let _ = Command::new("timeout")
        .args([
            "20",
            "mosquitto_sub",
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
fn slmp_reaches_both_sinks_and_survives_a_server_outage() {
    let Some(upstream) = server("HEPTGON_TEST_SLMP", None) else {
        return;
    };
    let proxy = Proxy::start(upstream);
    run_connector(&Run {
        name: "slmp01",
        block: "    connector: slmp\n    slmp: { host: 127.0.0.1, port: PORT }\n".into(),
        points: vec![
            (
                "D0".into(),
                expect("real", "float32", datatype::FLOAT, 12.5.into()),
            ),
            (
                "D2".into(),
                expect("int", "int16", datatype::INT16, (-1234).into()),
            ),
            (
                "D8/8".into(),
                expect("name", "string", datatype::STRING, "hello".into()),
            ),
            (
                "X1F".into(),
                expect("in1", "bool", datatype::BOOLEAN, true.into()),
            ),
        ],
        proxy,
    });
}

#[test]
fn fins_reaches_both_sinks_and_survives_a_server_outage() {
    let Some(upstream) = server("HEPTGON_TEST_FINS", None) else {
        return;
    };
    let proxy = Proxy::start(upstream);
    run_connector(&Run {
        name: "fins01",
        block: "    connector: fins\n    fins: { host: 127.0.0.1, port: PORT }\n".into(),
        points: vec![
            (
                "D0".into(),
                expect("real", "float32", datatype::FLOAT, 12.5.into()),
            ),
            (
                "D2".into(),
                expect("int", "int16", datatype::INT16, (-1234).into()),
            ),
            (
                "D8/8".into(),
                expect("name", "string", datatype::STRING, "hello".into()),
            ),
            (
                "CIO0.02".into(),
                expect("in1", "bool", datatype::BOOLEAN, true.into()),
            ),
        ],
        proxy,
    });
}

#[test]
fn eip_reaches_both_sinks_and_survives_a_server_outage() {
    let Some(upstream) = server("HEPTGON_TEST_EIP", None) else {
        return;
    };
    let proxy = Proxy::start(upstream);
    run_connector(&Run {
        name: "eip01",
        block: "    connector: eip\n    eip: { host: 127.0.0.1, port: PORT }\n".into(),
        points: vec![
            (
                "Real".into(),
                expect("real", "float32", datatype::FLOAT, 12.5.into()),
            ),
            (
                "Int".into(),
                expect("int", "int16", datatype::INT16, (-1234).into()),
            ),
            (
                "Name".into(),
                expect("name", "string", datatype::STRING, "hello".into()),
            ),
            (
                "Flag".into(),
                expect("in1", "bool", datatype::BOOLEAN, true.into()),
            ),
        ],
        proxy,
    });
}

#[test]
fn ads_reaches_both_sinks_and_survives_a_server_outage() {
    let Some(upstream) = server("HEPTGON_TEST_ADS", None) else {
        return;
    };
    let proxy = Proxy::start(upstream);
    run_connector(&Run {
        name: "ads01",
        block: "    connector: ads\n    ads: { host: 127.0.0.1, port: PORT, target_net_id: '5.1.2.3.1.1' }\n".into(),
        points: vec![
            (
                "MAIN.Real".into(),
                expect("real", "float32", datatype::FLOAT, 12.5.into()),
            ),
            (
                "MAIN.Int".into(),
                expect("int", "int16", datatype::INT16, (-1234).into()),
            ),
            (
                "MAIN.Name".into(),
                expect("name", "string", datatype::STRING, "hello".into()),
            ),
            (
                "MAIN.Flag".into(),
                expect("in1", "bool", datatype::BOOLEAN, true.into()),
            ),
        ],
        proxy,
    });
}

#[test]
fn iec104_reaches_both_sinks_and_survives_a_server_outage() {
    let Some(upstream) = server("HEPTGON_TEST_IEC104", None) else {
        return;
    };
    let proxy = Proxy::start(upstream);
    run_connector(&Run {
        name: "iec10401",
        block: "    connector: iec104\n    iec104: { host: 127.0.0.1, port: PORT, common_address: 1 }\n".into(),
        points: vec![
            (
                "400".into(),
                expect("real", "float32", datatype::FLOAT, 12.5.into()),
            ),
            (
                "300".into(),
                expect("int", "int16", datatype::INT16, (-1234).into()),
            ),
            (
                "100".into(),
                expect("in1", "bool", datatype::BOOLEAN, true.into()),
            ),
        ],
        proxy,
    });
}

#[test]
fn bacnet_reaches_both_sinks_and_survives_a_server_outage() {
    let Some(upstream) = server("HEPTGON_TEST_BACNET", None) else {
        return;
    };
    let proxy = Proxy::start_udp(upstream);
    run_connector(&Run {
        name: "bacnet01",
        block: "    connector: bacnet\n    bacnet: { host: 127.0.0.1, port: PORT }\n".into(),
        points: vec![
            (
                "analog-input:1".into(),
                expect("real", "float32", datatype::FLOAT, 12.5.into()),
            ),
            (
                "binary-input:1".into(),
                expect("in1", "bool", datatype::BOOLEAN, true.into()),
            ),
        ],
        proxy,
    });
}

#[test]
fn snmp_reaches_both_sinks_and_survives_a_server_outage() {
    let Some(upstream) = server("HEPTGON_TEST_SNMP", None) else {
        return;
    };
    let proxy = Proxy::start_udp(upstream);
    run_connector(&Run {
        name: "snmp01",
        block: "    connector: snmp\n    snmp: { host: 127.0.0.1, port: PORT, username: heptgon, auth_password: '${env:HEPTGON_TEST_SNMP_AUTH}', priv_password: '${env:HEPTGON_TEST_SNMP_PRIV}' }\n".into(),
        points: vec![
            (
                "1.3.6.1.4.1.99999.1.0".into(),
                expect("int", "int32", datatype::INT32, (-1234).into()),
            ),
            (
                "1.3.6.1.4.1.99999.3.0".into(),
                expect("name", "string", datatype::STRING, "hello".into()),
            ),
            (
                "1.3.6.1.4.1.99999.4.0".into(),
                expect("in1", "bool", datatype::BOOLEAN, true.into()),
            ),
        ],
        proxy,
    });
}

#[test]
fn dnp3_reaches_both_sinks_and_survives_a_server_outage() {
    let Some(upstream) = server("HEPTGON_TEST_DNP3", None) else {
        return;
    };
    let proxy = Proxy::start(upstream);
    run_connector(&Run {
        name: "dnp301",
        block: "    connector: dnp3\n    dnp3: { host: 127.0.0.1, port: PORT, outstation_address: 10 }\n".into(),
        points: vec![
            (
                "ai:0".into(),
                expect("int", "int32", datatype::INT32, (-1234).into()),
            ),
            (
                "ai:1".into(),
                expect("temp", "float32", datatype::FLOAT, 21.5.into()),
            ),
            (
                "bi:0".into(),
                expect("in1", "bool", datatype::BOOLEAN, true.into()),
            ),
        ],
        proxy,
    });
}

#[test]
fn mtconnect_reaches_both_sinks_and_survives_a_server_outage() {
    let Some(upstream) = server("HEPTGON_TEST_MTCONNECT", None) else {
        return;
    };
    let proxy = Proxy::start(upstream);
    run_connector(&Run {
        name: "mtconnect01",
        block: "    connector: mtconnect\n    mtconnect: { host: 127.0.0.1, port: PORT }\n".into(),
        points: vec![
            (
                "parts".into(),
                expect("int", "int32", datatype::INT32, 42.into()),
            ),
            (
                "exec".into(),
                expect("state", "string", datatype::STRING, "ACTIVE".into()),
            ),
            (
                "power".into(),
                expect("in1", "bool", datatype::BOOLEAN, true.into()),
            ),
        ],
        proxy,
    });
}

#[test]
fn hostlink_reaches_both_sinks_and_survives_a_server_outage() {
    let Some(upstream) = server("HEPTGON_TEST_HOSTLINK", None) else {
        return;
    };
    let proxy = Proxy::start(upstream);
    run_connector(&Run {
        name: "kv01",
        block: "    connector: hostlink\n    hostlink: { host: 127.0.0.1, port: PORT }\n".into(),
        points: vec![
            (
                "DM0".into(),
                expect("real", "float32", datatype::FLOAT, 12.5.into()),
            ),
            (
                "DM2".into(),
                expect("int", "int16", datatype::INT16, (-1234).into()),
            ),
            (
                "MR102".into(),
                expect("in1", "bool", datatype::BOOLEAN, true.into()),
            ),
        ],
        proxy,
    });
}

#[test]
fn mewtocol_reaches_both_sinks_and_survives_a_server_outage() {
    let Some(upstream) = server("HEPTGON_TEST_MEWTOCOL", None) else {
        return;
    };
    let proxy = Proxy::start(upstream);
    run_connector(&Run {
        name: "fp01",
        block: "    connector: mewtocol\n    mewtocol: { host: 127.0.0.1, port: PORT }\n".into(),
        points: vec![
            (
                "DT0".into(),
                expect("real", "float32", datatype::FLOAT, 12.5.into()),
            ),
            (
                "DT2".into(),
                expect("int", "int16", datatype::INT16, (-1234).into()),
            ),
            (
                "R102".into(),
                expect("in1", "bool", datatype::BOOLEAN, true.into()),
            ),
        ],
        proxy,
    });
}

#[test]
fn mbus_reaches_both_sinks_and_survives_a_server_outage() {
    let Some(upstream) = server("HEPTGON_TEST_MBUS", None) else {
        return;
    };
    let proxy = Proxy::start(upstream);
    run_connector(&Run {
        name: "mbus01",
        block: "    connector: mbus\n    mbus: { host: 127.0.0.1, port: PORT }\n".into(),
        points: vec![
            (
                "1:0".into(),
                expect("int", "int32", datatype::INT32, 12345.into()),
            ),
            (
                "1:1".into(),
                expect("temp", "float32", datatype::FLOAT, 21.5.into()),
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

#[test]
fn http_reaches_both_sinks_and_survives_a_server_outage() {
    let Some(upstream) = server("HEPTGON_TEST_HTTP", None) else {
        return;
    };
    let proxy = Proxy::start(upstream);
    run_connector(&Run {
        name: "web01",
        block: "    connector: http\n    http: { url: 'http://127.0.0.1:PORT/data.json' }\n".into(),
        points: vec![
            (
                "/press/temp".into(),
                expect("real", "float32", datatype::FLOAT, 12.5.into()),
            ),
            (
                "/press/count".into(),
                expect("int", "int16", datatype::INT16, (-1234).into()),
            ),
            (
                "/press/running".into(),
                expect("in1", "bool", datatype::BOOLEAN, true.into()),
            ),
        ],
        proxy,
    });
}

#[test]
fn sparkplug_ingest_reaches_both_sinks_and_survives_a_source_outage() {
    use heptgon_sink_sparkplug::proto::{Metric, metric};

    if !broker_up() {
        return;
    }
    let group = unique("extspb");
    let file = std::env::temp_dir().join(format!("{group}.bin"));
    let stop = Arc::new(AtomicBool::new(false));
    // An edge node that repeats its births and data, so a reader that reconnects learns them again.
    let feeder = {
        let (stop, group, file) = (stop.clone(), group.clone(), file.clone());
        std::thread::spawn(move || {
            let m = |name: &str, code: u32, value: metric::Value| Metric {
                name: Some(name.into()),
                datatype: Some(code),
                value: Some(value),
                ..Metric::default()
            };
            let temp = m("temp", datatype::DOUBLE, metric::Value::DoubleValue(21.5));
            let state = m(
                "state",
                datatype::STRING,
                metric::Value::StringValue("run".into()),
            );
            // -7 as two's complement.
            let n = m("n", datatype::INT32, metric::Value::IntValue(0xFFFF_FFF9));
            let messages = [
                ("NBIRTH/press", vec![temp]),
                ("DBIRTH/press/drive", vec![state.clone(), n.clone()]),
                ("DDATA/press/drive", vec![state, n]),
            ];
            while !stop.load(Ordering::SeqCst) {
                for (seq, (topic, metrics)) in (0..).zip(&messages) {
                    let payload = Payload {
                        seq: Some(seq),
                        metrics: metrics.clone(),
                        ..Payload::default()
                    };
                    std::fs::write(&file, payload.to_bytes()).unwrap();
                    let (kind, rest) = topic.split_once('/').unwrap();
                    let _ = Command::new("mosquitto_pub")
                        .args(["-h", &host(), "-p", &BROKER.to_string(), "-q", "1", "-t"])
                        .arg(format!("spBv1.0/{group}/{kind}/{rest}"))
                        .arg("-f")
                        .arg(&file)
                        .status();
                }
                std::thread::sleep(Duration::from_millis(150));
            }
        })
    };
    let proxy = Proxy::start((host(), BROKER));
    run_connector(&Run {
        name: "spb01",
        block: format!(
            "    connector: sparkplug\n    sparkplug: {{ url: 'mqtt://127.0.0.1:PORT', group_id: {group}, edge_node_id: press }}\n"
        ),
        points: vec![
            (
                "temp".into(),
                expect("temp", "float64", datatype::DOUBLE, 21.5.into()),
            ),
            (
                "drive|state".into(),
                expect("state", "string", datatype::STRING, "run".into()),
            ),
            (
                "drive|n".into(),
                expect("n", "int32", datatype::INT32, (-7).into()),
            ),
        ],
        proxy,
    });
    stop.store(true, Ordering::SeqCst);
    feeder.join().unwrap();
    let _ = std::fs::remove_file(&file);
}
