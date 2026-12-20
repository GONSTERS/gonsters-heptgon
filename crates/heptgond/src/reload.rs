//! Hot reload: what changed between two configs, and the request channel (ADR-0011).

use std::collections::HashMap;

use heptgon_api::{ApiError, ReloadResult};
use heptgon_config::Config;
use tokio::sync::oneshot;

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
    if old.node.api != new.node.api {
        fixed.push("node.api");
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
