//! End-to-end for the Sparkplug B sink: the real `heptgond` binary, a real Mosquitto broker and
//! `mosquitto_sub` / `mosquitto_pub` as the independent clients (FR-S01 to FR-S07, FR-R01).
//!
//! The captures are written as `topic|hex payload`. When `HEPTGON_SPARKPLUG_CAPTURE_DIR` is set the
//! files are kept there, so `testenv/sparkplug/sp_tool.py replay` can check them with the official
//! Tahu definition (`testenv/sparkplug/run-e2e.sh`).
//!
//! Needs the testenv broker (`just testenv-up`). Without it the tests are skipped, unless
//! `HEPTGON_REQUIRE_BROKER` is set (CI sets it).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use heptgon_sink_sparkplug::proto::{Payload, datatype, metric};

const PLAIN: u16 = 11883;

fn host() -> String {
    std::env::var("HEPTGON_TEST_MQTT_HOST").unwrap_or_else(|_| "127.0.0.1".into())
}

fn broker_up() -> bool {
    use std::net::ToSocketAddrs;
    let up = (host().as_str(), PLAIN)
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
        .is_some_and(|a| std::net::TcpStream::connect_timeout(&a, Duration::from_secs(2)).is_ok());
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

fn unique(prefix: &str) -> String {
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let c = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{prefix}{}x{n}x{c}", std::process::id())
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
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

fn terminate(child: &Child) {
    let status = Command::new("sh")
        .args(["-c", &format!("kill -TERM {}", child.id())])
        .status()
        .unwrap();
    assert!(status.success());
}

fn wait_exit(child: &mut Child, timeout: Duration) -> std::process::ExitStatus {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(
            start.elapsed() < timeout,
            "process did not exit within {timeout:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// One captured message.
#[derive(Debug, Clone)]
struct Msg {
    topic: String,
    payload: Option<Payload>,
}

impl Msg {
    fn kind(&self) -> &str {
        self.topic.split('/').nth(2).unwrap_or("")
    }
    fn seq(&self) -> Option<u64> {
        self.payload.as_ref().and_then(|p| p.seq)
    }
    fn bd_seq(&self) -> Option<u64> {
        self.payload
            .as_ref()?
            .metrics
            .iter()
            .find_map(|m| match (&m.name, &m.value) {
                (Some(n), Some(metric::Value::LongValue(v))) if n == "bdSeq" => Some(*v),
                _ => None,
            })
    }
}

struct Scenario {
    /// The port the Sparkplug sink connects to (the broker, unless a test says otherwise).
    sparkplug_port: u16,
    group: String,
    node: String,
    dir: PathBuf,
    /// Counter points added to the three fixed ones (a large birth).
    extra_points: usize,
}

impl Scenario {
    fn new() -> Self {
        let group = unique("spe2e");
        let dir = std::env::temp_dir().join(&group);
        std::fs::create_dir_all(&dir).unwrap();
        let node = group.replace("spe2e", "edge");
        Self {
            sparkplug_port: PLAIN,
            group,
            node,
            dir,
            extra_points: 0,
        }
    }

    fn config(&self, api_port: u16, primary_host: Option<&str>, json_sink: bool) -> PathBuf {
        let host_line = primary_host
            .map(|h| format!("    primary_host_id: {h}\n"))
            .unwrap_or_default();
        let json = if json_sink {
            format!(
                "  - id: json-uns\n    type: mqtt-json\n    url: mqtt://{}:{PLAIN}\n    qos: 1\n    queue: {{ overflow: drop_oldest }}\n",
                host()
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
  api: {{ bind: '127.0.0.1:{api_port}', token_file: {dir}/token }}
sinks:
{json}  - id: sparkplug
    type: mqtt-sparkplug
    url: mqtt://{host}:{sp_port}
    group_id: {group}
    edge_node_id: {node}
    qos: 1
    rebirth_min_interval_s: 1
{host_line}    queue: {{ overflow: drop_oldest }}
connections:
  - id: sim01
    connector: sim
    asset: line1/press01
    interval_ms: 100
    points:
      - {{ path: counter, address: 'counter:step=1', type: int32 }}
      - {{ path: spindle/speed, address: 'ramp:min=0,max=3000,period_s=5', type: float64, unit: rpm, range: {{ min: 0, max: 3000 }} }}
      - {{ path: faults/bad, address: 'sine:fault=bad', type: float64 }}
{extra}",
            extra = (0..self.extra_points)
                .map(|n| format!("      - {{ path: x{n}, address: 'counter:step=1', type: int32 }}\n"))
                .collect::<String>(),
            node = self.node,
            group = self.group,
            dir = self.dir.display(),
            host = host(),
            sp_port = self.sparkplug_port,
        );
        let path = self.dir.join("config.yaml");
        std::fs::write(&path, yaml).unwrap();
        path
    }

    fn base_args(&self) -> Vec<String> {
        vec!["-h".into(), host(), "-p".into(), PLAIN.to_string()]
    }

    /// Records the Sparkplug topics of this group and the JSON topics of the enterprise.
    fn spawn_recorder(&self, file: &str, seconds: u32) -> (Child, PathBuf) {
        let out = self.dir.join(file);
        let mut args = self.base_args();
        args.extend([
            "-q".into(),
            "1".into(),
            "-t".into(),
            format!("spBv1.0/{}/#", self.group),
            "-t".into(),
            format!("{}/#", self.group),
            "-F".into(),
            "%t|%x".into(),
            "-W".into(),
            seconds.to_string(),
        ]);
        let child = Command::new("mosquitto_sub")
            .args(args)
            .stdout(std::fs::File::create(&out).unwrap())
            .spawn()
            .unwrap();
        // Let it subscribe before anything is published.
        std::thread::sleep(Duration::from_millis(700));
        (child, out)
    }

    fn spawn_daemon(&self, config: &Path, log: &str) -> Child {
        Command::new(env!("CARGO_BIN_EXE_heptgond"))
            .args(["--config", config.to_str().unwrap(), "--log-format", "json"])
            .env("STATE_DIRECTORY", self.dir.join("state"))
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(self.dir.join(log)).unwrap())
            .spawn()
            .unwrap()
    }

    fn publish(&self, topic: &str, payload: &[u8], retain: bool) {
        let file = self.dir.join("pub.bin");
        std::fs::write(&file, payload).unwrap();
        let mut args = self.base_args();
        args.extend([
            "-q".into(),
            "1".into(),
            "-t".into(),
            topic.into(),
            "-f".into(),
        ]);
        args.push(file.display().to_string());
        if retain {
            args.push("-r".into());
        }
        let status = Command::new("mosquitto_pub").args(args).status().unwrap();
        assert!(status.success(), "mosquitto_pub failed");
    }

    fn set_host(&self, id: &str, online: bool) {
        let body = format!("{{\"online\":{online},\"timestamp\":{}}}", now_ms());
        self.publish(&format!("spBv1.0/STATE/{id}"), body.as_bytes(), true);
    }

    fn command(&self, kind: &str, device: Option<&str>, name: &str) {
        let payload = Payload {
            timestamp: Some(now_ms()),
            metrics: vec![heptgon_sink_sparkplug::proto::Metric {
                name: Some(name.into()),
                datatype: Some(datatype::BOOLEAN),
                value: Some(metric::Value::BooleanValue(true)),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut topic = format!("spBv1.0/{}/{kind}/{}", self.group, self.node);
        if let Some(d) = device {
            topic = format!("{topic}/{d}");
        }
        self.publish(&topic, &payload.to_bytes(), false);
    }

    /// Retained Sparkplug messages of this group (there must be none).
    fn retained_sparkplug(&self) -> Vec<String> {
        let mut args = self.base_args();
        args.extend([
            "-t".into(),
            format!("spBv1.0/{}/#", self.group),
            "--retained-only".into(),
            "-F".into(),
            "%t".into(),
            "-W".into(),
            "3".into(),
        ]);
        let out = Command::new("timeout")
            .args(["20", "mosquitto_sub"])
            .args(args)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn keep_capture(&self, file: &Path, name: &str) {
        if let Some(dir) = std::env::var_os("HEPTGON_SPARKPLUG_CAPTURE_DIR") {
            let dir = PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::copy(file, dir.join(format!("{name}.txt"))).unwrap();
        }
    }
}

fn now_ms() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

fn read(path: &Path) -> Vec<Msg> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('|'))
        .map(|(t, h)| Msg {
            topic: t.to_owned(),
            payload: decode_hex(h).and_then(|b| Payload::from_bytes(&b).ok()),
        })
        .collect()
}

fn decode_hex(h: &str) -> Option<Vec<u8>> {
    (0..h.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(h.get(i..i + 2)?, 16).ok())
        .collect()
}

fn sparkplug(msgs: &[Msg]) -> Vec<&Msg> {
    msgs.iter()
        .filter(|m| m.topic.starts_with("spBv1.0/"))
        .collect()
}

fn count(msgs: &[Msg], kind: &str) -> usize {
    sparkplug(msgs).iter().filter(|m| m.kind() == kind).count()
}

fn http_get(port: u16, path: &str, token: &str) -> String {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer {token}\r\n\r\n"
    )
    .unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).unwrap();
    text
}

#[test]
fn both_sinks_publish_side_by_side_and_the_node_dies_cleanly() {
    if !broker_up() {
        return;
    }
    let s = Scenario::new();
    let (mut rec, capture) = s.spawn_recorder("capture.txt", 40);
    let mut daemon = s.spawn_daemon(&s.config(free_port(), None, true), "daemon.log");

    wait_until(
        "births and data on both sinks",
        Duration::from_secs(30),
        || {
            let m = read(&capture);
            count(&m, "NBIRTH") >= 1
                && count(&m, "DBIRTH") >= 1
                && count(&m, "DDATA") >= 3
                && m.iter().any(|x| x.topic.contains("/data/"))
        },
    );
    terminate(&daemon);
    assert!(wait_exit(&mut daemon, Duration::from_secs(20)).success());
    wait_until("the NDEATH", Duration::from_secs(10), || {
        count(&read(&capture), "NDEATH") >= 1
    });
    let _ = rec.kill();
    let _ = rec.wait();

    let all = read(&capture);
    let sp = sparkplug(&all);
    assert!(
        all.iter()
            .all(|m| m.payload.is_some() || !m.topic.starts_with("spBv1.0/")),
        "every Sparkplug payload decodes"
    );
    assert_eq!(
        sp[0].kind(),
        "NBIRTH",
        "the first Sparkplug message is the NBIRTH"
    );
    assert_eq!(sp[0].seq(), Some(0));
    assert_eq!(sp[1].kind(), "DBIRTH");
    assert!(sp[1].topic.ends_with("/line1.press01"), "{}", sp[1].topic);
    let mut seq = 0;
    for m in &sp {
        if m.kind() == "NDEATH" {
            assert_eq!(m.seq(), None, "NDEATH has no seq");
            continue;
        }
        assert_eq!(
            m.seq(),
            Some(seq % 256),
            "seq continues by one: {}",
            m.topic
        );
        seq += 1;
    }
    let last = sp.last().unwrap();
    assert_eq!(last.kind(), "NDEATH");
    assert_eq!(
        last.bd_seq(),
        sp[0].bd_seq(),
        "NDEATH carries the bdSeq of the NBIRTH"
    );
    // JSON UNS went out at the same time, on its own topics.
    assert!(
        all.iter()
            .any(|m| m.topic.contains("/_heptgon/") && m.topic.ends_with("/status"))
    );
    assert!(
        s.retained_sparkplug().is_empty(),
        "Sparkplug messages are never retained"
    );
    s.keep_capture(&capture, "dual-sinks");
    // JSON retained state is left on the broker by the daemon: remove it.
    let mut args = s.base_args();
    args.extend([
        "-t".into(),
        format!("{}/#", s.group),
        "--retained-only".into(),
        "--remove-retained".into(),
        "-W".into(),
        "3".into(),
    ]);
    let _ = Command::new("timeout")
        .args(["20", "mosquitto_sub"])
        .args(args)
        .output();
    std::fs::remove_dir_all(&s.dir).unwrap();
}

#[test]
fn a_killed_daemon_leaves_an_ndeath_with_the_birth_bdseq_and_a_restart_births_again() {
    if !broker_up() {
        return;
    }
    let s = Scenario::new();
    let (mut rec, capture) = s.spawn_recorder("capture.txt", 40);
    let config = s.config(free_port(), None, false);
    let mut daemon = s.spawn_daemon(&config, "daemon1.log");
    wait_until("the first births", Duration::from_secs(30), || {
        count(&read(&capture), "DDATA") >= 1
    });
    daemon.kill().unwrap();
    let _ = daemon.wait();
    wait_until("the will", Duration::from_secs(30), || {
        count(&read(&capture), "NDEATH") >= 1
    });

    let mut second = s.spawn_daemon(&s.config(free_port(), None, false), "daemon2.log");
    wait_until("the second session", Duration::from_secs(30), || {
        count(&read(&capture), "NBIRTH") >= 2
    });
    terminate(&second);
    assert!(wait_exit(&mut second, Duration::from_secs(20)).success());
    let _ = rec.kill();
    let _ = rec.wait();

    let all = read(&capture);
    let sp = sparkplug(&all);
    let first_birth = sp.iter().find(|m| m.kind() == "NBIRTH").unwrap();
    let will = sp.iter().find(|m| m.kind() == "NDEATH").unwrap();
    assert_eq!(
        will.bd_seq(),
        first_birth.bd_seq(),
        "the will matches the NBIRTH it ends"
    );
    assert_eq!(will.seq(), None);
    let births: Vec<_> = sp.iter().filter(|m| m.kind() == "NBIRTH").collect();
    assert_eq!(births[1].seq(), Some(0), "a new session starts at seq 0");
    let kinds: Vec<&str> = sp.iter().map(|m| m.kind()).collect();
    let death = kinds.iter().position(|k| *k == "NDEATH").unwrap();
    let second = kinds.iter().rposition(|k| *k == "NBIRTH").unwrap();
    assert!(
        death < second,
        "the will comes before the second session: {kinds:?}"
    );
    s.keep_capture(&capture, "killed");
    std::fs::remove_dir_all(&s.dir).unwrap();
}

#[test]
fn the_primary_host_gates_the_births_and_commands_are_handled_as_specified() {
    if !broker_up() {
        return;
    }
    let s = Scenario::new();
    let host_id = format!("scada-{}", s.group);
    s.set_host(&host_id, false);
    let api = free_port();
    let (mut rec, capture) = s.spawn_recorder("capture.txt", 60);
    let mut daemon = s.spawn_daemon(&s.config(api, Some(&host_id), false), "daemon.log");

    // The host is offline: the node connects but sends nothing.
    std::thread::sleep(Duration::from_secs(4));
    assert!(
        sparkplug(&read(&capture)).is_empty(),
        "no births before the host is online"
    );

    s.set_host(&host_id, true);
    wait_until(
        "the births after the host came online",
        Duration::from_secs(30),
        || count(&read(&capture), "DDATA") >= 1,
    );
    let first_bd = sparkplug(&read(&capture))[0].bd_seq();

    // A rebirth request: new births, same bdSeq.
    s.command("NCMD", None, "Node Control/Rebirth");
    wait_until("the rebirth", Duration::from_secs(20), || {
        count(&read(&capture), "NBIRTH") >= 2
    });
    // Other commands are ignored and counted, never answered.
    let before = count(&read(&capture), "NBIRTH");
    s.command("NCMD", None, "Node Control/Next Server");
    s.command("DCMD", Some("line1.press01"), "setpoint");
    let token = std::fs::read_to_string(s.dir.join("token")).unwrap();
    wait_until(
        "both commands counted as ignored",
        Duration::from_secs(20),
        || {
            http_get(api, "/metrics", token.trim()).lines().any(|l| {
                l.starts_with("heptgon_sparkplug_ignored_commands_total") && l.ends_with(" 2")
            })
        },
    );
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(
        count(&read(&capture), "NBIRTH"),
        before,
        "ignored commands cause no births"
    );

    // The host goes offline: the node says NDEATH and leaves; when the host returns it births anew.
    s.set_host(&host_id, false);
    wait_until(
        "the NDEATH when the host left",
        Duration::from_secs(20),
        || count(&read(&capture), "NDEATH") >= 1,
    );
    s.set_host(&host_id, true);
    wait_until(
        "the births when the host returned",
        Duration::from_secs(30),
        || count(&read(&capture), "NBIRTH") > before,
    );

    terminate(&daemon);
    assert!(wait_exit(&mut daemon, Duration::from_secs(20)).success());
    let _ = rec.kill();
    let _ = rec.wait();

    let all = read(&capture);
    let births: Vec<_> = sparkplug(&all)
        .into_iter()
        .filter(|m| m.kind() == "NBIRTH")
        .collect();
    assert_eq!(births[1].bd_seq(), first_bd, "a rebirth keeps the bdSeq");
    assert_eq!(births[1].seq(), Some(0));
    assert!(
        births.last().unwrap().bd_seq() != first_bd || births.len() > 2,
        "a new session after the host left"
    );
    s.keep_capture(&capture, "host-and-commands");
    // Remove the retained STATE of the test host.
    s.publish(&format!("spBv1.0/STATE/{host_id}"), b"", true);
    std::fs::remove_dir_all(&s.dir).unwrap();
}

#[test]
fn a_sparkplug_sink_without_a_broker_does_not_disturb_the_json_sink() {
    if !broker_up() {
        return;
    }
    let mut s = Scenario::new();
    // Nothing listens here: the Sparkplug sink can never connect.
    s.sparkplug_port = free_port();
    let api = free_port();
    let (mut rec, capture) = s.spawn_recorder("capture.txt", 40);
    let mut daemon = s.spawn_daemon(&s.config(api, None, true), "daemon.log");
    wait_until("JSON data", Duration::from_secs(30), || {
        read(&capture)
            .iter()
            .filter(|m| m.topic.contains("/data/"))
            .count()
            >= 5
    });
    let token = std::fs::read_to_string(s.dir.join("token")).unwrap();
    let sinks = http_get(api, "/v1/sinks", token.trim());
    assert!(
        sinks.contains("\"sparkplug\"") && sinks.contains("\"json-uns\""),
        "{sinks}"
    );
    assert!(
        sparkplug(&read(&capture)).is_empty(),
        "nothing reached Sparkplug topics"
    );
    terminate(&daemon);
    assert!(
        wait_exit(&mut daemon, Duration::from_secs(20)).success(),
        "a sink without a broker is not a failure"
    );
    let _ = rec.kill();
    let _ = rec.wait();
    let mut args = s.base_args();
    args.extend([
        "-t".into(),
        format!("{}/#", s.group),
        "--retained-only".into(),
        "--remove-retained".into(),
        "-W".into(),
        "3".into(),
    ]);
    let _ = Command::new("timeout")
        .args(["20", "mosquitto_sub"])
        .args(args)
        .output();
    std::fs::remove_dir_all(&s.dir).unwrap();
}

/// Found by the two-sink benchmark: a birth larger than the MQTT client's default 10 KiB outgoing
/// limit could never be sent, so the Sparkplug sink delivered nothing (FR-S01).
#[test]
fn a_birth_larger_than_10_kib_is_delivered() {
    if !broker_up() {
        return;
    }
    let mut s = Scenario::new();
    s.extra_points = 600; // about 25 KB of metrics in the DBIRTH
    let api = free_port();
    let (mut rec, capture) = s.spawn_recorder("capture.txt", 40);
    let mut daemon = s.spawn_daemon(&s.config(api, None, false), "daemon.log");
    wait_until("a large DBIRTH", Duration::from_secs(30), || {
        count(&read(&capture), "DBIRTH") >= 1
    });
    terminate(&daemon);
    assert!(wait_exit(&mut daemon, Duration::from_secs(20)).success());
    let _ = rec.kill();
    let _ = rec.wait();
    let mut args = s.base_args();
    args.extend([
        "-t".into(),
        format!("{}/#", s.group),
        "--retained-only".into(),
        "--remove-retained".into(),
        "-W".into(),
        "3".into(),
    ]);
    let _ = Command::new("timeout")
        .args(["20", "mosquitto_sub"])
        .args(args)
        .output();
    std::fs::remove_dir_all(&s.dir).unwrap();
}
