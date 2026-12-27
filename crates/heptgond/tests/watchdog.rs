//! What the `heptgond` binary tells systemd (FR-R07). No broker: the sink's port is closed.
#![allow(clippy::unwrap_used)]

use std::os::unix::net::UnixDatagram;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// Killed also when the test fails.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn next(socket: &UnixDatagram) -> String {
    let mut buf = [0; 64];
    let n = socket.recv(&mut buf).unwrap();
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

#[test]
fn it_says_ready_pings_and_says_stopping() {
    let dir = std::env::temp_dir().join(format!("hg-wd-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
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
  id: wd
  enterprise: example
  site: demo
  api: {{ bind: '127.0.0.1:{api}', token_file: {dir}/token }}
sinks:
  - {{ id: uns, type: mqtt-json, url: 'mqtt://127.0.0.1:9', queue: {{ overflow: drop_oldest }} }}
connections:
  - {{ id: c1, connector: sim, asset: a1, interval_ms: 200, points: [ {{ path: x, address: sine, type: float64 }} ] }}
",
            dir = dir.display(),
        ),
    )
    .unwrap();
    let socket_path = dir.join("notify");
    let socket = UnixDatagram::bind(&socket_path).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();

    let daemon = Command::new(env!("CARGO_BIN_EXE_heptgond"))
        .args(["--config", config.to_str().unwrap()])
        .env("STATE_DIRECTORY", &dir)
        .env("NOTIFY_SOCKET", &socket_path)
        .env("WATCHDOG_USEC", "900000")
        .env_remove("WATCHDOG_PID")
        .spawn()
        .unwrap();
    let mut daemon = Running(daemon);

    assert_eq!(next(&socket), "READY=1");
    assert_eq!(next(&socket), "WATCHDOG=1");
    assert_eq!(next(&socket), "WATCHDOG=1");

    let pid = daemon.0.id().to_string();
    assert!(
        Command::new("sh")
            .args(["-c", &format!("kill -TERM {pid}")])
            .status()
            .unwrap()
            .success()
    );
    let until = Instant::now() + Duration::from_secs(20);
    while next(&socket) != "STOPPING=1" {
        assert!(Instant::now() < until, "no STOPPING=1");
    }
    assert!(daemon.0.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(&dir);
}
