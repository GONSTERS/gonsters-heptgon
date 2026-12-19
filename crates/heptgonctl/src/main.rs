//! `heptgonctl`: the Heptgon command-line management tool.
//!
//! Phase 1: `validate` and `schema` (FR-M01). `status` follows with the API (FR-M04).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use heptgon_config::Config;

/// Heptgon command-line management tool.
#[derive(Debug, Parser)]
#[command(name = "heptgonctl", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Check a config file offline and list every problem. Exit 0 if valid, 2 if not.
    Validate {
        /// Path to the YAML config file.
        file: PathBuf,
        /// Also resolve secret references (environment variables, secret files).
        #[arg(long)]
        check_secrets: bool,
    },
    /// Print the JSON Schema of the config file.
    Schema,
    /// Ask the running daemon for its status. Exit 0 if ok, 3 if degraded, 1 if unreachable.
    Status {
        /// Config file of the daemon: gives the API address and the token file.
        #[arg(short, long, value_name = "FILE")]
        config: Option<PathBuf>,
        /// API address (loopback only). Default 127.0.0.1:8080.
        #[arg(long)]
        addr: Option<SocketAddr>,
        /// File that holds the API token.
        #[arg(long, value_name = "FILE")]
        token_file: Option<PathBuf>,
        /// Print the raw JSON answer.
        #[arg(long)]
        json: bool,
    },
}

/// Exit code for an invalid configuration.
const EXIT_CONFIG: u8 = 2;
/// Exit code when the daemon answers but is not healthy.
const EXIT_DEGRADED: u8 = 3;

/// One blocking `GET` over plain HTTP. Only loopback is allowed, because the token travels in
/// the clear (TLS for the API is Phase 2).
fn http_get(addr: SocketAddr, path: &str, token: &str) -> Result<(u16, String), String> {
    if !addr.ip().is_loopback() {
        return Err(format!(
            "{addr} is not a loopback address; the token is never sent over the network"
        ));
    }
    let timeout = Duration::from_secs(5);
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("cannot reach the daemon at {addr}: {}", e.kind()))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("cannot send the request: {}", e.kind()))?;
    let mut raw = String::new();
    stream
        .read_to_string(&mut raw)
        .map_err(|e| format!("cannot read the answer: {}", e.kind()))?;
    let (head, body) = raw
        .split_once("\r\n\r\n")
        .ok_or("the daemon sent a malformed answer")?;
    let code = head
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or("the daemon sent a malformed status line")?;
    Ok((code, body.to_owned()))
}

fn text<'a>(v: &'a serde_json::Value, key: &str) -> &'a str {
    v.get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or("?")
}

fn render_status(report: &serde_json::Value, out: &mut dyn Write) {
    let _ = writeln!(
        out,
        "node {}  version {}  epoch {}  started {}  status {}",
        text(report, "node"),
        text(report, "version"),
        text(report, "epoch"),
        text(report, "started"),
        text(report, "status"),
    );
    let _ = writeln!(out, "connections:");
    for c in report
        .get("connections")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
    {
        let code = c
            .get("error_code")
            .and_then(|v| v.as_str())
            .map_or(String::new(), |e| format!("  error {e}"));
        let _ = writeln!(
            out,
            "  {:<16} {:<12} since {}  points {}{code}",
            text(c, "id"),
            text(c, "state"),
            text(c, "since"),
            c.get("points")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
        );
    }
    let _ = writeln!(out, "sinks:");
    for s in report
        .get("sinks")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
    {
        let up = s
            .get("connected")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let err = s
            .get("last_error")
            .and_then(|v| v.as_str())
            .map_or(String::new(), |e| format!("  last error: {e}"));
        let _ = writeln!(
            out,
            "  {:<16} {:<12} connects {}  published {}{err}",
            text(s, "id"),
            if up { "connected" } else { "disconnected" },
            s.get("connects")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
            s.get("published")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
        );
    }
}

fn status(
    config: Option<&PathBuf>,
    addr: Option<SocketAddr>,
    token_file: Option<&PathBuf>,
    json: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let (mut bind, mut token_path) = (
        SocketAddr::from(([127, 0, 0, 1], 8080)),
        PathBuf::from("heptgon-api-token"),
    );
    if let Some(file) = config {
        match Config::load(file) {
            Ok(c) => {
                bind = c.node.api.bind;
                token_path = c.node.api.token_path();
            }
            Err(e) => {
                let _ = writeln!(err, "{e}");
                return EXIT_CONFIG;
            }
        }
    }
    let bind = addr.unwrap_or(bind);
    let token_path = token_file.cloned().unwrap_or(token_path);
    let token = match std::fs::read_to_string(&token_path) {
        Ok(t) => t.trim().to_owned(),
        Err(e) => {
            let _ = writeln!(
                err,
                "cannot read the token file {}: {}",
                token_path.display(),
                e.kind()
            );
            return 1;
        }
    };
    let (code, body) = match http_get(bind, "/v1/status", &token) {
        Ok(r) => r,
        Err(e) => {
            let _ = writeln!(err, "{e}");
            return 1;
        }
    };
    if code != 200 {
        let _ = writeln!(
            err,
            "the daemon answered HTTP {code}{}",
            if code == 401 { " (wrong token?)" } else { "" }
        );
        return 1;
    }
    let Ok(report) = serde_json::from_str::<serde_json::Value>(&body) else {
        let _ = writeln!(err, "the daemon sent an answer that is not JSON");
        return 1;
    };
    if json {
        let _ = writeln!(out, "{body}");
    } else {
        render_status(&report, out);
    }
    if text(&report, "status") == "ok" {
        0
    } else {
        EXIT_DEGRADED
    }
}

fn run(cli: &Cli, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    match &cli.command {
        Command::Status {
            config,
            addr,
            token_file,
            json,
        } => status(config.as_ref(), *addr, token_file.as_ref(), *json, out, err),
        Command::Schema => {
            let _ = out.write_all(heptgon_config::json_schema().as_bytes());
            0
        }
        Command::Validate {
            file,
            check_secrets,
        } => match Config::load(file) {
            Err(e) => {
                let _ = writeln!(err, "{e}");
                EXIT_CONFIG
            }
            Ok(config) => {
                let mut failed = false;
                if *check_secrets {
                    for sink in &config.sinks {
                        if let Some(Err(e)) = sink.password.as_ref().map(|p| p.resolve()) {
                            let _ = writeln!(err, "sink '{}': password: {e}", sink.id);
                            failed = true;
                        }
                    }
                }
                if failed {
                    return EXIT_CONFIG;
                }
                let points: usize = config.connections.iter().map(|c| c.points.len()).sum();
                let _ = writeln!(
                    out,
                    "{}: ok ({} sink(s), {} connection(s), {points} point(s))",
                    file.display(),
                    config.sinks.len(),
                    config.connections.len(),
                );
                0
            }
        },
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    ExitCode::from(run(&cli, &mut std::io::stdout(), &mut std::io::stderr()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn exec(args: &[&str]) -> (u8, String, String) {
        let cli = Cli::try_parse_from(args).unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(&cli, &mut out, &mut err);
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    fn example() -> String {
        format!(
            "{}/../../examples/sim-demo.yaml",
            env!("CARGO_MANIFEST_DIR")
        )
    }

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn validates_the_example() {
        let (code, out, err) = exec(&["heptgonctl", "validate", &example()]);
        assert_eq!((code, err.as_str()), (0, ""));
        assert!(
            out.contains(": ok (1 sink(s), 1 connection(s), 4 point(s))"),
            "{out}"
        );
    }

    #[test]
    fn invalid_file_exits_2_with_all_problems() {
        let dir = std::env::temp_dir().join(format!("heptgonctl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bad.yaml");
        let text = std::fs::read_to_string(example())
            .unwrap()
            .replace("qos: 1", "qos: 7")
            .replace("type: bool", "type: boolx");
        std::fs::write(&path, text).unwrap();
        let (code, out, err) = exec(&["heptgonctl", "validate", path.to_str().unwrap()]);
        assert_eq!(code, 2);
        assert_eq!(out, "");
        assert!(err.contains("2 problems"), "{err}");
        assert!(err.contains("sinks[0].qos"), "{err}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_file_exits_2() {
        let (code, _, err) = exec(&["heptgonctl", "validate", "/nonexistent/x.yaml"]);
        assert_eq!(code, 2);
        assert!(err.contains("cannot open"), "{err}");
    }

    #[test]
    fn check_secrets_reports_unset_variable() {
        let dir = std::env::temp_dir().join(format!("heptgonctl-s-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.yaml");
        let text = std::fs::read_to_string(example()).unwrap().replace(
            "    qos: 1",
            "    qos: 1\n    username: u\n    password: ${env:HEPTGON_CTL_TEST_UNSET}",
        );
        std::fs::write(&path, text).unwrap();
        let p = path.to_str().unwrap();
        assert_eq!(exec(&["heptgonctl", "validate", p]).0, 0);
        let (code, _, err) = exec(&["heptgonctl", "validate", p, "--check-secrets"]);
        assert_eq!(code, 2);
        assert!(err.contains("HEPTGON_CTL_TEST_UNSET"), "{err}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A one-shot fake daemon: answers the next request with `status` and `body`.
    fn fake_daemon(status: &str, body: &str) -> (SocketAddr, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let answer = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let handle = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 2048];
            let n = s.read(&mut buf).unwrap();
            s.write_all(answer.as_bytes()).unwrap();
            String::from_utf8_lossy(&buf[..n]).into_owned()
        });
        (addr, handle)
    }

    const REPORT: &str = r#"{"status":"ok","node":"edge-01","version":"0.1.0","epoch":"9f3c2a1b4d5e6f70","started":"2026-12-19T00:00:00.000Z","connections":[{"id":"sim01","state":"online","since":"2026-12-19T00:00:01.000Z","error_code":null,"points":4}],"sinks":[{"id":"json-uns","connected":true,"connects":1,"published":42,"last_error":null}]}"#;

    fn token_file(name: &str, token: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("heptgonctl-{name}-{}", std::process::id()));
        std::fs::write(&path, format!("{token}\n")).unwrap();
        path
    }

    #[test]
    fn status_prints_the_report_and_sends_the_token() {
        let (addr, daemon) = fake_daemon("200 OK", REPORT);
        let token = token_file("ok", "tok123");
        let (code, out, err) = exec(&[
            "heptgonctl",
            "status",
            "--addr",
            &addr.to_string(),
            "--token-file",
            token.to_str().unwrap(),
        ]);
        assert_eq!((code, err.as_str()), (0, ""));
        assert!(out.contains("node edge-01  version 0.1.0"), "{out}");
        assert!(
            out.contains("sim01") && out.contains("online") && out.contains("points 4"),
            "{out}"
        );
        assert!(
            out.contains("json-uns") && out.contains("connected") && out.contains("published 42"),
            "{out}"
        );
        let request = daemon.join().unwrap();
        assert!(request.starts_with("GET /v1/status HTTP/1.1"), "{request}");
        assert!(
            request.contains("Authorization: Bearer tok123"),
            "{request}"
        );
        std::fs::remove_file(token).unwrap();
    }

    #[test]
    fn status_exits_3_when_degraded_and_prints_json_on_request() {
        let degraded = REPORT.replace("\"status\":\"ok\"", "\"status\":\"degraded\"");
        let (addr, daemon) = fake_daemon("200 OK", &degraded);
        let token = token_file("deg", "t");
        let (code, out, _) = exec(&[
            "heptgonctl",
            "status",
            "--json",
            "--addr",
            &addr.to_string(),
            "--token-file",
            token.to_str().unwrap(),
        ]);
        assert_eq!(code, 3);
        assert_eq!(out.trim(), degraded);
        daemon.join().unwrap();
        std::fs::remove_file(token).unwrap();
    }

    #[test]
    fn status_fails_clearly_on_401_unreachable_and_missing_token() {
        let (addr, daemon) = fake_daemon("401 Unauthorized", r#"{"error":"x"}"#);
        let token = token_file("bad", "wrong");
        let (code, _, err) = exec(&[
            "heptgonctl",
            "status",
            "--addr",
            &addr.to_string(),
            "--token-file",
            token.to_str().unwrap(),
        ]);
        assert_eq!(code, 1);
        assert!(
            err.contains("HTTP 401") && err.contains("wrong token"),
            "{err}"
        );
        assert!(
            !err.contains("wrong\n") && !err.contains("Bearer"),
            "the token must not be echoed: {err}"
        );
        daemon.join().unwrap();

        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let (code, _, err) = exec(&[
            "heptgonctl",
            "status",
            "--addr",
            &closed.to_string(),
            "--token-file",
            token.to_str().unwrap(),
        ]);
        assert_eq!(code, 1);
        assert!(err.contains("cannot reach the daemon"), "{err}");

        let (code, _, err) = exec(&["heptgonctl", "status", "--token-file", "/nonexistent/token"]);
        assert_eq!(code, 1);
        assert!(err.contains("cannot read the token file"), "{err}");
        std::fs::remove_file(token).unwrap();
    }

    #[test]
    fn status_never_sends_the_token_to_a_non_loopback_address() {
        let token = token_file("remote", "secret");
        let (code, _, err) = exec(&[
            "heptgonctl",
            "status",
            "--addr",
            "10.0.0.5:8080",
            "--token-file",
            token.to_str().unwrap(),
        ]);
        assert_eq!(code, 1);
        assert!(err.contains("not a loopback address"), "{err}");
        std::fs::remove_file(token).unwrap();
    }

    #[test]
    fn schema_prints_json() {
        let (code, out, _) = exec(&["heptgonctl", "schema"]);
        assert_eq!(code, 0);
        assert!(out.starts_with('{') && out.ends_with("}\n"));
    }
}
