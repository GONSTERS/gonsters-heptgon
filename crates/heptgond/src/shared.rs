//! The parts of a config that an active gateway and its standby have to have the same (FR-R06).
//! Only hashes leave the gateway. The file holds no secret values, and what differs from node
//! to node by nature (ids, client certificates, broker users) is left out.

use heptgon_config::Config;
use heptgon_sink_json::encode::SharedConfig;

use crate::control::sha256_hex;

/// Hex characters kept of each hash: enough to tell two configs apart.
const KEPT: usize = 16;

fn hash(text: &str) -> String {
    sha256_hex(text.as_bytes()).chars().take(KEPT).collect()
}

/// A URL without its query, which may hold a key: a short one could be found from the hash, and
/// whoever may read the status topic has that.
fn queryless(url: &str) -> &str {
    url.split('?').next().unwrap_or(url)
}

pub(crate) fn shared_config(config: &Config) -> SharedConfig {
    let node = &config.node;
    let mut connections = config.connections.clone();
    for http in connections.iter_mut().filter_map(|c| c.http.as_mut()) {
        http.url = queryless(&http.url).to_owned();
    }
    let sinks: Vec<_> = config
        .sinks
        .iter()
        .map(|s| {
            (
                &s.id,
                s.kind,
                &s.url,
                s.mqtt_version,
                s.qos,
                s.retain,
                s.include_source_mapping,
                s.http.as_ref().map(|h| (queryless(&h.path), h.batch_max)),
                &s.database,
            )
        })
        .collect();
    SharedConfig {
        hierarchy: hash(&format!(
            "{:?}",
            (&node.enterprise, &node.site, &node.hierarchy)
        )),
        sinks: hash(&format!("{sinks:?}")),
        connections: hash(&format!("{connections:?}")),
    }
}

/// The sections of another gateway's node status that differ from `mine`. `None`: the status
/// says nothing about its config (offline, or an older version).
pub(crate) fn differences(mine: &SharedConfig, payload: &[u8]) -> Option<Vec<&'static str>> {
    let status: serde_json::Value = serde_json::from_slice(payload).ok()?;
    let theirs = status["config"].as_object()?;
    Some(
        mine.sections()
            .into_iter()
            .filter(|(name, hash)| theirs.get(*name).and_then(|v| v.as_str()) != Some(*hash))
            .map(|(name, _)| name)
            .collect(),
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const ACTIVE: &str = "\
node: { id: n1, enterprise: e, site: s, hierarchy: [line, asset] }
sinks:
  - { id: a, type: mqtt-json, url: 'mqtt://h:1883', queue: { overflow: drop_oldest } }
connections:
  - id: c1
    connector: sim
    asset: l1/a1
    points: [ { path: x, address: sine, type: float64 } ]
";

    fn of(yaml: &str) -> SharedConfig {
        shared_config(&Config::parse(yaml).unwrap())
    }

    #[test]
    fn what_belongs_to_one_node_does_not_count() {
        let standby = ACTIVE
            .replace("id: n1,", "id: n2, standby: { of: n1 },")
            .replace("queue:", "client_id: other, username: n2, queue:");
        assert_eq!(of(ACTIVE), of(&standby));
        // Nor do comments and layout.
        assert_eq!(of(ACTIVE), of(&format!("# standby\n{ACTIVE}")));
    }

    /// The hash goes to everybody who may read the status topic, and a key in a URL may be short.
    #[test]
    fn the_query_of_a_url_is_not_hashed() {
        let http = ACTIVE
            .replace(
                "type: mqtt-json, url: 'mqtt://h:1883'",
                "type: http-push, url: 'https://h/in?code=1'",
            )
            .replace(
                "connector: sim",
                "connector: http, http: { url: 'https://h/x?k=1' }",
            )
            .replace("address: sine", "address: /a");
        let http = http.replace("connector: http, http:", "connector: http\n    http:");
        assert_eq!(of(&http), of(&http.replace("=1'", "=2'")));
        assert_ne!(of(&http), of(&http.replace("/x?", "/y?")));
        assert_ne!(of(&http), of(&http.replace("/in?", "/out?")));
    }

    #[test]
    fn each_section_is_told_on_its_own() {
        for (from, to, section) in [
            ("site: s", "site: t", "hierarchy"),
            ("h:1883", "other:1883", "sinks"),
            ("address: sine", "address: ramp", "connections"),
        ] {
            let status = |c: &SharedConfig| {
                serde_json::json!({ "online": true, "config": {
                    "hierarchy": c.hierarchy, "sinks": c.sinks, "connections": c.connections,
                }})
                .to_string()
            };
            let theirs = status(&of(&ACTIVE.replace(from, to)));
            let mine = of(ACTIVE);
            assert_eq!(
                differences(&mine, theirs.as_bytes()),
                Some(vec![section]),
                "{section}"
            );
            assert_eq!(differences(&mine, status(&mine).as_bytes()), Some(vec![]));
        }
    }

    #[test]
    fn a_status_without_hashes_says_nothing() {
        let mine = of(ACTIVE);
        for payload in [&br#"{"online":true}"#[..], b"no"] {
            assert_eq!(differences(&mine, payload), None);
        }
    }
}
