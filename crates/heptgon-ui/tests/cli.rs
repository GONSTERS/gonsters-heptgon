//! The `heptgon-ui` command line: settings, users and certificate (FR-U02).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs::Permissions;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Output, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;

const PASSWORD: &str = "correct horse battery";

/// A settings file whose `state_dir` is inside the same temporary directory.
struct Env {
    dir: TempDir,
    config: PathBuf,
    state: PathBuf,
}

impl Env {
    fn new(extra: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        // Run by root, the command switches to another user, which must get in here.
        std::fs::set_permissions(dir.path(), Permissions::from_mode(0o755)).unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir(&state).unwrap();
        let config = dir.path().join("ui.yaml");
        let text = format!("state_dir: {}\n{extra}", state.display());
        std::fs::write(&config, text).unwrap();
        Self { dir, config, state }
    }

    fn spawn(&self, args: &[&str], stdin: &str) -> Child {
        let mut child = Command::new(env!("CARGO_BIN_EXE_heptgon-ui"))
            .args(args)
            .arg("--config")
            .arg(&self.config)
            .env_remove("STATE_DIRECTORY")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A command that fails early may exit without reading stdin.
        let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
        child
    }

    fn run(&self, args: &[&str], stdin: &str) -> Output {
        self.spawn(args, stdin).wait_with_output().unwrap()
    }

    fn add(&self, name: &str, password: &str) -> Output {
        let args = ["user", "add", name, "--role", "viewer", "--password-stdin"];
        self.run(&args, &format!("{password}\n"))
    }

    fn users(&self) -> String {
        stdout(&self.run(&["user", "list"], ""))
    }
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap()
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[track_caller]
fn refused(extra: &str, names: &str) {
    let o = Env::new(extra).run(&["user", "list"], "");
    assert_eq!(code(&o), 2, "{extra}: {}", stderr(&o));
    assert!(stderr(&o).contains(names), "{extra}: {}", stderr(&o));
}

#[test]
fn a_non_loopback_address_without_tls_is_refused() {
    for listen in [
        "0.0.0.0:8443",
        "'[::]:8443'",
        "10.0.0.5:8443",
        "'[::ffff:127.0.0.1]:8443'",
        "'[::ffff:10.0.0.5]:8443'",
    ] {
        refused(&format!("listen: {listen}\nhosts: [gw]\n"), "`tls`");
    }
}

#[test]
fn a_non_loopback_listen_needs_hosts() {
    let tls = "tls: {cert: /x/cert.pem, key: /x/key.pem}\n";
    refused(&format!("listen: 0.0.0.0:8443\n{tls}"), "`hosts`");
    refused(
        &format!("listen: 0.0.0.0:8443\nhosts: []\n{tls}"),
        "`hosts`",
    );
    // The TLS files do not have to exist yet: `cert create` needs these settings first.
    let env = Env::new(&format!("listen: 0.0.0.0:8443\nhosts: [gw]\n{tls}"));
    let o = env.run(&["user", "list"], "");
    assert_eq!(code(&o), 0, "{}", stderr(&o));
}

#[test]
fn a_non_loopback_api_address_is_refused() {
    refused("api: 10.0.0.5:8080\n", "`api`");
}

#[test]
fn unknown_keys_and_relative_paths_are_refused() {
    refused("listne: 127.0.0.1:8443\n", "listne");
    refused("tls: {cert: /c, key: /k, ca: /a}\n", "ca");
    refused("token_file: token\n", "`token_file`");
    refused("tls: {cert: cert.pem, key: /k}\n", "`tls.cert`");
    refused("tls: {cert: /c, key: key.pem}\n", "`tls.key`");
}

#[test]
fn passwords_shorter_than_12_characters_are_refused() {
    let env = Env::new("");
    // 11 characters, more than 12 bytes.
    for short in ["elevenchars", "ééééééééééé", ""] {
        let o = env.add("ana", short);
        assert_eq!(code(&o), 1, "{short}");
        assert!(stderr(&o).contains("12 characters"), "{}", stderr(&o));
    }
    let long = "x".repeat(1025);
    let o = env.add("ana", &long);
    assert_eq!(code(&o), 1);
    assert!(!stderr(&o).contains(&long));
    assert_eq!(env.users(), "");
    assert_eq!(code(&env.add("ana", "éééééééééééé")), 0);
    assert_eq!(code(&env.add("bo", &"x".repeat(1024))), 0);
}

#[test]
fn an_invalid_name_is_reported_before_the_password_is_read() {
    let env = Env::new("");
    let args = ["user", "add", "Ana", "--role", "viewer", "--password-stdin"];
    // Input that is not text: reading it first would give another error.
    let mut child = Command::new(env!("CARGO_BIN_EXE_heptgon-ui"))
        .args(args)
        .arg("--config")
        .arg(&env.config)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(b"\xff\n");
    let o = child.wait_with_output().unwrap();
    assert_eq!(code(&o), 1);
    assert!(stderr(&o).contains("1 to 32"), "{}", stderr(&o));
}

#[test]
fn a_hash_that_is_not_complete_argon2id_is_damage() {
    let env = Env::new("");
    let salt = "A".repeat(22);
    let output = "A".repeat(43);
    for hash in [
        "$argon2id$v=19$m=19456,t=2,p=1".to_owned(),
        format!("$argon2id$v=19$m=19456,t=2,p=1${salt}"),
        format!("$argon2i$v=19$m=19456,t=2,p=1${salt}${output}"),
        format!("$argon2id$v=18$m=19456,t=2,p=1${salt}${output}"),
        format!("$argon2id$v=19$m=1,t=2,p=1${salt}${output}"),
    ] {
        let text = format!(r#"{{"users":{{"ana":{{"role":"viewer","hash":"{hash}"}}}}}}"#);
        std::fs::write(env.state.join("users.json"), text).unwrap();
        let o = env.run(&["user", "list"], "");
        assert_eq!(code(&o), 1, "{hash}");
        assert!(stderr(&o).contains("damaged"), "{}", stderr(&o));
    }
}

#[test]
fn names_are_checked_and_unique() {
    let env = Env::new("");
    for bad in ["", "Ana", "a b", "a/b", "é", &"a".repeat(33)] {
        assert_eq!(code(&env.add(bad, PASSWORD)), 1, "{bad}");
    }
    // The audit trail writes this for a name that nobody has.
    let o = env.add("unknown", PASSWORD);
    assert_eq!(code(&o), 1);
    assert!(stderr(&o).contains("`unknown`"), "{}", stderr(&o));
    assert_eq!(code(&env.add("unknown2", PASSWORD)), 0);
    let ok = "a.b_c-9".to_owned() + &"a".repeat(25);
    assert_eq!(code(&env.add(&ok, PASSWORD)), 0);
    let o = env.add(&ok, PASSWORD);
    assert_eq!(code(&o), 1);
    assert!(stderr(&o).contains("already exists"), "{}", stderr(&o));
}

#[test]
fn users_can_be_listed_and_removed() {
    let env = Env::new("");
    assert_eq!(code(&env.add("bo", PASSWORD)), 0);
    let args = [
        "user",
        "add",
        "ana",
        "--role",
        "engineer",
        "--password-stdin",
    ];
    assert_eq!(code(&env.run(&args, &format!("{PASSWORD}\r\n"))), 0);
    assert_eq!(env.users(), "ana\tengineer\nbo\tviewer\n");
    assert_eq!(code(&env.run(&["user", "remove", "bo"], "")), 0);
    assert_eq!(env.users(), "ana\tengineer\n");
    assert_eq!(code(&env.run(&["user", "remove", "bo"], "")), 1);
}

#[test]
fn the_file_holds_argon2id_hashes_only() {
    let env = Env::new("");
    assert_eq!(code(&env.add("ana", PASSWORD)), 0);
    let path = env.state.join("users.json");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("$argon2id$v=19$m=19456,t=2,p=1$"), "{text}");
    assert!(!text.contains(PASSWORD));
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(&env.state.join("users.lock")), 0o600);
}

#[test]
fn a_damaged_users_file_is_an_error_and_is_kept() {
    let env = Env::new("");
    let path = env.state.join("users.json");
    let bad_hash = r#"{"users":{"ana":{"role":"viewer","hash":"plain"}}}"#;
    for text in ["", "{}", "not json", bad_hash] {
        std::fs::write(&path, text).unwrap();
        for o in [env.run(&["user", "list"], ""), env.add("bo", PASSWORD)] {
            assert_eq!(code(&o), 1, "{text}");
            assert!(stderr(&o).contains("users.json"), "{}", stderr(&o));
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }
}

#[test]
fn two_processes_adding_users_lose_none() {
    let env = Env::new("");
    let names = ["a", "b", "c", "d", "e", "f", "g", "h"];
    let children: Vec<Child> = names
        .iter()
        .map(|n| {
            let args = ["user", "add", n, "--role", "viewer", "--password-stdin"];
            env.spawn(&args, &format!("{PASSWORD}\n"))
        })
        .collect();
    for child in children {
        let o = child.wait_with_output().unwrap();
        assert_eq!(code(&o), 0, "{}", stderr(&o));
    }
    assert_eq!(env.users().lines().count(), names.len());
}

#[test]
fn serve_without_users_shows_the_command_that_adds_one() {
    let env = Env::new("");
    let o = env.run(&["serve"], "");
    assert_eq!(code(&o), 2);
    let command = format!(
        "heptgon-ui user add <name> --role engineer --config {}",
        env.config.display()
    );
    assert!(stderr(&o).contains(&command), "{}", stderr(&o));
    assert!(!stderr(&o).contains("STATE_DIRECTORY"), "{}", stderr(&o));
}

/// A running `serve`, with its log up to the line that names the address.
struct Served {
    child: Child,
    log: BufReader<ChildStderr>,
    address: String,
}

impl Served {
    fn start(env: &Env) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_heptgon-ui"))
            .args(["serve", "--config"])
            .arg(&env.config)
            .env_remove("RUST_LOG")
            .env("NO_COLOR", "1")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut log = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        log.read_line(&mut line).unwrap();
        let address = line.split_once("web UI listening listen=").expect(&line).1;
        let address = address.split(' ').next().unwrap().to_owned();
        Self {
            child,
            log,
            address,
        }
    }

    /// Sends a POST and returns the answer.
    fn post(&self, path: &str, cookie: &str, body: &str) -> String {
        let mut answer = String::new();
        self.send(path, cookie, body)
            .read_to_string(&mut answer)
            .unwrap();
        answer
    }

    /// Sends a POST and does not read the answer.
    fn send(&self, path: &str, cookie: &str, body: &str) -> TcpStream {
        let mut stream = TcpStream::connect(&self.address).unwrap();
        let host = &self.address;
        let length = body.len();
        write!(
            stream,
            "POST {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: {cookie}\r\n\
             Content-Type: application/json\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n\
             {body}"
        )
        .unwrap();
        stream
    }

    /// Ends the server with a signal and returns its exit code and the rest of its log.
    fn stop(mut self, signal: &str) -> (Option<i32>, String) {
        let kill = format!("kill {signal} {}", self.child.id());
        let sh = Command::new("sh").args(["-c", &kill]).status().unwrap();
        assert!(sh.success());
        let mut text = String::new();
        self.log.read_to_string(&mut text).unwrap();
        (self.child.wait().unwrap().code(), text)
    }
}

#[test]
fn login_and_logout_are_audited_without_the_password() {
    let env = Env::new("listen: 127.0.0.1:0\n");
    assert_eq!(code(&env.add("ana", PASSWORD)), 0);
    let served = Served::start(&env);
    let login = |user: &str, password: &str| {
        let body = format!(r#"{{"user":"{user}","password":"{password}"}}"#);
        served.post("/api/login", "", &body)
    };
    login("ana", "wrong horse battery");
    // People type a password into the name field.
    login("my-secret", PASSWORD);
    let answer = login("ana", PASSWORD);
    let (_, cookie) = answer.split_once("set-cookie: ").expect(&answer);
    let cookie = cookie.split(';').next().unwrap();
    let answer = served.post("/api/logout", cookie, "");
    assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");

    let (code, log) = served.stop("-TERM");
    assert_eq!(code, Some(0), "{log}");
    for secret in ["horse", "secret", cookie.split_once('=').unwrap().1] {
        assert!(!log.contains(secret), "{log}");
    }
    let audit: Vec<&str> = log
        .lines()
        .filter_map(|l| l.split_once("INFO audit: ").map(|(_, fields)| fields))
        .collect();
    assert_eq!(
        audit,
        [
            "audit actor=ana action=login result=denied address=127.0.0.1",
            "audit actor=unknown action=login result=denied address=127.0.0.1",
            "audit actor=ana action=login result=ok address=127.0.0.1",
            "audit actor=ana action=logout result=ok address=127.0.0.1",
        ],
        "{log}"
    );
}

#[test]
fn a_login_is_audited_when_the_client_leaves_during_the_check() {
    let env = Env::new("listen: 127.0.0.1:0\n");
    assert_eq!(code(&env.add("ana", PASSWORD)), 0);
    let served = Served::start(&env);
    for password in [PASSWORD, "wrong horse battery"] {
        let body = format!(r#"{{"user":"ana","password":"{password}"}}"#);
        let stream = served.send("/api/login", "", &body);
        std::thread::sleep(Duration::from_millis(50));
        drop(stream);
    }
    // The server finishes the running checks before it ends.
    let (code, log) = served.stop("-TERM");
    assert_eq!(code, Some(0), "{log}");
    for result in ["ok", "denied"] {
        let line = format!("audit actor=ana action=login result={result} address=127.0.0.1");
        assert_eq!(log.matches(&line).count(), 1, "{log}");
    }
}

#[test]
fn serve_ends_with_0_on_sigint() {
    let env = Env::new("listen: 127.0.0.1:0\n");
    assert_eq!(code(&env.add("ana", PASSWORD)), 0);
    assert_eq!(Served::start(&env).stop("-INT").0, Some(0));
}

#[test]
fn serve_refuses_an_address_in_use() {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = taken.local_addr().unwrap().to_string();
    let env = Env::new(&format!("listen: {address}\n"));
    assert_eq!(code(&env.add("ana", PASSWORD)), 0);
    let o = env.run(&["serve"], "");
    // Not 2: another process may let go of it, so systemd should try again.
    assert_eq!(code(&o), 1, "{}", stderr(&o));
    assert!(stderr(&o).contains(&address), "{}", stderr(&o));
}

#[test]
fn serve_refuses_tls_files_it_cannot_use() {
    let env = Env::new("");
    let [cert, key, other] =
        ["tls/cert.pem", "tls/key.pem", "tls/other.pem"].map(|n| env.state.join(n));
    let text = format!(
        "state_dir: {}\nlisten: 127.0.0.1:0\ntls:\n  cert: {}\n  key: {}\n",
        env.state.display(),
        cert.display(),
        key.display()
    );
    std::fs::write(&env.config, text).unwrap();
    assert_eq!(code(&env.add("ana", PASSWORD)), 0);
    let refused = |file: &Path, why: &str| {
        let o = env.run(&["serve"], "");
        assert_eq!(code(&o), 2, "{}", stderr(&o));
        assert!(
            stderr(&o).contains(file.to_str().unwrap()),
            "{}",
            stderr(&o)
        );
        assert!(stderr(&o).contains(why), "{}", stderr(&o));
    };
    let create = ["cert", "create", "--host", "gw"];
    refused(&cert, "No such file");
    assert_eq!(code(&env.run(&create, "")), 0);
    std::fs::rename(&key, &other).unwrap();
    refused(&key, "No such file");
    std::fs::write(&key, "not a key").unwrap();
    std::fs::set_permissions(&key, Permissions::from_mode(0o600)).unwrap();
    refused(&key, "private key");

    // The key of another certificate.
    std::fs::remove_file(&key).unwrap();
    std::fs::rename(&cert, env.state.join("tls/first.pem")).unwrap();
    assert_eq!(code(&env.run(&create, "")), 0);
    let second = std::fs::read(&key).unwrap();
    std::fs::copy(&other, &key).unwrap();
    refused(&key, cert.to_str().unwrap());
    std::fs::write(&key, second).unwrap();

    for (mode, ok) in [(0o604, false), (0o602, false), (0o640, true)] {
        std::fs::set_permissions(&key, Permissions::from_mode(mode)).unwrap();
        if ok {
            Served::start(&env).stop("-TERM");
        } else {
            refused(&key, "other users");
        }
    }
    std::fs::write(&cert, "").unwrap();
    refused(&cert, "certificate");
}

/// Settings that listen on `port`, which `health` reads from there. With port 0 the service takes a
/// free one, so that no other test can get there first.
fn with_port(env: &Env, tls: bool, port: u16) {
    let state = env.state.display();
    let mut text = format!("state_dir: {state}\nlisten: 0.0.0.0:{port}\nhosts: [gw]\n");
    if tls {
        text += &format!("tls: {{cert: {state}/tls/cert.pem, key: {state}/tls/key.pem}}\n");
    } else {
        text = text.replace("0.0.0.0", "127.0.0.1");
    }
    std::fs::write(&env.config, text).unwrap();
}

#[test]
fn health_asks_the_running_service() {
    for tls in [false, true] {
        let env = Env::new("");
        let free = TcpListener::bind("127.0.0.1:0").unwrap();
        with_port(&env, tls, free.local_addr().unwrap().port());
        assert_eq!(code(&env.add("ana", PASSWORD)), 0);
        let create = ["cert", "create", "--host", "gw"];
        assert_eq!(code(&env.run(&create, "")), 0);

        let o = env.run(&["health"], "");
        assert_eq!(code(&o), 1, "nothing runs: {}", stderr(&o));

        drop(free);
        with_port(&env, tls, 0);
        let served = Served::start(&env);
        let port = served.address.rsplit(':').next().unwrap().parse().unwrap();
        with_port(&env, tls, port);
        let o = env.run(&["health"], "");
        assert_eq!(code(&o), 0, "tls {tls}: {}", stderr(&o));

        if tls {
            // Another service with another certificate at this address is not this one.
            std::fs::remove_dir_all(env.state.join("tls")).unwrap();
            assert_eq!(code(&env.run(&create, "")), 0);
            let o = env.run(&["health"], "");
            assert_eq!(code(&o), 1, "{}", stderr(&o));
            assert!(stderr(&o).contains("certificate"), "{}", stderr(&o));
        }
        served.stop("-TERM");
    }
}

#[test]
fn health_fails_when_the_answer_does_not_come_or_is_not_200() {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let env = Env::new(&format!("listen: {}\n", taken.local_addr().unwrap()));
    let answers = std::thread::spawn(move || {
        let (mut stream, _) = taken.accept().unwrap();
        let _ = stream.read(&mut [0; 1024]).unwrap();
        stream
            .write_all(b"HTTP/1.1 500 Internal Server Error\r\n\r\n")
            .unwrap();
        drop(stream);
        // The second one gets no answer.
        let (stream, _) = taken.accept().unwrap();
        std::thread::sleep(Duration::from_secs(8));
        drop(stream);
    });
    let o = env.run(&["health"], "");
    assert_eq!(code(&o), 1, "{}", stderr(&o));
    assert!(stderr(&o).contains("500"), "{}", stderr(&o));
    let started = Instant::now();
    let o = env.run(&["health"], "");
    assert_eq!(code(&o), 1, "{}", stderr(&o));
    assert!(started.elapsed() < Duration::from_secs(6));
    answers.join().unwrap();
}

/// An administrator's shell has no `$STATE_DIRECTORY`, so the printed command needs the key.
#[test]
fn serve_says_when_state_dir_is_known_only_to_the_service() {
    let env = Env::new("");
    std::fs::write(&env.config, "listen: 127.0.0.1:8443\n").unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_heptgon-ui"))
        .args(["serve", "--config"])
        .arg(&env.config)
        .env("STATE_DIRECTORY", &env.state)
        .output()
        .unwrap();
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(
        stderr(&o).contains("set `state_dir` in the settings file"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn cert_create_writes_a_key_with_0600_and_prints_the_sha256_fingerprint() {
    let env = Env::new("");
    let args = ["cert", "create", "--host", "gw.example", "--host", "[::1]"];
    let o = env.run(&args, "");
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let cert = env.state.join("tls/cert.pem");
    let key = env.state.join("tls/key.pem");
    assert_eq!(mode(&key), 0o600);
    assert!(
        std::fs::read_to_string(&key)
            .unwrap()
            .contains("PRIVATE KEY")
    );
    assert!(
        std::fs::read_to_string(&cert)
            .unwrap()
            .contains("CERTIFICATE")
    );
    let out = stdout(&o);
    let printed = out
        .lines()
        .find_map(|l| l.strip_prefix("SHA-256 fingerprint: "))
        .unwrap();
    assert_eq!(printed.split(':').count(), 32, "{printed}");
    let yaml = format!(
        "tls:\n  cert: \"{}\"\n  key: \"{}\"\n",
        cert.display(),
        key.display()
    );
    assert!(out.contains(&yaml), "{out}");
    assert_eq!(std::fs::read_dir(env.state.join("tls")).unwrap().count(), 2);
    // Where openssl is installed, it must agree on the fingerprint.
    let openssl = Command::new("openssl")
        .args(["x509", "-noout", "-fingerprint", "-sha256", "-in"])
        .arg(&cert)
        .output();
    if let Ok(o) = openssl {
        assert!(stdout(&o).contains(printed), "{}", stdout(&o));
    }
}

#[test]
fn existing_files_are_not_overwritten() {
    for existing in ["cert.pem", "key.pem"] {
        let env = Env::new("");
        let tls = env.state.join("tls");
        std::fs::create_dir(&tls).unwrap();
        std::fs::write(tls.join(existing), "mine").unwrap();
        let o = env.run(&["cert", "create", "--host", "gw"], "");
        assert_eq!(code(&o), 1);
        assert!(stderr(&o).contains("exists"), "{}", stderr(&o));
        assert_eq!(std::fs::read_to_string(tls.join(existing)).unwrap(), "mine");
        assert_eq!(std::fs::read_dir(&tls).unwrap().count(), 1);
    }
}

#[test]
fn cert_create_uses_the_tls_paths_of_the_settings() {
    let env = Env::new("");
    let cert = env.dir.path().join("a/b/c.pem");
    let key = env.dir.path().join("k/k.pem");
    let mut text = std::fs::read_to_string(&env.config).unwrap();
    text += &format!(
        "tls:\n  cert: {}\n  key: {}\n",
        cert.display(),
        key.display()
    );
    std::fs::write(&env.config, text).unwrap();
    let o = env.run(&["cert", "create", "--host", "gw"], "");
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(!stdout(&o).contains("tls:"), "{}", stdout(&o));
    assert!(cert.exists());
    assert_eq!(mode(&key), 0o600);
    assert!(!env.state.join("tls").exists());
}

#[test]
fn cert_create_refuses_a_bad_host() {
    let env = Env::new("");
    for bad in ["", "gw:8443", "a b", "https://gw"] {
        let o = env.run(&["cert", "create", "--host", bad], "");
        assert_eq!(code(&o), 1, "{bad}");
    }
    assert!(!env.state.join("tls").exists());
}

fn is_root() -> bool {
    std::fs::metadata("/proc/self").unwrap().uid() == 0
}

/// The owner of the state directory in a run as root.
const SERVICE: u32 = 12345;

/// The service user owns `state_dir` and can put a link in it. As root the target belongs to
/// root; otherwise it is only read-only. Both must end with the path named and nothing written.
#[test]
fn cert_create_does_not_write_where_the_owner_of_the_state_dir_cannot() {
    let env = Env::new("");
    let target = env.dir.path().join("target");
    std::fs::create_dir(&target).unwrap();
    let mode = if is_root() { 0o755 } else { 0o555 };
    std::fs::set_permissions(&target, Permissions::from_mode(mode)).unwrap();
    let tls = env.state.join("tls");
    std::os::unix::fs::symlink(&target, &tls).unwrap();
    if is_root() {
        std::os::unix::fs::chown(&env.state, Some(SERVICE), Some(SERVICE)).unwrap();
    }
    let mut text = std::fs::read_to_string(&env.config).unwrap();
    text += &format!(
        "tls:\n  cert: {0}/cert.pem\n  key: {0}/key.pem\n",
        tls.display()
    );
    std::fs::write(&env.config, text).unwrap();
    let o = env.run(&["cert", "create", "--host", "gw"], "");
    assert_eq!(code(&o), 1, "{}", stderr(&o));
    assert!(stderr(&o).contains("tls/key.pem"), "{}", stderr(&o));
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
}

/// The values of one line of a `/proc/<pid>/status`.
fn status_field(status: &str, name: &str) -> Vec<String> {
    let line = status.lines().find_map(|l| l.strip_prefix(name)).unwrap();
    line.split_whitespace().map(String::from).collect()
}

/// The status of the process whose parent is `parent`.
fn status_of_the_child_of(parent: u32) -> Option<String> {
    let parent = vec![parent.to_string()];
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| std::fs::read_to_string(entry.ok()?.path().join("status")).ok())
        .find(|status| status_field(status, "PPid:") == parent)
}

#[test]
fn root_runs_the_command_in_a_process_of_the_owner_of_the_state_dir() {
    if !is_root() {
        // Written directly, so that the test harness does not hide it.
        let _ = writeln!(std::io::stderr(), "SKIPPED: needs root (user switch)");
        return;
    }
    let env = Env::new("listen: 127.0.0.1:0\n");
    std::os::unix::fs::chown(&env.state, Some(SERVICE), Some(SERVICE)).unwrap();
    assert_eq!(code(&env.add("ana", PASSWORD)), 0);
    // Started with supplementary groups, to see that they are gone afterwards.
    let mut root = Command::new("setpriv")
        .args(["--groups", "4,100", "--", env!("CARGO_BIN_EXE_heptgon-ui")])
        .args(["serve", "--config"])
        .arg(&env.config)
        .env_remove("RUST_LOG")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The log of the other process arrives through root's one.
    let mut log = BufReader::new(root.stderr.take().unwrap());
    let mut line = String::new();
    log.read_line(&mut line).unwrap();
    assert!(line.contains("web UI listening"), "{line}");

    let status = status_of_the_child_of(root.id()).expect("no other process");
    let all = vec![SERVICE.to_string(); 4];
    assert_eq!(status_field(&status, "Uid:"), all);
    assert_eq!(status_field(&status, "Gid:"), all);
    assert_eq!(status_field(&status, "Groups:"), Vec::<String>::new());
    // A session of its own has no controlling terminal.
    let pid = status_field(&status, "Pid:");
    assert_eq!(status_field(&status, "NSsid:"), pid);

    // It ends with root's process.
    root.kill().unwrap();
    root.wait().unwrap();
    let path = format!("/proc/{}/status", pid[0]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while let Ok(status) = std::fs::read_to_string(&path) {
        if status_field(&status, "State:")[0] == "Z" {
            break;
        }
        assert!(Instant::now() < deadline, "still running:\n{status}");
        std::thread::sleep(Duration::from_millis(10));
    }

    // A process that is still root after the switch stops instead of trying again.
    let o = Command::new(env!("CARGO_BIN_EXE_heptgon-ui"))
        .args(["user", "list", "--config"])
        .arg(&env.config)
        .env("HEPTGON_UI_SWITCHED", "1")
        .output()
        .unwrap();
    assert_eq!(code(&o), 1, "{}", stderr(&o));
}

/// Run the test binary as root to check the switch of user; otherwise it only checks that
/// nothing gets another owner.
#[test]
fn files_created_by_root_belong_to_the_owner_of_the_state_dir() {
    let env = Env::new("");
    let mine = std::fs::metadata(&env.state).unwrap().uid();
    let owner = if mine == 0 { SERVICE } else { mine };
    if mine == 0 {
        std::os::unix::fs::chown(&env.state, Some(owner), Some(owner)).unwrap();
    }
    assert_eq!(code(&env.add("ana", PASSWORD)), 0);
    assert_eq!(code(&env.run(&["cert", "create", "--host", "gw"], "")), 0);
    let gid = std::fs::metadata(&env.state).unwrap().gid();
    for name in [
        "users.json",
        "users.lock",
        "tls",
        "tls/cert.pem",
        "tls/key.pem",
    ] {
        let m = std::fs::metadata(env.state.join(name)).unwrap();
        assert_eq!((m.uid(), m.gid()), (owner, gid), "{name}");
    }
}

#[test]
fn setup_is_for_root() {
    let env = Env::new("config_file: /nonexistent/heptgon.yaml\n");
    let root = std::fs::metadata(env.dir.path()).unwrap().uid() == 0;
    for args in [&["setup"][..], &["setup", "--undo"]] {
        let o = env.run(args, "");
        // Run by root it fails too: there are no accounts or no such directory.
        assert_eq!(code(&o), 1, "{}", stderr(&o));
        if !root {
            assert!(stderr(&o).contains("run it as root"), "{}", stderr(&o));
        }
    }
}
