//! The group-readable copy of the API token (`HEPTGON_SHARED_TOKEN_FILE`), tested on the real
//! binary because the variable and the process umask belong to the process. Needs no broker.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::ffi::OsStr;
use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use common::{free_port, unique, wait_until};

const VAR: &str = "HEPTGON_SHARED_TOKEN_FILE";

struct Daemon {
    child: Child,
    api: u16,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(unique("shared-token"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Starts the daemon under the umask systemd gives it.
fn start(dir: &Path, shared: Option<&OsStr>) -> Daemon {
    start_on(dir, shared, free_port())
}

fn start_on(dir: &Path, shared: Option<&OsStr>, api: u16) -> Daemon {
    let broker = free_port();
    let config = dir.join("config.yaml");
    std::fs::write(
        &config,
        format!(
            "\
node:
  id: {node}
  enterprise: example
  site: demo
  hierarchy: [line, asset]
  api: {{ bind: '127.0.0.1:{api}', token_file: {dir}/token }}
sinks:
  - id: json-uns
    type: mqtt-json
    url: mqtt://127.0.0.1:{broker}
    queue: {{ overflow: drop_oldest }}
connections:
  - id: sim01
    connector: sim
    asset: line1/press01
    interval_ms: 1000
    points:
      - {{ path: counter, address: 'counter:step=1', type: int32 }}
",
            node = unique("edge"),
            dir = dir.display(),
        ),
    )
    .unwrap();
    let mut command = Command::new("sh");
    command
        .args(["-c", r#"umask 0077; exec "$0" --config "$1""#])
        .arg(env!("CARGO_BIN_EXE_heptgond"))
        .arg(&config)
        .current_dir(dir)
        .env("STATE_DIRECTORY", dir)
        .env_remove(VAR)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if let Some(value) = shared {
        command.env(VAR, value);
    }
    Daemon {
        child: command.spawn().unwrap(),
        api,
    }
}

/// Waits until the API answers, which is after the token files are written.
fn wait_listening(daemon: &Daemon) {
    wait_until("the API", Duration::from_secs(30), || {
        let Ok(mut stream) = TcpStream::connect(("127.0.0.1", daemon.api)) else {
            return false;
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let request = b"GET /healthz HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n";
        let mut answer = String::new();
        stream.write_all(request).is_ok()
            && stream.read_to_string(&mut answer).is_ok()
            && answer.starts_with("HTTP/1.1 200")
    });
}

/// Waits for a daemon that must not start and returns what it logged.
fn refused(mut daemon: Daemon) -> String {
    let mut status = None;
    wait_until("the daemon to exit", Duration::from_secs(30), || {
        status = daemon.child.try_wait().unwrap();
        status.is_some()
    });
    let mut log = String::new();
    daemon
        .child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut log)
        .unwrap();
    assert_eq!(status.unwrap().code(), Some(1), "{log}");
    assert!(log.contains(VAR), "{log}");
    log
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn the_shared_copy_is_0640_and_the_main_file_stays_0600() {
    let dir = temp_dir();
    let shared = dir.join("shared-token");
    let mut daemon = start(&dir, Some(shared.as_os_str()));
    wait_listening(&daemon);
    assert_eq!(mode(&shared), 0o640);
    assert_eq!(mode(&dir.join("token")), 0o600);
    let token = std::fs::read_to_string(dir.join("token")).unwrap();
    assert_eq!(std::fs::read_to_string(&shared).unwrap(), token);
    daemon.child.kill().unwrap();
    let mut log = String::new();
    let mut stderr = daemon.child.stderr.take().unwrap();
    stderr.read_to_string(&mut log).unwrap();
    assert!(log.contains(shared.to_str().unwrap()), "{log}");
    assert!(!log.contains(token.trim()), "the log holds the token");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn without_the_variable_no_copy_is_written() {
    for value in [None, Some(OsStr::new(""))] {
        let dir = temp_dir();
        let daemon = start(&dir, value);
        wait_listening(&daemon);
        let token = std::fs::read_to_string(dir.join("token")).unwrap();
        let holders: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| std::fs::read(p).is_ok_and(|b| b == token.as_bytes()))
            .collect();
        assert_eq!(holders, [dir.join("token")]);
        drop(daemon);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_relative_path_is_a_start_error_that_names_the_variable() {
    let dir = temp_dir();
    refused(start(&dir, Some(OsStr::new("shared-token"))));
    assert!(!dir.join("shared-token").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_copy_that_cannot_be_written_is_a_start_error_without_the_token() {
    let dir = temp_dir();
    let shared = dir.join("missing/shared-token");
    let log = refused(start(&dir, Some(shared.as_os_str())));
    assert!(log.contains(shared.to_str().unwrap()), "{log}");
    let token = std::fs::read_to_string(dir.join("token")).unwrap();
    assert!(!log.contains(token.trim()), "the log holds the token");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_copy_on_the_main_token_file_is_a_start_error() {
    let dir = temp_dir();
    std::os::unix::fs::symlink(&dir, dir.join("alias")).unwrap();
    for shared in [dir.join("token"), dir.join("alias/token")] {
        refused(start(&dir, Some(shared.as_os_str())));
        assert_eq!(mode(&dir.join("token")), 0o600);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_taken_api_port_does_not_keep_the_daemon_from_running() {
    let dir = temp_dir();
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut daemon = start_on(&dir, None, held.local_addr().unwrap().port());
    std::thread::sleep(Duration::from_secs(3));
    assert!(daemon.child.try_wait().unwrap().is_none(), "it gave up");
    assert!(
        !dir.join("token").exists(),
        "no token while another process has the port"
    );
    drop(held);
    wait_listening(&daemon);
    drop(daemon);
    std::fs::remove_dir_all(dir).unwrap();
}
