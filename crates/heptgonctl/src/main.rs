//! `heptgonctl`: the Heptgon command-line management tool.
//!
//! `validate`, `schema` and `import` work offline (FR-M01). The other commands call the daemon's local
//! API (FR-M04): `status`, `connections`, `sinks`, `test-read`, `browse`, `reload` and `config`.

mod backup;
mod discover;
mod support;

#[cfg(test)]
use std::io::Read as _;
use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use heptgon_config::Config;
use heptgon_config::catalogue::csv_field;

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
    /// List what a config publishes: topics, types and units, for those who consume the data.
    Catalogue {
        /// Path to the YAML config file.
        file: PathBuf,
        /// A CSV table, or an AsyncAPI 3.0 document.
        #[arg(long, value_enum, default_value_t = CatalogueFormat::Csv)]
        format: CatalogueFormat,
    },
    /// Turn a point list into the `points:` block of a connection, on standard output.
    Import {
        #[command(flatten)]
        source: ImportSource,
        /// Number of the data block, with --tia-db.
        #[arg(long, value_name = "N", requires = "tia_db")]
        db_number: Option<u16>,
    },
    /// Ask the running daemon for its status. Exit 0 if ok, 3 if degraded, 1 if unreachable.
    Status {
        #[command(flatten)]
        api: Api,
    },
    /// List the connections of the running daemon, or show one.
    Connections {
        /// Connection id. Without it all connections are listed.
        id: Option<String>,
        #[command(flatten)]
        api: Api,
    },
    /// How well each point was read since the daemon started, as CSV: for a handover record.
    Quality {
        #[command(flatten)]
        api: Api,
    },
    /// List the sinks of the running daemon, or show one (with its queue).
    Sinks {
        /// Sink id. Without it all sinks are listed.
        id: Option<String>,
        #[command(flatten)]
        api: Api,
    },
    /// Read points of a connection once, read-only. Nothing is published. Exit 3 if a point is not good.
    TestRead {
        /// Connection id.
        id: String,
        /// Point paths. Without them the first 50 points are read.
        points: Vec<String>,
        #[command(flatten)]
        api: Api,
    },
    /// Ask every connection's device what it is, read-only, and print CSV.
    Inventory {
        #[command(flatten)]
        api: Api,
    },
    /// Look for devices on a private network, slowly and read-only, and print CSV.
    Discover {
        /// One address or a network, at most /24: 192.168.1.0/24.
        target: String,
        /// Look only for these. Default: all.
        #[arg(long, value_enum, value_delimiter = ',')]
        protocol: Vec<discover::Protocol>,
        /// A port other than the usual one, for example modbus=1502. Repeat for more.
        #[arg(long, value_name = "PROTOCOL=PORT", value_parser = discover::port_override)]
        port: Vec<(discover::Protocol, u16)>,
        /// Pause before each connection, in milliseconds.
        #[arg(long, default_value_t = 500, value_parser = clap::value_parser!(u64).range(100..=60_000))]
        delay_ms: u64,
        /// Longest wait for a connection or an answer, in milliseconds.
        #[arg(long, default_value_t = 1000, value_parser = clap::value_parser!(u64).range(100..=10_000))]
        timeout_ms: u64,
    },
    /// List the variables of a connection's source (OPC UA), read-only. Exit 1 if the connector cannot browse.
    Browse {
        /// Connection id.
        id: String,
        #[command(flatten)]
        api: Api,
    },
    /// Make the running daemon re-read its config file. Exit 2 if the file is invalid, 1 if refused.
    Reload {
        #[command(flatten)]
        api: Api,
    },
    /// Write the state of the gateway to one file for support. No secrets, no point values.
    SupportBundle {
        /// File to write. It must not exist. Default: heptgon-support-<time>.json.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
        /// Leave the log of heptgond out.
        #[arg(long)]
        no_logs: bool,
        #[command(flatten)]
        api: Api,
    },
    /// Write the config and the web UI files to one tar archive, keys and passwords included.
    Backup {
        /// Archive to write. It must not exist.
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
        /// Directory to take, instead of /etc/heptgon, /etc/heptgon-ui and /var/lib/heptgon-ui.
        #[arg(long = "dir", value_name = "DIR")]
        dirs: Vec<PathBuf>,
    },
    /// Show the config the daemon runs with. Secrets appear as references, never as values.
    Config {
        #[command(flatten)]
        api: Api,
    },
}

/// Where `import` reads from.
#[derive(Debug, clap::Args)]
#[group(required = true, multiple = false)]
struct ImportSource {
    /// CSV file with a header row: path, address, type and optional columns (docs/config.md).
    #[arg(long, value_name = "FILE")]
    csv: Option<PathBuf>,
    /// PLC tag table exported from TIA Portal as .sdf or .xlsx (S7).
    #[arg(long, value_name = "FILE")]
    tia_tags: Option<PathBuf>,
    /// Source of a data block with standard access, from TIA Portal (S7). Needs --db-number.
    #[arg(long, value_name = "FILE", requires = "db_number")]
    tia_db: Option<PathBuf>,
}

/// The `points:` block of an import. What was left out goes to `err`.
fn import(
    source: &ImportSource,
    db_number: Option<u16>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let Some(path) = [&source.csv, &source.tia_tags, &source.tia_db]
        .into_iter()
        .find_map(Option::as_ref)
    else {
        return EXIT_CONFIG;
    };
    let excel = source.tia_tags.is_some()
        && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("xlsx"));
    let block = std::fs::read(path)
        .map_err(|e| e.kind().to_string())
        .and_then(|bytes| {
            let text = if excel {
                String::new()
            } else {
                String::from_utf8(bytes.clone()).map_err(|_| "not a UTF-8 text".to_owned())?
            };
            let found = if excel {
                heptgon_config::tia::workbook(&bytes)?
            } else if source.tia_tags.is_some() {
                heptgon_config::tia::tags(&text)?
            } else if source.tia_db.is_some() {
                heptgon_config::tia::data_block(&text, db_number.unwrap_or_default())?
            } else {
                return heptgon_config::csv::points_yaml(&text);
            };
            for skipped in &found.skipped {
                let _ = writeln!(err, "skipped: {}", printable(skipped));
            }
            heptgon_config::csv::points_yaml(&found.csv)
        });
    match block {
        Ok(block) => {
            let _ = out.write_all(block.as_bytes());
            0
        }
        Err(e) => {
            let _ = writeln!(err, "{}: {}", path.display(), printable_lines(&e));
            EXIT_CONFIG
        }
    }
}

/// How to reach the daemon's API.
#[derive(Debug, clap::Args)]
struct Api {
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
}

/// Exit code for an invalid configuration.
const EXIT_CONFIG: u8 = 2;
/// Exit code when the daemon answers but is not healthy.
const EXIT_DEGRADED: u8 = 3;

/// Most bytes of an answer of the daemon that are read.
const MAX_ANSWER: usize = 64 << 20;

/// Reads to the end, not past `most` bytes and not after `until`: whatever holds the port need
/// not be the daemon.
fn read_answer(
    mut from: impl std::io::Read,
    most: usize,
    until: Instant,
) -> Result<String, String> {
    let (mut raw, mut chunk) = (Vec::new(), [0_u8; 16 * 1024]);
    loop {
        let n = from
            .read(&mut chunk)
            .map_err(|e| format!("cannot read the answer: {}", e.kind()))?;
        if n == 0 {
            return String::from_utf8(raw).map_err(|_| "the answer is not text".to_owned());
        }
        raw.extend_from_slice(&chunk[..n]);
        if raw.len() > most || Instant::now() > until {
            return Err("the answer is too long or too slow".to_owned());
        }
    }
}

/// [`printable`] for a text of several lines.
fn printable_lines(text: &str) -> String {
    text.lines().map(printable).collect::<Vec<_>>().join("\n")
}

/// The JSON of an answer with DEL and the C1 characters written as escapes: it means the same,
/// and a terminal does not act on it. JSON itself escapes the other control characters.
fn escape_c1(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if matches!(c, '\u{7f}'..='\u{9f}') {
            out.push_str(&format!("\\u{:04x}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

/// One blocking request over plain HTTP. Only loopback is allowed, because the token travels in
/// the clear (TLS for the API is Phase 4).
fn http_call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    token: &str,
    body: Option<&str>,
) -> Result<(u16, String), String> {
    if !addr.ip().is_loopback() {
        return Err(format!(
            "{addr} is not a loopback address; the token is never sent over the network"
        ));
    }
    let timeout = Duration::from_secs(10);
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("cannot reach the daemon at {addr}: {}", e.kind()))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let payload = body.map_or(String::new(), |b| {
        format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        )
    });
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\n{payload}Connection: close\r\n\r\n{}",
        body.unwrap_or_default()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("cannot send the request: {}", e.kind()))?;
    let raw = read_answer(stream, MAX_ANSWER, Instant::now() + 6 * timeout)?;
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
    for c in items(
        report
            .get("connections")
            .unwrap_or(&serde_json::Value::Null),
    ) {
        render_connection(c, out);
    }
    let _ = writeln!(out, "sinks:");
    for s in items(report.get("sinks").unwrap_or(&serde_json::Value::Null)) {
        render_sink(s, out);
    }
}

/// Where and how to call the daemon, resolved from the options and the config file.
fn resolve(api: &Api, err: &mut dyn Write) -> Result<(SocketAddr, String), u8> {
    let (mut bind, mut token_path) = (
        SocketAddr::from(([127, 0, 0, 1], 8080)),
        PathBuf::from("heptgon-api-token"),
    );
    if let Some(file) = &api.config {
        match Config::load(file) {
            Ok(c) => {
                bind = c.node.api.bind;
                token_path = c.node.api.token_path();
            }
            Err(e) => {
                let _ = writeln!(err, "{}", printable_lines(&e.to_string()));
                return Err(EXIT_CONFIG);
            }
        }
    }
    let bind = api.addr.unwrap_or(bind);
    let token_path = api.token_file.clone().unwrap_or(token_path);
    match std::fs::read_to_string(&token_path) {
        Ok(t) => Ok((bind, t.trim().to_owned())),
        Err(e) => {
            let _ = writeln!(
                err,
                "cannot read the token file {}: {}",
                token_path.display(),
                e.kind()
            );
            Err(1)
        }
    }
}

/// An answer of the daemon: the HTTP code, the raw body and the parsed JSON.
struct Answer {
    code: u16,
    body: String,
    json: serde_json::Value,
}

/// `text` without control characters, which could steer the terminal it is printed on.
fn printable(text: &str) -> String {
    text.replace(char::is_control, "\u{fffd}")
}

/// Every text of an answer as [`printable`]: names and errors can come from a device.
fn make_printable(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(text) => *text = printable(text),
        serde_json::Value::Array(all) => all.iter_mut().for_each(make_printable),
        serde_json::Value::Object(all) => all.values_mut().for_each(make_printable),
        _ => {}
    }
}

/// Calls the API. A non-2xx answer is printed as an error and returned as `Err(exit code)`,
/// except for the codes in `pass`, which come back as `Ok` for the caller to handle.
fn call(
    api: &Api,
    method: &str,
    path: &str,
    body: Option<&str>,
    pass: &[u16],
    err: &mut dyn Write,
) -> Result<Answer, u8> {
    let (addr, token) = resolve(api, err)?;
    let (code, body) = match http_call(addr, method, path, &token, body) {
        Ok(r) => r,
        Err(e) => {
            let _ = writeln!(err, "{e}");
            return Err(1);
        }
    };
    let Ok(mut json) = serde_json::from_str::<serde_json::Value>(&body) else {
        let _ = writeln!(
            err,
            "the daemon sent an answer that is not JSON (HTTP {code})"
        );
        return Err(1);
    };
    make_printable(&mut json);
    if !(200..300).contains(&code) && !pass.contains(&code) {
        let what = match json.get("error").and_then(serde_json::Value::as_str) {
            Some(e) => format!(": {e}"),
            None => String::new(),
        };
        let hint = if code == 401 { " (wrong token?)" } else { "" };
        let _ = writeln!(err, "the daemon answered HTTP {code}{hint}{what}");
        return Err(1);
    }
    Ok(Answer { code, body, json })
}

fn items(v: &serde_json::Value) -> impl Iterator<Item = &serde_json::Value> {
    v.as_array().into_iter().flatten()
}

fn number(v: &serde_json::Value, key: &str) -> u64 {
    v.get(key).and_then(serde_json::Value::as_u64).unwrap_or(0)
}

fn render_connection(c: &serde_json::Value, out: &mut dyn Write) {
    let code = c
        .get("error_code")
        .and_then(|v| v.as_str())
        .map_or(String::new(), |e| format!("  error {e}"));
    let _ = writeln!(
        out,
        "  {:<16} {:<12} since {}  points {}  reads {}{code}",
        text(c, "id"),
        text(c, "state"),
        text(c, "since"),
        number(c, "points"),
        number(c, "reads"),
    );
    if let Some(errors) = c.get("read_errors").and_then(|v| v.as_object()) {
        for (code, n) in errors {
            let _ = writeln!(out, "      read errors {code}: {n}");
        }
    }
}

fn render_sink(s: &serde_json::Value, out: &mut dyn Write) {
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
        "  {:<16} {:<12} connects {}  published {}  acked {}{err}",
        text(s, "id"),
        if up { "connected" } else { "disconnected" },
        number(s, "connects"),
        number(s, "published"),
        number(s, "acked"),
    );
    if let Some(sp) = s.get("sparkplug") {
        let host = match sp.get("host_online").and_then(serde_json::Value::as_bool) {
            Some(true) => "online",
            Some(false) => "offline",
            None => "-",
        };
        let _ = writeln!(
            out,
            "      sparkplug bdSeq {}  births {}  rebirths {}  ignored commands {}  host {host}{}",
            number(sp, "bd_seq"),
            number(sp, "births"),
            number(sp, "rebirths_accepted"),
            number(sp, "ignored_commands"),
            if sp
                .get("awaiting_host")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
            {
                " (waiting for it)"
            } else {
                ""
            },
        );
    }
    if let Some(q) = s.get("queue") {
        let age = q
            .get("oldest_age_ms")
            .and_then(serde_json::Value::as_u64)
            .map_or("-".to_owned(), |ms| format!("{ms} ms"));
        let _ = writeln!(
            out,
            "      queue depth {}  bytes {}  oldest {age}  replaying {}  corrupt {}",
            number(q, "depth"),
            number(q, "bytes"),
            q.get("replaying")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            number(q, "corrupt_records"),
        );
        if let Some(dropped) = q.get("dropped").and_then(|v| v.as_object()) {
            for (reason, n) in dropped.iter().filter(|(_, n)| n.as_u64() != Some(0)) {
                let _ = writeln!(out, "      dropped {reason}: {n}");
            }
        }
    }
}

fn status(api: &Api, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let a = match call(api, "GET", "/v1/status", None, &[], err) {
        Ok(a) => a,
        Err(code) => return code,
    };
    if api.json {
        let _ = writeln!(out, "{}", escape_c1(&a.body));
    } else {
        render_status(&a.json, out);
    }
    if text(&a.json, "status") == "ok" {
        0
    } else {
        EXIT_DEGRADED
    }
}

/// `quality`: one CSV line for each point.
fn quality(api: &Api, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let a = match call(api, "GET", "/v1/quality", None, &[], err) {
        Ok(a) => a,
        Err(code) => return code,
    };
    if api.json {
        let _ = writeln!(out, "{}", escape_c1(&a.body));
    } else {
        render_quality(&a.json, out);
    }
    0
}

fn render_quality(report: &serde_json::Value, out: &mut dyn Write) {
    let _ = writeln!(
        out,
        "since,connection,point,readings,good_percent,uncertain,bad,stale,outages"
    );
    // Quoted, and never taken as a formula by a spreadsheet.
    let cell = |text: String| {
        let guard = if text.starts_with(['=', '+', '-', '@']) {
            "'"
        } else {
            ""
        };
        format!("\"{guard}{}\"", text.replace('"', "\"\""))
    };
    let since = text(report, "since").to_owned();
    for p in items(&report["points"]) {
        let n = |key: &str| p[key].as_u64().unwrap_or(0);
        let (readings, uncertain, bad) = (n("readings"), n("uncertain"), n("bad"));
        let good = if readings == 0 {
            String::new()
        } else {
            let good = readings.saturating_sub(uncertain + bad);
            format!("{:.2}", good as f64 * 100.0 / readings as f64)
        };
        let _ = writeln!(
            out,
            "{since},{},{},{readings},{good},{uncertain},{bad},{},{}",
            cell(escape_c1(text(p, "connection"))),
            cell(escape_c1(text(p, "point"))),
            n("stale"),
            n("outages")
        );
    }
}

/// `connections` and `sinks`: one or all.
fn list(api: &Api, kind: &str, id: Option<&str>, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let path = id.map_or(format!("/v1/{kind}"), |i| format!("/v1/{kind}/{i}"));
    let a = match call(api, "GET", &path, None, &[], err) {
        Ok(a) => a,
        Err(code) => return code,
    };
    if api.json {
        let _ = writeln!(out, "{}", escape_c1(&a.body));
        return 0;
    }
    let one = std::slice::from_ref(&a.json);
    let rows: Vec<&serde_json::Value> = if a.json.is_array() {
        items(&a.json).collect()
    } else {
        one.iter().collect()
    };
    let _ = writeln!(out, "{kind}:");
    for r in rows {
        if kind == "connections" {
            render_connection(r, out);
        } else {
            render_sink(r, out);
        }
    }
    0
}

fn test_read(
    api: &Api,
    id: &str,
    points: &[String],
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let body = serde_json::json!({ "points": points }).to_string();
    let a = match call(
        api,
        "POST",
        &format!("/v1/connections/{id}/test-read"),
        Some(&body),
        &[],
        err,
    ) {
        Ok(a) => a,
        Err(code) => return code,
    };
    if api.json {
        let _ = writeln!(out, "{}", escape_c1(&a.body));
    }
    let mut all_good = true;
    for r in items(a.json.get("results").unwrap_or(&serde_json::Value::Null)) {
        let good = text(r, "quality") == "good";
        all_good &= good;
        if !api.json {
            let value = r
                .get("value")
                .map_or("-".to_owned(), serde_json::Value::to_string);
            let reason = r
                .get("reason")
                .and_then(|v| v.as_str())
                .map_or(String::new(), |x| format!("  ({x})"));
            let _ = writeln!(
                out,
                "  {:<24} {:<10} {value}{reason}",
                text(r, "point"),
                text(r, "quality"),
            );
        }
    }
    if all_good { 0 } else { EXIT_DEGRADED }
}

fn browse(api: &Api, id: &str, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let a = match call(
        api,
        "GET",
        &format!("/v1/connections/{id}/browse"),
        None,
        &[],
        err,
    ) {
        Ok(a) => a,
        Err(code) => return code,
    };
    if api.json {
        let _ = writeln!(out, "{}", escape_c1(&a.body));
        return 0;
    }
    for n in items(a.json.get("nodes").unwrap_or(&serde_json::Value::Null)) {
        let ty = n.get("data_type").and_then(|v| v.as_str()).unwrap_or("-");
        let _ = writeln!(
            out,
            "  {:<32} {:<10} {}",
            text(n, "address"),
            ty,
            text(n, "name")
        );
    }
    0
}

/// One CSV line for each connection: what its device says it is.
fn inventory(api: &Api, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let list = match call(api, "GET", "/v1/connections", None, &[], err) {
        Ok(a) => a,
        Err(code) => return code,
    };
    let _ = writeln!(out, "connection,vendor,model,firmware,serial,name,note");
    for connection in items(&list.json) {
        let id = text(connection, "id");
        // A connection that cannot tell is a line with a note, not the end of the list.
        let refused = [404, 409, 429, 500, 501, 502];
        let path = format!("/v1/connections/{id}/identity");
        let a = match call(api, "GET", &path, None, &refused, err) {
            Ok(a) => a,
            Err(code) => return code,
        };
        let cell = |key: &str| {
            a.json
                .get(key)
                .and_then(serde_json::Value::as_str)
                .map_or_else(String::new, csv_field)
        };
        let note = if a.code == 200 {
            String::new()
        } else {
            cell("code")
        };
        let _ = writeln!(
            out,
            "{},{},{},{},{},{},{note}",
            csv_field(id),
            cell("vendor"),
            cell("model"),
            cell("firmware"),
            cell("serial"),
            cell("name"),
        );
    }
    0
}

fn reload(api: &Api, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    // 422 carries the diagnostics of the file, so it is handled here.
    let a = match call(api, "POST", "/v1/reload", None, &[422], err) {
        Ok(a) => a,
        Err(code) => return code,
    };
    if api.json {
        let _ = writeln!(out, "{}", escape_c1(&a.body));
    }
    if a.code == 422 {
        if !api.json {
            let _ = writeln!(
                err,
                "the config file is invalid, the old config keeps running: {}",
                text(&a.json, "error")
            );
            for d in items(
                a.json
                    .get("diagnostics")
                    .unwrap_or(&serde_json::Value::Null),
            ) {
                let _ = writeln!(err, "  {}: {}", text(d, "path"), text(d, "message"));
            }
        }
        return EXIT_CONFIG;
    }
    if !api.json {
        let _ = writeln!(out, "reload: {}", text(&a.json, "result"));
        for (label, key) in [
            ("added", "added"),
            ("removed", "removed"),
            ("restarted", "restarted"),
        ] {
            let ids: Vec<&str> = items(a.json.get(key).unwrap_or(&serde_json::Value::Null))
                .filter_map(serde_json::Value::as_str)
                .collect();
            if !ids.is_empty() {
                let _ = writeln!(out, "  {label}: {}", ids.join(", "));
            }
        }
    }
    0
}

fn show_config(api: &Api, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let a = match call(api, "GET", "/v1/config", None, &[], err) {
        Ok(a) => a,
        Err(code) => return code,
    };
    let text = if api.json {
        a.body
    } else {
        serde_json::to_string_pretty(&a.json).unwrap_or(a.body)
    };
    let _ = writeln!(out, "{text}");
    0
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum CatalogueFormat {
    Csv,
    Asyncapi,
}

fn run(cli: &Cli, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    match &cli.command {
        Command::Status { api } => status(api, out, err),
        Command::Quality { api } => quality(api, out, err),
        Command::Connections { id, api } => list(api, "connections", id.as_deref(), out, err),
        Command::Sinks { id, api } => list(api, "sinks", id.as_deref(), out, err),
        Command::TestRead { id, points, api } => test_read(api, id, points, out, err),
        Command::Browse { id, api } => browse(api, id, out, err),
        Command::Inventory { api } => inventory(api, out, err),
        Command::Discover {
            target,
            protocol,
            port,
            delay_ms,
            timeout_ms,
        } => {
            let hosts = match discover::hosts(target) {
                Ok(hosts) => hosts,
                Err(e) => {
                    let _ = writeln!(err, "{e}");
                    return EXIT_CONFIG;
                }
            };
            let wanted = if protocol.is_empty() {
                &discover::Protocol::ALL[..]
            } else {
                protocol
            };
            let ports = wanted
                .iter()
                .map(|p| {
                    let chosen = port.iter().rev().find(|(q, _)| q == p);
                    (*p, chosen.map_or_else(|| p.port(), |c| c.1))
                })
                .collect();
            let search = discover::Search {
                hosts,
                ports,
                delay: Duration::from_millis(*delay_ms),
                timeout: Duration::from_millis(*timeout_ms),
            };
            discover::discover(&search, out, err)
        }
        Command::Reload { api } => reload(api, out, err),
        Command::Config { api } => show_config(api, out, err),
        Command::Backup { out: file, dirs } => backup::backup(file, dirs, out, err),
        Command::SupportBundle {
            out: file,
            no_logs,
            api,
        } => support::bundle(api, file.as_deref(), !no_logs, out, err),
        Command::Schema => {
            let _ = out.write_all(heptgon_config::json_schema().as_bytes());
            0
        }
        Command::Import { source, db_number } => import(source, *db_number, out, err),
        Command::Catalogue { file, format } => match Config::load(file) {
            Err(e) => {
                let _ = writeln!(err, "{}", printable_lines(&e.to_string()));
                EXIT_CONFIG
            }
            Ok(config) => {
                let text = match format {
                    CatalogueFormat::Csv => heptgon_config::catalogue::csv(&config),
                    CatalogueFormat::Asyncapi => heptgon_config::catalogue::asyncapi(&config),
                };
                let _ = out.write_all(text.as_bytes());
                0
            }
        },
        Command::Validate {
            file,
            check_secrets,
        } => match Config::load(file) {
            Err(e) => {
                let _ = writeln!(err, "{}", printable_lines(&e.to_string()));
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

    /// A device names its own points, so its text must not steer the operator's terminal.
    #[test]
    fn control_characters_of_a_device_do_not_reach_the_terminal() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = s.read(&mut [0; 4096]);
            let body = r#"{"nodes":[{"address":"a\u001b[2J","name":"n\u009b1m\r\nfake","data_type":"\u0007t"}]}"#;
            let _ = write!(s, "HTTP/1.1 200 OK\r\n\r\n{body}");
        });
        let token = std::env::temp_dir().join(format!("heptgonctl-token-{}", std::process::id()));
        std::fs::write(&token, "t").unwrap();
        let (code, out, err) = exec(&[
            "heptgonctl",
            "browse",
            "plc",
            "--addr",
            &addr,
            "--token-file",
            token.to_str().unwrap(),
        ]);
        std::fs::remove_file(&token).unwrap();
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("[2J"), "{out}");
        assert_eq!(out.chars().filter(|c| c.is_control()).count(), 1, "{out:?}");
    }

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn lists_what_the_example_publishes() {
        let (code, out, err) = exec(&["heptgonctl", "catalogue", &example()]);
        assert_eq!((code, err.as_str()), (0, ""));
        assert!(
            out.starts_with("data_topic,") && out.lines().count() > 1,
            "{out}"
        );
        let (code, out, _) = exec(&[
            "heptgonctl",
            "catalogue",
            &example(),
            "--format",
            "asyncapi",
        ]);
        assert!(
            code == 0 && out.contains("\"asyncapi\": \"3.0.0\""),
            "{out}"
        );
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

    /// Runs `args` against a fake daemon that answers once; returns exit code, out, err, request.
    fn against(status: &str, body: &str, args: &[&str]) -> (u8, String, String, String) {
        let (addr, daemon) = fake_daemon(status, body);
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let token = token_file(&format!("a{}", N.fetch_add(1, Ordering::Relaxed)), "tok");
        let mut full = vec!["heptgonctl"];
        full.extend_from_slice(args);
        let (a, t) = (addr.to_string(), token.to_str().unwrap().to_owned());
        full.extend_from_slice(&["--addr", &a, "--token-file", &t]);
        let (code, out, err) = exec(&full);
        let request = daemon.join().unwrap();
        std::fs::remove_file(token).unwrap();
        (code, out, err, request)
    }

    #[test]
    fn inventory_is_csv_that_no_spreadsheet_runs() {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let daemon = std::thread::spawn(move || {
            for (status, body) in [
                ("200 OK", r#"[{"id":"plc1"},{"id":"sim01"}]"#),
                (
                    "200 OK",
                    r#"{"connection":"plc1","model":"=cmd,1","firmware":"V4.5"}"#,
                ),
                (
                    "501 Not Implemented",
                    r#"{"error":"no","code":"not_supported"}"#,
                ),
            ] {
                let (mut s, _) = listener.accept().unwrap();
                let mut request = [0u8; 1024];
                let _ = s.read(&mut request).unwrap();
                write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let token = token_file("inventory", "tok");
        let (code, out, err) = exec(&[
            "heptgonctl",
            "inventory",
            "--addr",
            &addr,
            "--token-file",
            token.to_str().unwrap(),
        ]);
        daemon.join().unwrap();
        std::fs::remove_file(token).unwrap();
        assert_eq!(code, 0, "{err}");
        assert_eq!(
            out,
            "connection,vendor,model,firmware,serial,name,note\n\
             plc1,,\"'=cmd,1\",V4.5,,,\n\
             sim01,,,,,,not_supported\n"
        );
    }

    #[test]
    fn connections_and_sinks_list_and_show_one() {
        let conns = r#"[{"id":"sim01","state":"online","since":"t","error_code":null,"points":4,"reads":9,"read_errors":{"timeout":2},"samples":{}}]"#;
        let (code, out, _, req) = against("200 OK", conns, &["connections"]);
        assert_eq!(code, 0);
        assert!(req.starts_with("GET /v1/connections HTTP/1.1"), "{req}");
        assert!(out.contains("sim01") && out.contains("reads 9"), "{out}");
        assert!(out.contains("read errors timeout: 2"), "{out}");

        let sink = r#"{"id":"json-uns","connected":false,"connects":3,"published":7,"acked":5,"rejected":0,"last_error":"refused","queue":{"depth":12,"bytes":3400,"oldest_age_ms":1500,"dropped":{"size":4,"age":0},"corrupt_records":0,"replaying":true}}"#;
        let (code, out, _, req) = against("200 OK", sink, &["sinks", "json-uns"]);
        assert_eq!(code, 0);
        assert!(req.starts_with("GET /v1/sinks/json-uns HTTP/1.1"), "{req}");
        assert!(
            out.contains("disconnected") && out.contains("last error: refused"),
            "{out}"
        );
        assert!(
            out.contains("queue depth 12") && out.contains("replaying true"),
            "{out}"
        );
        assert!(
            out.contains("dropped size: 4") && !out.contains("dropped age"),
            "{out}"
        );
    }

    #[test]
    fn a_missing_connection_is_an_error_with_the_daemons_text() {
        let (code, _, err, _) = against(
            "404 Not Found",
            r#"{"error":"no connection 'x'","code":"not_found"}"#,
            &["connections", "x"],
        );
        assert_eq!(code, 1);
        assert!(
            err.contains("HTTP 404") && err.contains("no connection 'x'"),
            "{err}"
        );
    }

    #[test]
    fn test_read_posts_the_points_and_exits_3_when_one_is_not_good() {
        let body = r#"{"connection":"sim01","results":[{"point":"speed","quality":"good","value":4.5},{"point":"bad","quality":"bad","reason":"timeout"}]}"#;
        let (code, out, _, req) = against("200 OK", body, &["test-read", "sim01", "speed", "bad"]);
        assert_eq!(code, 3);
        assert!(
            req.starts_with("POST /v1/connections/sim01/test-read HTTP/1.1"),
            "{req}"
        );
        assert!(req.ends_with(r#"{"points":["speed","bad"]}"#), "{req}");
        assert!(out.contains("speed") && out.contains("4.5"), "{out}");
        assert!(out.contains("(timeout)"), "{out}");
        let good =
            r#"{"connection":"sim01","results":[{"point":"speed","quality":"good","value":1}]}"#;
        assert_eq!(against("200 OK", good, &["test-read", "sim01"]).0, 0);
    }

    #[test]
    fn browse_lists_the_nodes_and_a_501_is_an_error_with_the_daemons_text() {
        let body = r#"{"connection":"ua","nodes":[{"address":"ns=2;s=Temp","name":"Temp","data_type":null}]}"#;
        let (code, out, _, req) = against("200 OK", body, &["browse", "ua"]);
        assert_eq!(code, 0);
        assert!(
            req.starts_with("GET /v1/connections/ua/browse HTTP/1.1"),
            "{req}"
        );
        assert!(out.contains("ns=2;s=Temp") && out.contains("Temp"), "{out}");
        let (code, _, err, _) = against(
            "501 Not Implemented",
            r#"{"error":"the modbus connector cannot browse","code":"not_supported"}"#,
            &["browse", "m"],
        );
        assert_eq!(code, 1);
        assert!(err.contains("cannot browse"), "{err}");
    }

    #[test]
    fn reload_reports_the_result_and_the_diagnostics_of_an_invalid_file() {
        let ok = r#"{"result":"applied","added":["connection:b"],"removed":[],"restarted":["sink:s"],"unchanged":[]}"#;
        let (code, out, _, req) = against("200 OK", ok, &["reload"]);
        assert_eq!(code, 0);
        assert!(req.starts_with("POST /v1/reload HTTP/1.1"), "{req}");
        assert!(
            out.contains("reload: applied") && out.contains("added: connection:b"),
            "{out}"
        );
        assert!(out.contains("restarted: sink:s"), "{out}");

        let bad = r#"{"error":"invalid config","code":"reload_invalid","diagnostics":[{"path":"sinks[0].qos","message":"must be 0, 1 or 2"}]}"#;
        let (code, _, err, _) = against("422 Unprocessable Entity", bad, &["reload"]);
        assert_eq!(code, 2);
        assert!(
            err.contains("old config keeps running") && err.contains("sinks[0].qos"),
            "{err}"
        );

        let refused = r#"{"error":"node.id cannot change","code":"reload_refused"}"#;
        let (code, _, err, _) = against("409 Conflict", refused, &["reload"]);
        assert_eq!(code, 1);
        assert!(err.contains("node.id cannot change"), "{err}");
    }

    #[test]
    fn config_prints_the_effective_config() {
        let (code, out, _, req) = against("200 OK", r#"{"node":{"id":"edge-01"}}"#, &["config"]);
        assert_eq!(code, 0);
        assert!(req.starts_with("GET /v1/config HTTP/1.1"), "{req}");
        assert!(out.contains("\"id\": \"edge-01\""), "{out}");
    }

    #[test]
    fn schema_prints_json() {
        let (code, out, _) = exec(&["heptgonctl", "schema"]);
        assert_eq!(code, 0);
        assert!(out.starts_with('{') && out.ends_with("}\n"));
    }
}

#[cfg(test)]
mod answer_tests {
    use super::*;

    #[test]
    fn an_answer_is_bounded_and_prints_no_control_character() {
        let soon = Instant::now() + Duration::from_secs(5);
        assert_eq!(read_answer(&b"ok"[..], 10, soon).unwrap(), "ok");
        assert!(read_answer(std::io::repeat(b'a'), 1 << 20, soon).is_err());
        assert_eq!(escape_c1("\"a\u{9b}b\u{7f}\""), "\"a\\u009bb\\u007f\"");
        assert_eq!(printable_lines("a\u{1b}[2J\nb"), "a\u{fffd}[2J\nb");
    }

    #[test]
    fn the_quality_report_is_csv_that_a_spreadsheet_does_not_run() {
        let report = serde_json::json!({
            "since": "2026-01-01T00:00:00.000Z",
            "points": [
                {"connection": "c", "point": "=1+1", "readings": 8, "uncertain": 1, "bad": 1, "stale": 0, "outages": 1},
                {"connection": "c", "point": "a/b", "readings": 0, "uncertain": 0, "bad": 0, "stale": 0, "outages": 0},
            ],
        });
        let mut out = Vec::new();
        super::render_quality(&report, &mut out);
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[1],
            "2026-01-01T00:00:00.000Z,\"c\",\"'=1+1\",8,75.00,1,1,0,1"
        );
        assert_eq!(
            lines[2],
            "2026-01-01T00:00:00.000Z,\"c\",\"a/b\",0,,0,0,0,0"
        );
    }
}
