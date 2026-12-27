//! Warm standby (FR-R06) against a real broker: the `heptgond` binary stands by for a gateway
//! whose status this test publishes with `mosquitto_pub`.
//!
//! Needs the testenv broker, as `e2e.rs`. Skipped without one, unless `HEPTGON_REQUIRE_BROKER`
//! is set.
#![allow(clippy::unwrap_used, clippy::print_stderr)]

use std::io::{BufRead as _, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PORT: &str = "11883";

/// Killed also when the test fails: an orphan would hold the output of the test run open.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn host() -> String {
    std::env::var("HEPTGON_TEST_MQTT_HOST").unwrap_or_else(|_| "127.0.0.1".into())
}

fn port() -> String {
    std::env::var("HEPTGON_TEST_MQTT_PORT").unwrap_or_else(|_| PORT.into())
}

fn publish(topic: &str, payload: &str) -> bool {
    Command::new("mosquitto_pub")
        .args(["-h", &host(), "-p", &port(), "-q", "1", "-r", "-t", topic])
        .args(["-m", payload])
        .status()
        .is_ok_and(|s| s.success())
}

fn wait_for(what: &str, limit: Duration, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + limit;
    while !done() {
        assert!(Instant::now() < until, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_standby_reads_only_while_the_active_gateway_is_away() {
    let id = format!(
        "sb{}x{}",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    );
    let status = format!("{id}/demo/_heptgon/gwa/status");
    let online = |ts: u8| format!(r#"{{"online":true,"ts":"{ts}","heartbeat_s":60}}"#);
    if !publish(&status, &online(1)) {
        assert!(
            std::env::var_os("HEPTGON_REQUIRE_BROKER").is_none(),
            "no broker and HEPTGON_REQUIRE_BROKER is set"
        );
        eprintln!("SKIPPED: no broker on {}:{}", host(), port());
        return;
    }
    let dir = std::env::temp_dir().join(&id);
    std::fs::create_dir_all(&dir).unwrap();
    let api = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config = dir.join("heptgon.yaml");
    std::fs::write(
        &config,
        format!(
            "\
node:
  id: {id}
  enterprise: {id}
  site: demo
  api: {{ bind: '127.0.0.1:{api}', token_file: {dir}/token }}
  standby: {{ of: gwa, takeover_after_s: 10 }}
sinks:
  - {{ id: uns, type: mqtt-json, url: 'mqtt://{host}:{port}', queue: {{ overflow: drop_oldest }} }}
connections:
  - {{ id: c1, connector: sim, asset: a1, interval_ms: 200, points: [ {{ path: x, address: sine, type: float64 }} ] }}
",
            dir = dir.display(),
            host = host(),
            port = port(),
        ),
    )
    .unwrap();

    let subscriber = Command::new("mosquitto_sub")
        .args(["-h", &host(), "-p", &port(), "-t", &format!("{id}/#"), "-v"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut subscriber = Running(subscriber);
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let lines = Arc::clone(&seen);
    let out = BufReader::new(subscriber.0.stdout.take().unwrap());
    std::thread::spawn(move || {
        for line in out.lines().map_while(Result::ok) {
            lines.lock().unwrap().push(line);
        }
    });
    let data = |seen: &Mutex<Vec<String>>| {
        let seen = seen.lock().unwrap();
        seen.iter().filter(|l| l.contains("/a1/data/x ")).count()
    };

    let daemon = Command::new(env!("CARGO_BIN_EXE_heptgond"))
        .args(["--config", config.to_str().unwrap()])
        .env("STATE_DIRECTORY", &dir)
        .spawn()
        .unwrap();
    let _daemon = Running(daemon);

    // The active one is alive: nothing is read.
    let own = format!("{id}/demo/_heptgon/{id}/status ");
    wait_for("the standby is up", Duration::from_secs(20), || {
        seen.lock().unwrap().iter().any(|l| l.starts_with(&own))
    });
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(data(&seen), 0, "{:?}", seen.lock().unwrap());

    assert!(publish(
        &status,
        r#"{"online":false,"reason":"connection_lost"}"#
    ));
    wait_for("the standby takes over", Duration::from_secs(30), || {
        data(&seen) > 2
    });

    assert!(publish(&status, &online(2)));
    std::thread::sleep(Duration::from_secs(2));
    let after = data(&seen);
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(data(&seen), after, "it still reads");
    // And nothing bad was left over the values of the active gateway.
    let bad = seen
        .lock()
        .unwrap()
        .iter()
        .any(|l| l.contains("/a1/data/x ") && l.contains(r#""q":"bad""#));
    assert!(!bad, "{:?}", seen.lock().unwrap());

    let _ = publish(&status, "");
}
