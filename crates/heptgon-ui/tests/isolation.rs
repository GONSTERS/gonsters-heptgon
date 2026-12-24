//! `heptgond` does not notice what happens to the web UI (FR-U01). Needs the test broker, and
//! `heptgond` in the same target directory: `cargo build -p heptgond`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../../heptgond/tests/common/mod.rs"]
mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use common::{BROKER, Proxy, broker_up, free_port, host, unique, wait_until};
use heptgon_ui::settings::Settings;
use heptgon_ui::tls;
use heptgon_ui::users::{Role, UserStore};
use hyper::client::conn::http1::{SendRequest, handshake};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tempfile::TempDir;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::ClientConfig;

const PASSWORD: &str = "correct horse battery";
const POINTS: usize = 20;
const INTERVAL_MS: u32 = 100;
const CLIENTS: usize = 10;
const KILLS: usize = 5;
/// For one run of the UI, so that all six take 30 s.
const SLOT: Duration = Duration::from_secs(5);

/// A child that does not outlive the test.
struct Running(Child);

impl Running {
    /// SIGKILL: no shutdown code runs.
    fn kill9(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.kill9();
    }
}

/// A daemon that reads the simulator, and a subscriber that writes down what the broker delivers.
struct Gateway {
    enterprise: String,
    dir: TempDir,
    api: u16,
    daemon: Running,
    _recorder: Running,
}

impl Gateway {
    fn start(broker: &str, queue: &str) -> Self {
        let daemon = Path::new(env!("CARGO_BIN_EXE_heptgon-ui")).with_file_name("heptgond");
        assert!(
            daemon.exists(),
            "{} is missing, run: cargo build -p heptgond",
            daemon.display()
        );
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().display();
        let (enterprise, api) = (unique("ui-isolation"), free_port());
        let points: String = (0..POINTS)
            .map(|i| format!("      - {{ path: p{i}, address: 'counter:step=1', type: int32 }}\n"))
            .collect();
        let config = format!(
            "\
node:
  id: {enterprise}
  enterprise: {enterprise}
  site: demo
  hierarchy: [line, asset]
  api: {{ bind: '127.0.0.1:{api}', token_file: {at}/token }}
sinks:
  - id: json-uns
    type: mqtt-json
    url: mqtt://{broker}
    qos: 1
    queue: {{ {queue} }}
connections:
  - id: sim01
    connector: sim
    asset: line1/press01
    interval_ms: {INTERVAL_MS}
    points:
{points}"
        );
        std::fs::write(dir.path().join("config.yaml"), config).unwrap();
        let recorder = Command::new("mosquitto_sub")
            .args(["-h", &host(), "-p", &BROKER.to_string(), "-q", "1"])
            .args(["-t", &format!("{enterprise}/demo/line1/press01/data/#")])
            .args(["-F", "%t %p"])
            .stdout(std::fs::File::create(dir.path().join("capture")).unwrap())
            .spawn()
            .expect("mosquitto_sub");
        // Until it has subscribed: the first sample counts too.
        std::thread::sleep(Duration::from_millis(1500));
        let daemon = Command::new(daemon)
            .arg("--config")
            .arg(dir.path().join("config.yaml"))
            .env("STATE_DIRECTORY", dir.path().join("state"))
            .env("HEPTGON_SHARED_TOKEN_FILE", dir.path().join("ui-token"))
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(dir.path().join("log")).unwrap())
            .spawn()
            .unwrap();
        Self {
            enterprise,
            dir,
            api,
            daemon: Running(daemon),
            _recorder: Running(recorder),
        }
    }

    fn capture(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("capture")).unwrap()
    }
}

impl Drop for Gateway {
    /// The broker is shared, so nothing stays on it.
    fn drop(&mut self) {
        self.daemon.kill9();
        // The broker publishes the last will after a moment.
        std::thread::sleep(Duration::from_millis(500));
        let _ = Command::new("mosquitto_sub")
            .args(["-h", &host(), "-p", &BROKER.to_string(), "-W", "1"])
            .args(["-t", &format!("{}/#", self.enterprise)])
            .args(["--retained-only", "--remove-retained"])
            .stdout(Stdio::null())
            .status();
    }
}

/// For how long the capture shows samples, or what is missing in it.
fn complete(capture: &str) -> Result<Duration, String> {
    let mut points: BTreeMap<&str, BTreeSet<(u64, OffsetDateTime)>> = BTreeMap::new();
    let mut epochs = BTreeSet::new();
    // The last line may be written just now.
    for line in capture.rsplit_once('\n').ok_or("empty")?.0.lines() {
        let (topic, payload) = line.split_once(' ').ok_or(line)?;
        let sample: Value = serde_json::from_str(payload).map_err(|e| format!("{e}: {line}"))?;
        let seq = sample["seq"].as_u64().ok_or(line)?;
        let ets = sample["ets"].as_str().ok_or(line)?;
        let ets = OffsetDateTime::parse(ets, &Rfc3339).map_err(|e| e.to_string())?;
        epochs.insert(sample["epoch"].to_string());
        points.entry(topic).or_default().insert((seq, ets));
    }
    if points.len() != POINTS || epochs.len() != 1 {
        let topics = points.len();
        return Err(format!("{topics} points, runs of the daemon: {epochs:?}"));
    }
    let mut shortest = Duration::MAX;
    for (topic, samples) in &points {
        for (expected, (seq, _)) in (1..).zip(samples) {
            if *seq != expected {
                return Err(format!("{topic}: {seq} comes where {expected} is expected"));
            }
        }
        let (first, last) = (samples.first().unwrap().1, samples.last().unwrap().1);
        let span: Duration = (last - first).unsigned_abs();
        // A daemon that was held up reads less often, and that leaves no gap in the numbers.
        let due = span.as_millis() / u128::from(INTERVAL_MS);
        if (samples.len() as u128) * 10 < due * 9 {
            let n = samples.len();
            return Err(format!("{topic}: {n} samples in {span:?}, {due} are due"));
        }
        shortest = shortest.min(span);
    }
    Ok(shortest)
}

/// What one browser does: it signs in, and asks at the pace of the pages.
struct Client {
    user: String,
    address: String,
    tls: Arc<ClientConfig>,
    /// Which run of the UI is on.
    run: Arc<AtomicUsize>,
    /// The last run of the UI that gave this client values from the daemon.
    served: Arc<AtomicUsize>,
}

impl Client {
    async fn browse(self) {
        loop {
            // The UI is away or was killed. Only the test itself judges how long that may last.
            let _ = self.visit().await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Ends with the connection.
    async fn visit(&self) -> Option<()> {
        let tcp = TcpStream::connect(&self.address).await.ok()?;
        let name = "127.0.0.1".try_into().unwrap();
        let stream = TlsConnector::from(self.tls.clone()).connect(name, tcp);
        let (mut http, connection) = handshake(TokioIo::new(stream.await.ok()?)).await.ok()?;
        tokio::spawn(connection);

        let login = json!({ "user": self.user, "password": PASSWORD }).to_string();
        let (status, cookie, _) = self.ask(&mut http, "POST", "/api/login", "", login).await?;
        if status != StatusCode::NO_CONTENT {
            return None;
        }
        self.get(&mut http, &cookie, "/api/session").await?;
        self.get(&mut http, &cookie, "/api/config").await?;
        for second in 0.. {
            let run = self.run.load(Ordering::SeqCst);
            if second % 2 == 0 {
                self.get(&mut http, &cookie, "/api/status").await?;
                let values = "/api/connections/sim01/values?q=&offset=0&limit=200";
                let page = self.get(&mut http, &cookie, values).await?;
                let page: Value = serde_json::from_slice(&page).unwrap();
                assert_eq!(page["values"].as_array().unwrap().len(), POINTS, "{page}");
                self.served.store(run, Ordering::SeqCst);
            }
            if second % 5 == 0 {
                self.get(&mut http, &cookie, "/api/events?after=0").await?;
                self.get(&mut http, &cookie, "/api/audit?after=0").await?;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        None
    }

    async fn get(&self, http: &mut SendRequest<Body>, cookie: &str, path: &str) -> Option<Vec<u8>> {
        let (status, _, body) = self.ask(http, "GET", path, cookie, String::new()).await?;
        (status == StatusCode::OK).then_some(body)
    }

    /// Status, `name=value` of a new cookie, and body.
    async fn ask(
        &self,
        http: &mut SendRequest<Body>,
        method: &str,
        path: &str,
        cookie: &str,
        body: String,
    ) -> Option<(StatusCode, String, Vec<u8>)> {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, &self.address)
            .header(header::ORIGIN, format!("https://{}", self.address))
            .header(header::COOKIE, cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))
            .unwrap();
        let answer = http.send_request(request).await.ok()?;
        let status = answer.status();
        let cookie = answer.headers().get(header::SET_COOKIE);
        let cookie = cookie.map_or("", |c| c.to_str().unwrap().split(';').next().unwrap());
        let cookie = cookie.to_owned();
        let body = to_bytes(Body::new(answer.into_body()), 1 << 24)
            .await
            .ok()?;
        Some((status, cookie, body.to_vec()))
    }
}

fn serve(config: &Path, log: &Path) -> Running {
    let log = std::fs::File::options().create(true).append(true).open(log);
    let child = Command::new(env!("CARGO_BIN_EXE_heptgon-ui"))
        .args(["serve", "--config"])
        .arg(config)
        .stderr(log.unwrap())
        .spawn();
    Running(child.unwrap())
}

#[test]
fn killing_the_ui_loses_no_sample() {
    if !broker_up() {
        return;
    }
    let broker = format!("{}:{BROKER}", host());
    let mut gateway = Gateway::start(&broker, "overflow: drop_oldest");

    let dir = gateway.dir.path();
    let state = dir.join("ui");
    let (config, log): (PathBuf, PathBuf) = (dir.join("ui.yaml"), dir.join("ui-log"));
    std::fs::create_dir(&state).unwrap();
    let address = format!("127.0.0.1:{}", free_port());
    let text = format!(
        "listen: {address}\nhosts: [127.0.0.1]\napi: 127.0.0.1:{api}\ntoken_file: {token}\n\
         state_dir: {state}\ntls: {{ cert: {state}/cert.pem, key: {state}/key.pem }}\n",
        api = gateway.api,
        token = dir.join("ui-token").display(),
        state = state.display(),
    );
    std::fs::write(&config, text).unwrap();
    let settings = Settings::load(&config).unwrap();
    let files = tls::create(&settings, &["127.0.0.1".into()]).unwrap().files;
    let users = UserStore::open(&state).unwrap();

    let run = Arc::new(AtomicUsize::new(0));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut served = Vec::new();
    let mut clients = Vec::new();
    for i in 0..CLIENTS {
        // Everybody has an account: attempts that run at the same time count for one account.
        let user = format!("user{i}");
        users.add(&user, Role::Engineer, PASSWORD).unwrap();
        served.push(Arc::new(AtomicUsize::new(0)));
        clients.push(
            runtime.spawn(
                Client {
                    user,
                    address: address.clone(),
                    tls: tls::client_config(&files).unwrap(),
                    run: run.clone(),
                    served: served[i].clone(),
                }
                .browse(),
            ),
        );
    }

    for n in 1..=KILLS + 1 {
        let start = Instant::now();
        let mut ui = serve(&config, &log);
        run.store(n, Ordering::SeqCst);
        wait_until("values for every client", Duration::from_secs(60), || {
            assert!(clients.iter().all(|c| !c.is_finished()), "a client failed");
            served.iter().all(|s| s.load(Ordering::SeqCst) == n)
        });
        std::thread::sleep(SLOT.saturating_sub(start.elapsed()));
        assert!(ui.0.try_wait().unwrap().is_none(), "the UI ended by itself");
        if n <= KILLS {
            ui.kill9();
        }
    }
    assert!(gateway.daemon.0.try_wait().unwrap().is_none());
    // What is on its way to the subscriber.
    std::thread::sleep(Duration::from_secs(1));
    let span = complete(&gateway.capture()).unwrap();
    assert!(span >= SLOT * u32::try_from(KILLS + 1).unwrap(), "{span:?}");
}

/// The check above finds a sample that is really lost: here the queue is too small for an outage.
#[test]
fn a_lost_sample_is_found() {
    if !broker_up() {
        return;
    }
    let proxy = Proxy::start((host(), BROKER));
    let broker = format!("127.0.0.1:{}", proxy.port);
    let gateway = Gateway::start(&broker, "overflow: drop_newest, max_bytes: 64KiB");
    wait_until("a complete record", Duration::from_secs(30), || {
        complete(&gateway.capture()).is_ok_and(|span| span > Duration::from_secs(2))
    });
    proxy.cut();
    std::thread::sleep(Duration::from_secs(5));
    proxy.restore();
    wait_until("the gap", Duration::from_secs(60), || {
        complete(&gateway.capture()).is_err_and(|e| e.contains("is expected"))
    });
}
