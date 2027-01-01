//! Hot reload: what changed between two configs, and the request channel (ADR-0011).

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use heptgon_api::{ApiError, ReloadResult};
use heptgon_config::Config;
use heptgon_config::model::{SinkConfig, SinkKind};
use heptgon_core::epoch::Epoch;
use heptgon_core::time::UtcTime;
use heptgon_sink_json::client::check_tls;
use tokio::sync::oneshot;

use crate::control::diagnostics;
use crate::pipeline::{ConnectionPlan, build_plan};
use crate::settings::{
    amqp_options, file_options, http_options, kafka_options, link_settings, mssql_options,
    node_info, opcua_server_options, postgres_options, queue_dir, queue_error,
    sparkplug_link_settings, sparkplug_setup,
};

/// A reload asked for by the API or by SIGHUP.
#[derive(Debug)]
pub(crate) struct ReloadRequest {
    /// Who asked, for the audit event.
    pub(crate) actor: String,
    /// Where the answer goes.
    pub(crate) reply: oneshot::Sender<Result<ReloadResult, ApiError>>,
}

/// Ids by what happens to them.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Change {
    pub(crate) added: Vec<String>,
    pub(crate) removed: Vec<String>,
    pub(crate) changed: Vec<String>,
    pub(crate) same: Vec<String>,
}

impl Change {
    fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }
}

/// The difference between the running config and a new one.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Diff {
    pub(crate) sinks: Change,
    pub(crate) connections: Change,
}

impl Diff {
    pub(crate) fn is_empty(&self) -> bool {
        self.sinks.is_empty() && self.connections.is_empty()
    }

    /// The ids as `sink:<id>` and `connection:<id>`, as answers show them.
    pub(crate) fn lists(&self) -> Lists {
        let both = |sinks: &[String], connections: &[String]| -> Vec<String> {
            let sinks = sinks.iter().map(|i| format!("sink:{i}"));
            sinks
                .chain(connections.iter().map(|i| format!("connection:{i}")))
                .collect()
        };
        let (s, c) = (&self.sinks, &self.connections);
        Lists {
            added: both(&s.added, &c.added),
            removed: both(&s.removed, &c.removed),
            restarted: both(&s.changed, &c.changed),
            unchanged: both(&s.same, &c.same),
        }
    }
}

/// [`Diff::lists`].
pub(crate) struct Lists {
    pub(crate) added: Vec<String>,
    pub(crate) removed: Vec<String>,
    pub(crate) restarted: Vec<String>,
    pub(crate) unchanged: Vec<String>,
}

/// A config that passed every check, ready to be applied.
pub(crate) struct Prepared {
    pub(crate) config: Config,
    pub(crate) changes: Diff,
    /// Every connection of the new config; empty if nothing changes.
    pub(crate) plan: HashMap<String, ConnectionPlan>,
}

/// Everything a reload does before it touches anything (ADR-0011 section 2). Reload and
/// `POST /v1/config/check` both use it. It changes, counts and records nothing.
pub(crate) fn prepare_reload(
    running: &Config,
    bytes: &[u8],
    state_dir: &Path,
    epoch: Epoch,
    started: UtcTime,
) -> Result<Prepared, ApiError> {
    let invalid = |message: String| ApiError::new(422, "reload_invalid", message);
    let config = Config::parse(&String::from_utf8_lossy(bytes)).map_err(|e| {
        let mut err = invalid(e.to_string());
        err.diagnostics = diagnostics(&e);
        err
    })?;
    let changes =
        diff(running, &config).map_err(|why| ApiError::new(409, "reload_refused", why))?;
    if changes.is_empty() {
        return Ok(Prepared {
            config,
            changes,
            plan: HashMap::new(),
        });
    }
    let plan = build_plan(&config)
        .map_err(|e| invalid(e.to_string()))?
        .into_iter()
        .map(|p| (p.id.to_string(), p))
        .collect();
    check_shared_queues(&config, state_dir).map_err(invalid)?;
    for sink in &config.sinks {
        let id = sink.id.to_string();
        if !(changes.sinks.added.contains(&id) || changes.sinks.changed.contains(&id)) {
            continue;
        }
        if !sink.kind.is_mqtt() {
            // A bad CA file or credential is found before anything is stopped.
            if sink.kind == SinkKind::Postgres {
                let options = postgres_options(sink).map_err(|e| invalid(e.to_string()))?;
                heptgon_sink_postgres::check(options)
                    .map_err(|e| invalid(format!("sink '{id}': {e}")))?;
            } else if sink.kind == SinkKind::Mssql {
                let options = mssql_options(sink).map_err(|e| invalid(e.to_string()))?;
                heptgon_sink_mssql::check(options)
                    .map_err(|e| invalid(format!("sink '{id}': {e}")))?;
            } else if sink.kind == SinkKind::File {
                let options = file_options(sink, state_dir).map_err(|e| invalid(e.to_string()))?;
                heptgon_sink_file::check(&options)
                    .map_err(|e| invalid(format!("sink '{id}': {e}")))?;
            } else if sink.kind == SinkKind::Amqp {
                let options = amqp_options(sink).map_err(|e| invalid(e.to_string()))?;
                heptgon_sink_amqp::check(options)
                    .map_err(|e| invalid(format!("sink '{id}': {e}")))?;
            } else if sink.kind == SinkKind::OpcUaServer {
                let options =
                    opcua_server_options(sink, state_dir).map_err(|e| invalid(e.to_string()))?;
                heptgon_sink_opcua::check(&options)
                    .map_err(|e| invalid(format!("sink '{id}': {e}")))?;
            } else if sink.kind == SinkKind::Kafka {
                let options = kafka_options(sink).map_err(|e| invalid(e.to_string()))?;
                heptgon_sink_kafka::check(options)
                    .map_err(|e| invalid(format!("sink '{id}': {e}")))?;
            } else {
                let options = http_options(sink).map_err(|e| invalid(e.to_string()))?;
                heptgon_sink_http::check(options)
                    .map_err(|e| invalid(format!("sink '{id}': {e}")))?;
            }
            check_queue(running, sink, state_dir).map_err(|e| invalid(e.to_string()))?;
            continue;
        }
        let link = match sink.kind {
            SinkKind::HttpPush
            | SinkKind::InfluxDb
            | SinkKind::Postgres
            | SinkKind::Mssql
            | SinkKind::Kafka
            | SinkKind::File
            | SinkKind::Amqp
            | SinkKind::OpcUaServer => {
                continue;
            }
            SinkKind::MqttJson => {
                let node = node_info(&config, sink, epoch, started);
                link_settings(&config, sink, &node)
            }
            SinkKind::MqttSparkplug => sparkplug_setup(&config, sink, epoch, None)
                .and_then(|setup| sparkplug_link_settings(&config, sink, &setup)),
        }
        .map_err(|e| invalid(e.to_string()))?;
        // Here, so that a bad CA file is found before anything is stopped.
        check_tls(&link).map_err(|e| invalid(format!("sink '{id}': {e}")))?;
        check_queue(running, sink, state_dir).map_err(|e| invalid(e.to_string()))?;
    }
    Ok(Prepared {
        config,
        changes,
        plan,
    })
}

/// Whether a reload of `bytes` is refused only because the names at the top of every topic
/// differ, and a restart would take the file.
pub(crate) fn restart_only(
    running: &Config,
    bytes: &[u8],
    state_dir: &Path,
    epoch: Epoch,
    started: UtcTime,
) -> bool {
    let Ok(new) = Config::parse(&String::from_utf8_lossy(bytes)) else {
        return false;
    };
    // As if the daemon ran with the new names already: every other check still has to pass.
    let mut renamed = running.clone();
    renamed.node.enterprise = new.node.enterprise;
    renamed.node.site = new.node.site;
    renamed.node.hierarchy = new.node.hierarchy;
    prepare_reload(&renamed, bytes, state_dir, epoch, started).is_ok()
}

/// Two sinks on one queue directory: the second could not open it, after other parts of the
/// reload were already applied.
fn check_shared_queues(config: &Config, state_dir: &Path) -> Result<(), String> {
    let mut used = HashMap::new();
    for sink in &config.sinks {
        let dir = canonical(&queue_dir(state_dir, sink));
        if let Some(first) = used.insert(dir, &sink.id) {
            return Err(format!(
                "sink '{}': queue: the directory is also used by sink '{first}'",
                sink.id
            ));
        }
    }
    Ok(())
}

/// `dir` with links and relative parts resolved, as far as it exists.
fn canonical(dir: &Path) -> PathBuf {
    let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    for existing in dir.ancestors() {
        if let (Ok(real), Ok(rest)) = (std::fs::canonicalize(existing), dir.strip_prefix(existing))
        {
            return real.join(rest);
        }
    }
    dir
}

/// Whether the queue of an added or changed sink can be opened, without opening it: opening
/// creates the directory and repairs the queue.
fn check_queue(
    running: &Config,
    sink: &SinkConfig,
    state_dir: &Path,
) -> Result<(), crate::settings::StartError> {
    let dir = queue_dir(state_dir, sink);
    let mut old = running.sinks.iter().filter(|s| s.id == sink.id);
    // The sink keeps its own queue, which is open and locked by itself.
    if old.any(|s| canonical(&queue_dir(state_dir, s)) == canonical(&dir)) {
        return Ok(());
    }
    probe_dir(&dir).map_err(|e| queue_error(sink, e.into()))
}

/// Fails if `dir` is locked by another queue, or cannot be used or created. Leaves nothing.
fn probe_dir(dir: &Path) -> io::Result<()> {
    static PROBES: AtomicU64 = AtomicU64::new(0);
    // The closest part of the path that exists; a relative path ends at ".".
    let mut existing = dir;
    loop {
        match std::fs::metadata(existing) {
            // Anything else is not opened: a pipe would block for ever.
            Ok(m) if !m.is_dir() => return Err(io::ErrorKind::NotADirectory.into()),
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                existing = existing
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
            }
            Err(e) => return Err(e),
        }
    }
    // shortcut: the lock is held for an instant, so a reload that opens this directory in that
    // instant fails with "in use". Run checks on the reload loop if that ever happens.
    if existing == dir {
        match std::fs::File::open(dir)?.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!(
                        "queue directory {} is in use by another instance",
                        dir.display()
                    ),
                ));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
    }
    let probe = existing.join(format!(
        ".check-{}-{}",
        std::process::id(),
        PROBES.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&probe)?;
    std::fs::remove_dir(&probe)
}

fn compare<T: PartialEq>(old: &[T], new: &[T], id: impl Fn(&T) -> String) -> Change {
    let old_by: HashMap<String, &T> = old.iter().map(|t| (id(t), t)).collect();
    let new_by: HashMap<String, &T> = new.iter().map(|t| (id(t), t)).collect();
    let mut c = Change::default();
    for t in new {
        let key = id(t);
        match old_by.get(&key) {
            None => c.added.push(key),
            Some(o) if **o == *t => c.same.push(key),
            Some(_) => c.changed.push(key),
        }
    }
    for t in old {
        let key = id(t);
        if !new_by.contains_key(&key) {
            c.removed.push(key);
        }
    }
    c
}

/// Compares two configs. `Err` is the reason a reload is refused: the node identity, the
/// hierarchy and the API listener cannot change without a restart (ADR-0011 section 4).
pub(crate) fn diff(old: &Config, new: &Config) -> Result<Diff, String> {
    let mut fixed = Vec::new();
    if old.node.id != new.node.id {
        fixed.push("node.id");
    }
    if old.node.enterprise != new.node.enterprise {
        fixed.push("node.enterprise");
    }
    if old.node.site != new.node.site {
        fixed.push("node.site");
    }
    if old.node.hierarchy != new.node.hierarchy {
        fixed.push("node.hierarchy");
    }
    if old.node.standby != new.node.standby {
        fixed.push("node.standby");
    }
    if old.node.api != new.node.api {
        fixed.push("node.api");
    }
    // The standby watcher holds a link to the broker of the first JSON sink.
    let watched = |c: &Config| {
        c.sinks
            .iter()
            .find(|s| s.kind == SinkKind::MqttJson)
            .cloned()
    };
    let was = watched(old);
    let moved;
    if old.node.standby.is_some() && was != watched(new) {
        moved = format!(
            "sinks.{}",
            was.map_or_else(String::new, |s| s.id.to_string())
        );
        fixed.push(&moved);
    }
    if !fixed.is_empty() {
        return Err(format!(
            "{} cannot change while running; restart heptgond to apply it",
            fixed.join(", ")
        ));
    }
    Ok(Diff {
        sinks: compare(&old.sinks, &new.sinks, |s| s.id.to_string()),
        connections: compare(&old.connections, &new.connections, |c| c.id.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "\
node: { id: n1, enterprise: e, site: s, hierarchy: [line, asset] }
sinks:
  - { id: a, type: mqtt-json, url: 'mqtt://h:1883', queue: { overflow: drop_oldest } }
  - { id: b, type: mqtt-json, url: 'mqtt://h:1883', queue: { overflow: drop_oldest } }
connections:
  - id: c1
    connector: sim
    asset: l1/a1
    points: [ { path: x, address: sine, type: float64 } ]
  - id: c2
    connector: sim
    asset: l1/a2
    points: [ { path: y, address: sine, type: float64 } ]
";

    #[test]
    fn a_standby_needs_a_restart_when_the_broker_it_watches_changes() {
        let standby = BASE.replacen(
            "hierarchy: [line, asset]",
            "hierarchy: [line, asset], standby: { of: n0, takeover_after_s: 10 }",
            1,
        );
        let moved = standby.replacen("mqtt://h:1883", "mqtt://other:1883", 1);
        let why = diff(&cfg(&standby), &cfg(&moved)).err().unwrap_or_default();
        assert!(why.contains("sinks.a") && why.contains("restart"), "{why}");
        // Without a standby the same change is a reload.
        let plain = BASE.replacen("mqtt://h:1883", "mqtt://other:1883", 1);
        assert!(diff(&cfg(BASE), &cfg(&plain)).is_ok());
    }

    #[test]
    fn a_queue_directory_that_is_a_pipe_is_refused_without_waiting() {
        let pipe = std::env::temp_dir().join(format!("heptgon-probe-{}", std::process::id()));
        let _ = std::fs::remove_file(&pipe);
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        let (tx, rx) = std::sync::mpsc::channel();
        let path = pipe.clone();
        std::thread::spawn(move || tx.send(probe_dir(&path).map_err(|e| e.kind())));
        let got = rx.recv_timeout(std::time::Duration::from_secs(5));
        let _ = std::fs::remove_file(&pipe);
        assert_eq!(got, Ok(Err(io::ErrorKind::NotADirectory)));
    }

    fn cfg(yaml: &str) -> Config {
        Config::parse(yaml).unwrap()
    }

    #[test]
    fn identical_configs_have_an_empty_diff() {
        let d = diff(&cfg(BASE), &cfg(BASE)).unwrap();
        assert!(d.is_empty());
        assert_eq!(d.sinks.same, ["a", "b"]);
        assert_eq!(d.connections.same, ["c1", "c2"]);
    }

    #[test]
    fn added_removed_and_changed_are_found_by_id() {
        let new = BASE
            .replace("{ id: b, type: mqtt-json, url: 'mqtt://h:1883'", "{ id: b, type: mqtt-json, url: 'mqtt://other:1883'")
            .replace(
                "  - id: c2\n    connector: sim\n    asset: l1/a2\n    points: [ { path: y, address: sine, type: float64 } ]\n",
                "  - id: c3\n    connector: sim\n    asset: l1/a3\n    points: [ { path: z, address: sine, type: float64 } ]\n",
            )
            .replace("address: sine, type: float64 } ]\n  - id: c3", "address: ramp, type: float64 } ]\n  - id: c3");
        let d = diff(&cfg(BASE), &cfg(&new)).unwrap();
        assert_eq!(d.sinks.changed, ["b"]);
        assert_eq!(d.sinks.same, ["a"]);
        assert_eq!(d.connections.changed, ["c1"]);
        assert_eq!(d.connections.added, ["c3"]);
        assert_eq!(d.connections.removed, ["c2"]);
        assert!(!d.is_empty());
    }

    #[test]
    fn only_new_topic_names_wait_for_a_restart() {
        let dir = std::env::temp_dir();
        let ask = |text: &str| {
            let epoch = Epoch::generate().unwrap();
            restart_only(&cfg(BASE), text.as_bytes(), &dir, epoch, UtcTime::now())
        };
        assert!(ask(&BASE.replace("enterprise: e", "enterprise: f")));
        assert!(ask(&BASE.replace("site: s", "site: t")));
        // The same file, a new node id, and a file that is not a config.
        assert!(ask(BASE));
        assert!(!ask(&BASE.replace("id: n1", "id: n2")));
        assert!(!ask("node: 1"));
    }

    #[test]
    fn node_identity_and_api_changes_are_refused() {
        for (from, to, what) in [
            ("id: n1", "id: n2", "node.id"),
            ("enterprise: e", "enterprise: f", "node.enterprise"),
            ("site: s", "site: t", "node.site"),
            (
                "hierarchy: [line, asset]",
                "hierarchy: [area, line, asset]",
                "node.hierarchy",
            ),
        ] {
            let mut new = BASE.replace(from, to);
            if what == "node.hierarchy" {
                new = new.replace("l1/a1", "x/l1/a1").replace("l1/a2", "x/l1/a2");
            }
            let r = diff(&cfg(BASE), &cfg(&new));
            let e = r.unwrap_err();
            assert!(e.contains(what), "{what}: {e}");
        }
        let api = BASE.replace(
            "hierarchy: [line, asset] }",
            "hierarchy: [line, asset], api: { bind: '127.0.0.1:9999' } }",
        );
        assert!(
            diff(&cfg(BASE), &cfg(&api))
                .unwrap_err()
                .contains("node.api")
        );
    }
}
