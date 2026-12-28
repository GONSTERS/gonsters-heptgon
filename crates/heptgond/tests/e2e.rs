//! End-to-end: the real `heptgond` binary, a real Mosquitto broker, and an independent C client
//! (`mosquitto_sub`) that records what is published. Runs MQTT 3.1.1 and 5, plain and TLS.
//!
//! Needs the testenv broker (`just testenv-up`; plain 11883, TLS 18883). Without a broker the
//! tests are skipped, unless `HEPTGON_REQUIRE_BROKER` is set (CI sets it).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value as Json;

const PLAIN: u16 = 11883;
const TLS: u16 = 18883;

fn host() -> String {
    std::env::var("HEPTGON_TEST_MQTT_HOST").unwrap_or_else(|_| "127.0.0.1".into())
}

fn ca_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testenv/compose/certs/ca.crt")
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Version {
    V311,
    V5,
}

struct Scenario {
    enterprise: String,
    node: String,
    dir: PathBuf,
    version: Version,
    tls: bool,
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
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

impl Scenario {
    fn new(version: Version, tls: bool) -> Self {
        let enterprise = unique("e2e");
        let dir = std::env::temp_dir().join(&enterprise);
        std::fs::create_dir_all(&dir).unwrap();
        // The MQTT client id contains the node id, so every scenario needs its own: parallel
        // tests would otherwise evict each other from the broker.
        let node = enterprise.replace("e2e", "edge");
        Self {
            enterprise,
            node,
            dir,
            version,
            tls,
        }
    }

    fn port(&self) -> u16 {
        if self.tls { TLS } else { PLAIN }
    }

    fn config(&self, api_port: u16) -> PathBuf {
        let (scheme, ca) = if self.tls {
            ("mqtts", format!("    ca_file: {}\n", ca_path().display()))
        } else {
            ("mqtt", String::new())
        };
        let version = if self.version == Version::V5 {
            "'5'"
        } else {
            "'3.1.1'"
        };
        let yaml = format!(
            "\
node:
  id: {node}
  enterprise: {ent}
  site: demo
  hierarchy: [line, asset]
  api: {{ bind: '127.0.0.1:{api_port}', token_file: {dir}/token }}
sinks:
  - id: json-uns
    type: mqtt-json
    url: {scheme}://{host}:{port}
    mqtt_version: {version}
    qos: 1
    heartbeat_s: 2
    queue: {{ overflow: drop_oldest }}
{ca}connections:
  - id: sim01
    connector: sim
    asset: line1/press01
    interval_ms: 100
    points:
      - {{ path: counter, address: 'counter:step=1', type: int32 }}
      - {{ path: spindle/speed, address: 'ramp:min=0,max=3000,period_s=5', type: float64, unit: rpm, description: Spindle speed, range: {{ min: 0, max: 3000 }} }}
      - {{ path: faults/bad, address: 'sine:fault=bad', type: float64 }}
      - {{ path: faults/nan, address: 'sine:fault=nan', type: float64 }}
      - {{ path: derived/half, type: float64, expression: 'counter / 2' }}
      - {{ path: derived/peak, type: float64, aggregate: {{ of: spindle/speed, function: max, window_s: 1 }} }}
  - id: file01
    connector: file
    asset: line1/logger01
    interval_ms: 200
    file: {{ name: values.csv }}
    points:
      - {{ path: temp, address: 'temp', type: float64 }}
",
            ent = self.enterprise,
            node = self.node,
            dir = self.dir.display(),
            host = host(),
            port = self.port(),
        );
        std::fs::write(self.dir.join("values.csv"), "temp\n21.5\n").unwrap();
        let path = self.dir.join("config.yaml");
        std::fs::write(&path, yaml).unwrap();
        path
    }

    fn sub_args(&self) -> Vec<String> {
        let mut a = vec![
            "-h".into(),
            host(),
            "-p".into(),
            self.port().to_string(),
            "-V".into(),
            if self.version == Version::V5 {
                "mqttv5"
            } else {
                "mqttv311"
            }
            .into(),
            "-q".into(),
            "1".into(),
            "-t".into(),
            format!("{}/#", self.enterprise),
            "-F".into(),
            "%t|%p".into(),
        ];
        if self.tls {
            a.extend(["--cafile".into(), ca_path().display().to_string()]);
        }
        a
    }

    /// Records everything under the enterprise until `-W` seconds have passed.
    fn spawn_recorder(&self, seconds: u32) -> (Child, PathBuf) {
        let out = self.dir.join("capture.txt");
        let file = std::fs::File::create(&out).unwrap();
        let mut args = self.sub_args();
        args.extend(["-W".into(), seconds.to_string()]);
        let child = Command::new("mosquitto_sub")
            .args(args)
            .stdout(file)
            .spawn()
            .unwrap();
        (child, out)
    }

    fn spawn_daemon(&self, config: &Path) -> Child {
        let log = std::fs::File::create(self.dir.join("daemon.log")).unwrap();
        Command::new(env!("CARGO_BIN_EXE_heptgond"))
            .args(["--config", config.to_str().unwrap(), "--log-format", "json"])
            .env("STATE_DIRECTORY", self.dir.join("state"))
            .env("HEPTGON_INGEST_DIR", &self.dir)
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap()
    }

    /// The retained messages currently on the broker for this enterprise.
    fn retained(&self) -> Vec<(String, String)> {
        let mut args = self.sub_args();
        args.extend(["--retained-only".into(), "-W".into(), "6".into()]);
        let out = Command::new("timeout")
            .args(["20", "mosquitto_sub"])
            .args(args)
            .output()
            .unwrap();
        parse(&String::from_utf8_lossy(&out.stdout))
    }

    fn clean_retained(&self) {
        let mut args = self.sub_args();
        args.extend([
            "--retained-only".into(),
            "--remove-retained".into(),
            "-W".into(),
            "6".into(),
        ]);
        let _ = Command::new("timeout")
            .args(["20", "mosquitto_sub"])
            .args(args)
            .output();
    }
}

fn parse(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| l.split_once('|'))
        .map(|(t, p)| (t.to_owned(), p.to_owned()))
        .collect()
}

fn read_capture(path: &Path) -> Vec<(String, String)> {
    parse(&std::fs::read_to_string(path).unwrap_or_default())
}

fn wait_until(what: &str, timeout: Duration, mut cond: impl FnMut() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(start.elapsed() < timeout, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn terminate(child: &Child) {
    // `kill` is a shell builtin on minimal images, so go through `sh`.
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

fn schema_for(topic: &str) -> &'static str {
    if topic.contains("/connections/") {
        "connection-status"
    } else if topic.contains("/_heptgon/") {
        "node-status"
    } else if topic.contains("/data/") {
        "data"
    } else if topic.contains("/meta/") {
        "meta"
    } else if topic.ends_with("/event/alarm") {
        "alarm-event"
    } else {
        "event"
    }
}

fn validate(topic: &str, payload: &str) {
    let name = schema_for(topic);
    let path = format!(
        "{}/../../schemas/json-uns/v1/{name}.schema.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let schema: Json = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let doc: Json =
        serde_json::from_str(payload).unwrap_or_else(|e| unreachable!("not JSON ({e}): {payload}"));
    let validator = jsonschema::validator_for(&schema).unwrap();
    let errors: Vec<String> = validator.iter_errors(&doc).map(|e| e.to_string()).collect();
    assert!(errors.is_empty(), "{topic} ({name}): {errors:?}\n{payload}");
}

fn json(payload: &str) -> Json {
    serde_json::from_str(payload).unwrap()
}

fn daemon_log(s: &Scenario) -> String {
    std::fs::read_to_string(s.dir.join("daemon.log")).unwrap_or_default()
}

const POINTS: [&str; 6] = [
    "counter",
    "spindle/speed",
    "faults/bad",
    "faults/nan",
    "derived/half",
    "derived/peak",
];

async fn graceful_run(version: Version, tls: bool) {
    if !broker_up() {
        return;
    }
    let s = Scenario::new(version, tls);
    let config = s.config(free_port());
    let (mut recorder, capture) = s.spawn_recorder(40);
    std::thread::sleep(Duration::from_millis(1500));
    let mut daemon = s.spawn_daemon(&config);

    let ent = s.enterprise.clone();
    wait_until("6 samples per point", Duration::from_secs(30), || {
        let msgs = read_capture(&capture);
        POINTS.iter().all(|p| {
            let topic = format!("{ent}/demo/line1/press01/data/{p}");
            msgs.iter().filter(|(t, _)| *t == topic).count() >= 6
        })
    });
    terminate(&daemon);
    let status = wait_exit(&mut daemon, Duration::from_secs(15));
    assert!(status.success(), "exit {status:?}\n{}", daemon_log(&s));
    std::thread::sleep(Duration::from_millis(500));
    let _ = recorder.kill();
    let _ = recorder.wait();

    let msgs = read_capture(&capture);
    assert!(!msgs.is_empty(), "nothing captured\n{}", daemon_log(&s));

    // 1. Every message validates against its JSON Schema.
    msgs.iter().for_each(|(t, p)| validate(t, p));

    // 2. Data topics follow the hierarchy.
    let prefix = format!("{}/demo/line1/press01/", s.enterprise);
    for (t, _) in msgs.iter().filter(|(t, _)| t.contains("/data/")) {
        let logger = format!("{}/demo/line1/logger01/data/", s.enterprise);
        assert!(
            t.starts_with(&format!("{prefix}data/")) || t.starts_with(&logger),
            "{t}"
        );
    }

    // 3. Meta arrives before the first data message of each point.
    for p in POINTS {
        let meta = msgs
            .iter()
            .position(|(t, _)| *t == format!("{prefix}meta/{p}"))
            .unwrap_or(usize::MAX);
        let data = msgs
            .iter()
            .position(|(t, _)| *t == format!("{prefix}data/{p}"))
            .unwrap();
        assert!(
            meta < data,
            "meta for {p} must come first (meta at {meta}, data at {data})"
        );
    }

    // 4. Within one epoch, seq increases by exactly one per point.
    let node_status: Vec<Json> = msgs
        .iter()
        .filter(|(t, _)| t.ends_with(&format!("/_heptgon/{}/status", s.node)))
        .map(|(_, p)| json(p))
        .collect();
    let epoch = node_status[0]["ep"].as_str().unwrap().to_owned();
    let mut last: HashMap<String, u64> = HashMap::new();
    for (t, p) in msgs.iter().filter(|(t, _)| t.contains("/data/")) {
        let d = json(p);
        assert_eq!(d["ep"], epoch.as_str(), "{t}");
        let seq = d["seq"].as_u64().unwrap();
        let prev = last.insert(t.clone(), seq).unwrap_or(0);
        assert_eq!(seq, prev + 1, "{t}: seq jumped from {prev} to {seq}");
        assert_eq!(d["replay"], false);
    }

    // 5. Fault injection: bad has v:null and a reason; NaN is uncertain, never a good number.
    let latest = |p: &str| -> Json {
        json(
            &msgs
                .iter()
                .rev()
                .find(|(t, _)| *t == format!("{prefix}data/{p}"))
                .unwrap()
                .1,
        )
    };
    let bad = latest("faults/bad");
    assert!(bad["v"].is_null());
    assert_eq!(
        (bad["q"].as_str(), bad["qr"].as_str()),
        (Some("bad"), Some("simulated_fault"))
    );
    let nan = latest("faults/nan");
    assert_eq!(
        (nan["q"].as_str(), nan["qr"].as_str(), nan["v"].as_str()),
        (Some("uncertain"), Some("non_finite"), Some("NaN"))
    );
    let counter = latest("counter");
    assert_eq!(counter["q"], "good");
    assert!(counter["v"].is_i64());

    // Derived points (FR-D07): computed from the others and published like any point.
    let half = latest("derived/half");
    assert_eq!(half["q"], "good");
    assert!(half["v"].as_f64().is_some());
    let peak = latest("derived/peak");
    assert_eq!(peak["q"], "good");
    assert!(
        peak["v"]
            .as_f64()
            .is_some_and(|v| (0.0..=3000.0).contains(&v))
    );

    // File ingestion (FR-C08): the value of the last line, from the ingest directory.
    let logged = msgs
        .iter()
        .rev()
        .find(|(t, _)| *t == format!("{}/demo/line1/logger01/data/temp", s.enterprise))
        .map(|(_, p)| json(p))
        .expect("a value from the file");
    assert_eq!(
        (logged["q"].as_str(), logged["v"].as_f64()),
        (Some("good"), Some(21.5))
    );

    // 6. Meta carries the contract, type and unit.
    let meta = json(
        &msgs
            .iter()
            .find(|(t, _)| *t == format!("{prefix}meta/spindle/speed"))
            .unwrap()
            .1,
    );
    assert_eq!(
        (
            meta["contract"].as_str(),
            meta["type"].as_str(),
            meta["unit"].as_str()
        ),
        (Some("uns-json/1"), Some("float64"), Some("rpm"))
    );
    assert!(
        meta.get("source").is_none(),
        "source mapping is off by default"
    );

    // 7. Connection status: online, stopped. "connecting" usually happens before the MQTT
    // client is connected; while the broker is away only the newest state is kept (ADR-0010), so
    // the retained status is current but the earlier transition is not published.
    let conn: Vec<String> = msgs
        .iter()
        .filter(|(t, _)| t.ends_with("/connections/sim01/status"))
        .map(|(_, p)| json(p)["state"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        conn.ends_with(&["online".to_owned(), "stopped".to_owned()]),
        "{conn:?}"
    );

    // 8. Graceful stop: first status online with ts, last status an explicit shutdown offline.
    assert_eq!(node_status[0]["online"], true);
    assert!(node_status[0]["ts"].is_string());
    let last_status = node_status.last().unwrap();
    assert_eq!(last_status["online"], false);
    assert_eq!(last_status["reason"], "shutdown");
    assert!(last_status["ts"].is_string());
    assert!(node_status.len() >= 2);

    // 9. The retained state on the broker agrees: offline/shutdown, and every meta and data.
    let retained = s.retained();
    let get = |suffix: &str| {
        retained
            .iter()
            .find(|(t, _)| t.ends_with(suffix))
            .map(|(_, p)| json(p))
    };
    assert_eq!(
        get(&format!("/_heptgon/{}/status", s.node)).unwrap()["reason"],
        "shutdown"
    );
    for p in POINTS {
        assert!(get(&format!("meta/{p}")).is_some(), "retained meta for {p}");
        assert!(get(&format!("data/{p}")).is_some(), "retained data for {p}");
    }
    s.clean_retained();
    std::fs::remove_dir_all(&s.dir).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn mqtt311_plain() {
    graceful_run(Version::V311, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mqtt311_tls() {
    graceful_run(Version::V311, true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mqtt5_plain() {
    graceful_run(Version::V5, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mqtt5_tls() {
    graceful_run(Version::V5, true).await;
}

/// A killed daemon cannot say goodbye: the broker publishes the Last Will, which has no `ts`.
async fn killed_run(version: Version, tls: bool) {
    if !broker_up() {
        return;
    }
    let s = Scenario::new(version, tls);
    let config = s.config(free_port());
    let mut daemon = s.spawn_daemon(&config);

    wait_until("the online status", Duration::from_secs(30), || {
        s.retained().iter().any(|(t, p)| {
            t.ends_with(&format!("/_heptgon/{}/status", s.node)) && json(p)["online"] == true
        })
    });
    daemon.kill().unwrap();
    let _ = daemon.wait();
    wait_until("the Last Will", Duration::from_secs(30), || {
        s.retained().iter().any(|(t, p)| {
            t.ends_with(&format!("/_heptgon/{}/status", s.node)) && json(p)["online"] == false
        })
    });
    let retained = s.retained();
    let (topic, payload) = retained
        .iter()
        .find(|(t, _)| t.ends_with(&format!("/_heptgon/{}/status", s.node)))
        .unwrap();
    validate(topic, payload);
    let will = json(payload);
    assert_eq!(will["reason"], "connection_lost", "{payload}");
    assert!(
        will.get("ts").is_none(),
        "the will must not carry a ts: {payload}"
    );
    s.clean_retained();
    std::fs::remove_dir_all(&s.dir).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn killed_daemon_leaves_the_last_will_311() {
    killed_run(Version::V311, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn killed_daemon_leaves_the_last_will_5_tls() {
    killed_run(Version::V5, true).await;
}

/// One HTTP/1.1 request to the daemon's API. Returns the status code and the body.
fn http(port: u16, method: &str, path: &str, token: Option<&str>) -> (u16, String) {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let auth = token
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{auth}Content-Length: 0\r\n\r\n"
    )
    .unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let code = head
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (code, body.to_owned())
}

/// `heptgonctl status` against the running daemon.
#[tokio::test(flavor = "multi_thread")]
async fn heptgonctl_status_reports_the_running_daemon() {
    if !broker_up() {
        return;
    }
    let s = Scenario::new(Version::V311, false);
    let port = free_port();
    let config = s.config(port);
    let mut daemon = s.spawn_daemon(&config);

    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let status = || {
        Command::new(&cargo)
            .args([
                "run",
                "-q",
                "-p",
                "heptgonctl",
                "--",
                "status",
                "--config",
                config.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    };
    let start = Instant::now();
    while status().status.code() != Some(0) {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "timed out waiting for status ok\n--- daemon log ---\n{}",
            daemon_log(&s)
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    let out = status();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains(&format!("node {}", s.node))
            && text.contains("sim01")
            && text.contains("online"),
        "{text}"
    );
    assert!(
        text.contains("json-uns") && text.contains("connected"),
        "{text}"
    );

    // The other endpoints (ADR-0012).
    let token = std::fs::read_to_string(s.dir.join("token")).unwrap();
    let token = token.trim();
    let (code, body) = http(port, "GET", "/readyz", None);
    assert_eq!(code, 200, "{body}");
    let (code, page) = http(port, "GET", "/metrics", Some(token));
    assert_eq!(code, 200);
    assert!(
        page.contains("heptgon_sink_connected{sink=\"json-uns\"} 1")
            && page.contains("heptgon_connection_state{connection=\"sim01\",state=\"online\"} 1")
            && page.contains("heptgon_queue_depth{sink=\"json-uns\"}"),
        "{page}"
    );
    assert!(!page.contains("point="), "no per-point labels");
    assert_eq!(http(port, "GET", "/metrics", None).0, 401);
    let (code, body) = http(port, "GET", "/v1/connections/sim01", Some(token));
    assert_eq!(code, 200, "{body}");
    assert!(body.contains("\"reads\""), "{body}");
    let (code, body) = http(port, "GET", "/v1/sinks/json-uns", Some(token));
    assert_eq!(code, 200, "{body}");
    assert!(body.contains("\"queue\""), "{body}");
    let (code, body) = http(port, "POST", "/v1/connections/sim01/test-read", Some(token));
    assert_eq!(code, 200, "{body}");
    assert!(body.contains("\"counter\""), "{body}");
    assert_eq!(
        http(port, "GET", "/v1/connections/sim01/browse", Some(token)).0,
        501
    );
    let (code, body) = http(port, "GET", "/v1/config", Some(token));
    assert_eq!(code, 200);
    assert!(body.contains("\"password\":null"), "{body}");
    let (code, body) = http(port, "POST", "/v1/reload", Some(token));
    assert_eq!(code, 200, "{body}");

    // The token file is private, and the API refuses a wrong token.
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(s.dir.join("token"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    std::fs::write(s.dir.join("wrong"), "nope\n").unwrap();
    let wrong = Command::new(&cargo)
        .args([
            "run",
            "-q",
            "-p",
            "heptgonctl",
            "--",
            "status",
            "--config",
            config.to_str().unwrap(),
        ])
        .args(["--token-file", s.dir.join("wrong").to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(wrong.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("HTTP 401"));

    terminate(&daemon);
    let exit = wait_exit(&mut daemon, Duration::from_secs(15));
    assert!(
        exit.success(),
        "exit {exit:?}\n--- daemon log ---\n{}",
        daemon_log(&s)
    );
    s.clean_retained();
    std::fs::remove_dir_all(&s.dir).unwrap();
}
