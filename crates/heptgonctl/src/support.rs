//! `support-bundle` (FR-M09): the state of a gateway in one file. No secret and no point value:
//! the API gives secrets as references only, and values are not asked for.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::{Api, call, http_call, resolve};

/// Takes `user:password@` out of every URL in a text: an error of a broker or a log line may
/// repeat one.
fn without_userinfo(text: &str) -> String {
    let mut parts = text.split("://");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let end = part
            .find(|c: char| matches!(c, '/' | '?' | '#' | '"') || c.is_whitespace())
            .unwrap_or(part.len());
        let host = part[..end].rfind('@').map_or(0, |at| at + 1);
        out.push_str("://");
        out.push_str(&part[host..]);
    }
    out
}

fn scrub(value: &mut Value) {
    match value {
        Value::String(text) if text.contains("://") => *text = without_userinfo(text),
        Value::Array(items) => items.iter_mut().for_each(scrub),
        Value::Object(fields) => fields.values_mut().for_each(scrub),
        _ => {}
    }
}

/// One answer of the daemon, or why there is none.
fn ask(api: &Api, path: &str) -> Value {
    let mut why = Vec::new();
    match call(api, "GET", path, None, &[503], &mut why) {
        Ok(answer) => answer.json,
        Err(_) => json!({ "error": String::from_utf8_lossy(&why).trim() }),
    }
}

/// The metrics are text, not JSON.
fn metrics(api: &Api) -> Value {
    let mut why = Vec::new();
    let answer = resolve(api, &mut why)
        .map_err(|_| String::from_utf8_lossy(&why).trim().to_owned())
        .and_then(|(addr, token)| http_call(addr, "GET", "/metrics", &token, None));
    match answer {
        Ok((200, text)) => text.lines().collect::<Vec<_>>().into(),
        Ok((code, _)) => json!({ "error": format!("HTTP {code}") }),
        Err(e) => json!({ "error": e }),
    }
}

fn journal() -> Value {
    let run = std::process::Command::new("journalctl")
        .args([
            "-u",
            "heptgond",
            "-n",
            "1000",
            "--no-pager",
            "-o",
            "short-iso",
        ])
        .output();
    match run {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .lines()
            .collect::<Vec<_>>()
            .into(),
        Ok(o) => json!({ "error": String::from_utf8_lossy(&o.stderr).trim() }),
        Err(e) => json!({ "error": format!("journalctl: {}", e.kind()) }),
    }
}

fn host() -> Value {
    let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
    let os = read("/etc/os-release")
        .lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim_matches('"').to_owned());
    json!({
        "arch": std::env::consts::ARCH,
        "os": os,
        "kernel": read("/proc/sys/kernel/osrelease").trim(),
    })
}

pub(crate) fn bundle(
    api: &Api,
    out_file: Option<&Path>,
    logs: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let made = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let path = out_file.map_or_else(
        || PathBuf::from(format!("heptgon-support-{made}.json")),
        Path::to_owned,
    );
    // Opened first: a file that exists is refused before anything is asked.
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path);
    let mut file = match file {
        Ok(f) => f,
        Err(e) => {
            let _ = writeln!(err, "cannot create {}: {}", path.display(), e.kind());
            return 1;
        }
    };
    let problems = api.config.as_ref().map(|c| {
        heptgon_config::Config::load(c)
            .err()
            .map_or_else(String::new, |e| e.to_string())
    });
    let mut report = json!({
        "made_unix": made,
        "heptgonctl": env!("CARGO_PKG_VERSION"),
        "host": host(),
        "config_problems": problems,
        "daemon": {
            "status": ask(api, "/v1/status"),
            "readiness": ask(api, "/readyz"),
            "config": ask(api, "/v1/config"),
            "events": ask(api, "/v1/events"),
            "metrics": metrics(api),
        },
        "log": if logs { journal() } else { Value::Null },
    });
    scrub(&mut report);
    if let Err(e) = writeln!(file, "{report:#}") {
        let _ = writeln!(err, "cannot write {}: {}", path.display(), e.kind());
        return 1;
    }
    let _ = writeln!(
        out,
        "wrote {}. It has no secrets and no point values, but it does have device addresses, \
         names and the log. Read it before you send it.",
        path.display()
    );
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read as _;
    use std::os::unix::fs::PermissionsExt as _;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hg-sb-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("token"), "t").unwrap();
        dir
    }

    fn api(dir: &Path, addr: std::net::SocketAddr) -> Api {
        Api {
            config: None,
            addr: Some(addr),
            token_file: Some(dir.join("token")),
            json: false,
        }
    }

    fn run(api: &Api, file: &Path) -> (u8, Value) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = bundle(api, Some(file), false, &mut out, &mut err);
        let text = std::fs::read_to_string(file).unwrap_or_default();
        (code, serde_json::from_str(&text).unwrap_or_default())
    }

    #[test]
    fn a_dead_daemon_still_gives_a_private_file_that_is_never_overwritten() {
        let dir = dir("down");
        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let file = dir.join("b.json");
        let (code, report) = run(&api(&dir, closed), &file);
        assert_eq!(code, 0);
        let why = report["daemon"]["status"]["error"].as_str().unwrap();
        assert!(why.contains("cannot reach"), "{why}");
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(run(&api(&dir, closed), &file).0, 1, "not overwritten");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_password_in_a_url_does_not_reach_the_file() {
        let dir = dir("scrub");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(5) {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 1024]);
                let body = r#"{"last_error":"mqtt://ana:hunter2@broker:1883 refused"}"#;
                let _ = write!(stream, "HTTP/1.1 200 OK\r\n\r\n{body}");
            }
        });
        let file = dir.join("b.json");
        assert_eq!(run(&api(&dir, addr), &file).0, 0);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("mqtt://broker:1883 refused"), "{text}");
        assert!(!text.contains("hunter2"), "{text}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
