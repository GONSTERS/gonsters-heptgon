//! Many gateways on one screen (FR-U12): their retained status topics on one broker. It only
//! subscribes: nothing is ever published, and no gateway is called.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use heptgon_core::epoch::Epoch;
use heptgon_core::time::UtcTime;
use heptgon_mqtt::client::{
    Events as _, LinkEvent, LinkSettings, Password, PayloadKind, Publisher as _, TlsSettings,
    Version, connect,
};
use heptgon_mqtt::message::Message;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::server::lock;

/// The broker whose status topics are read, from `fleet:` of the settings file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetSettings {
    /// Broker host.
    pub host: String,
    /// Broker port.
    pub port: u16,
    /// `mqtts`.
    pub tls: bool,
    /// CA that verifies the broker; the system roots without it.
    pub ca_file: Option<PathBuf>,
    /// User name.
    pub username: Option<String>,
    /// File that holds the password.
    pub password_file: Option<PathBuf>,
    /// Topic filters of `{enterprise}/{site}`.
    pub roots: Vec<String>,
}

/// More than these are not kept: what arrives comes from whoever may publish on the broker.
const MAX_GATEWAYS: usize = 200;
const MAX_CONNECTIONS: usize = 500;
const MAX_ALL_CONNECTIONS: usize = 10_000;
const MAX_PAYLOAD: usize = 4096;
const MAX_TEXT: usize = 128;

#[derive(Deserialize)]
struct NodeStatus {
    online: bool,
    version: Option<String>,
    ts: Option<String>,
    reason: Option<String>,
    heartbeat_s: Option<u32>,
    standby_of: Option<String>,
    /// Hashes of the config a pair of gateways shares, by section.
    config: Option<BTreeMap<String, String>>,
}

const SECTIONS: [&str; 3] = ["hierarchy", "sinks", "connections"];

#[derive(Deserialize)]
struct ConnectionStatus {
    state: String,
    error_code: Option<String>,
}

#[derive(Default)]
struct Gateway {
    status: Option<NodeStatus>,
    connections: BTreeMap<String, ConnectionStatus>,
}

/// `(root, node)`.
type Seen = BTreeMap<(String, String), Gateway>;

/// The answer of `GET /api/fleet`.
#[derive(Debug, Serialize)]
pub(crate) struct View {
    enabled: bool,
    /// The broker answers now. Without it the rest is what was seen last.
    connected: bool,
    gateways: Vec<GatewayView>,
}

#[derive(Debug, Serialize)]
struct GatewayView {
    root: String,
    node: String,
    /// `online`, `offline`, `stale` (online by its message, which is too old) or `unknown`.
    state: &'static str,
    reason: Option<String>,
    version: Option<String>,
    ts: Option<String>,
    connections: Vec<ConnectionView>,
    /// The gateway this one stands by for.
    standby_of: Option<String>,
    /// Sections of its config that differ from that gateway's.
    config_differs: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
struct ConnectionView {
    id: String,
    state: String,
    error_code: Option<String>,
}

fn short(text: String) -> String {
    text.chars().take(MAX_TEXT).collect()
}

/// Puts one message into what was seen. Anything else than a status is left out.
fn take(seen: &mut Seen, topic: &str, payload: &[u8]) {
    if payload.len() > MAX_PAYLOAD || topic.len() > 4 * MAX_TEXT {
        return;
    }
    let levels: Vec<&str> = topic.split('/').collect();
    let (root, node, connection) = match levels.as_slice() {
        [a, b, "_heptgon", node, "status"] => (format!("{a}/{b}"), *node, None),
        [a, b, "_heptgon", node, "connections", id, "status"] => {
            (format!("{a}/{b}"), *node, Some(*id))
        }
        _ => return,
    };
    // Names of the config are at most 64 characters.
    if node.len() > MAX_TEXT || connection.is_some_and(|id| id.len() > MAX_TEXT) {
        return;
    }
    let all: usize = seen.values().map(|g| g.connections.len()).sum();
    let key = (root, node.to_owned());
    // Each root has its own room: one site cannot hide the gateways of another.
    let full = || seen.keys().filter(|(r, _)| *r == key.0).count() >= MAX_GATEWAYS;
    if !seen.contains_key(&key) && (payload.is_empty() || full()) {
        return;
    }
    let gateway = seen.entry(key.clone()).or_default();
    match connection {
        // An empty retained message takes a status away.
        None if payload.is_empty() => gateway.status = None,
        Some(id) if payload.is_empty() => {
            gateway.connections.remove(id);
        }
        None => {
            if let Ok(mut status) = serde_json::from_slice::<NodeStatus>(payload) {
                status.version = status.version.map(short);
                status.ts = status.ts.map(short);
                status.reason = status.reason.map(short);
                status.standby_of = status.standby_of.map(short);
                if let Some(config) = &mut status.config {
                    config.retain(|name, _| SECTIONS.contains(&name.as_str()));
                    for hash in config.values_mut() {
                        *hash = short(std::mem::take(hash));
                    }
                }
                gateway.status = Some(status);
            }
        }
        Some(id) => {
            let full = (gateway.connections.len() >= MAX_CONNECTIONS || all >= MAX_ALL_CONNECTIONS)
                && !gateway.connections.contains_key(id);
            if let Ok(mut status) = serde_json::from_slice::<ConnectionStatus>(payload)
                && !full
            {
                status.state = short(status.state);
                status.error_code = status.error_code.map(short);
                gateway.connections.insert(id.to_owned(), status);
            }
        }
    }
    if gateway.status.is_none() && gateway.connections.is_empty() {
        seen.remove(&key);
    }
}

/// An online message older than three heartbeats says nothing (docs/json-uns.md).
fn state(status: Option<&NodeStatus>, now: OffsetDateTime) -> &'static str {
    let Some(status) = status else {
        return "unknown";
    };
    if !status.online {
        return "offline";
    }
    let at = status
        .ts
        .as_deref()
        .and_then(|ts| OffsetDateTime::parse(ts, &Rfc3339).ok());
    let limit = 3 * i64::from(status.heartbeat_s.unwrap_or(10).max(1));
    match at {
        Some(at) if (now - at).whole_seconds() <= limit => "online",
        _ => "stale",
    }
}

/// What differs between a standby and its active gateway. Empty when either says nothing.
fn differs(seen: &Seen, root: &str, standby: &Gateway) -> Vec<&'static str> {
    let Some(status) = &standby.status else {
        return Vec::new();
    };
    let active = status
        .standby_of
        .as_ref()
        .and_then(|of| seen.get(&(root.to_owned(), of.clone())))
        .and_then(|g| g.status.as_ref())
        .and_then(|s| s.config.as_ref());
    let (Some(mine), Some(theirs)) = (&status.config, active) else {
        return Vec::new();
    };
    SECTIONS
        .into_iter()
        .filter(|name| mine.get(*name) != theirs.get(*name))
        .collect()
}

#[derive(Default)]
struct Shared {
    connected: bool,
    seen: Seen,
}

pub(crate) struct Fleet {
    settings: Option<FleetSettings>,
    shared: Arc<Mutex<Shared>>,
}

fn link(settings: &FleetSettings) -> Result<LinkSettings, String> {
    let read = |path: &PathBuf| {
        std::fs::read(path).map_err(|e| format!("cannot read {}: {}", path.display(), e.kind()))
    };
    let password = match &settings.password_file {
        Some(path) => {
            let text = String::from_utf8(read(path)?)
                .map_err(|_| format!("{} is not text", path.display()))?;
            Some(Password::new(
                text.trim_end_matches(['\r', '\n']).to_owned(),
            ))
        }
        None => None,
    };
    let tls = if settings.tls {
        Some(TlsSettings {
            identity: None,
            ca_pem: settings.ca_file.as_ref().map(read).transpose()?,
        })
    } else {
        None
    };
    let id = Epoch::generate().map_err(|e| e.to_string())?;
    Ok(LinkSettings {
        host: settings.host.clone(),
        port: settings.port,
        client_id: format!("heptgon-ui-{id}"),
        version: Version::V311,
        username: settings.username.clone(),
        password,
        tls,
        keep_alive: Duration::from_secs(30),
        // No will and no publish: this client only reads.
        will: Message {
            topic: String::new(),
            payload: Vec::new(),
            retain: false,
            qos: 0,
        },
        payload_kind: PayloadKind::Json,
        queue: 2 * settings.roots.len().max(1),
    })
}

impl Fleet {
    pub(crate) fn new(settings: Option<FleetSettings>) -> Self {
        Self {
            settings,
            shared: Arc::default(),
        }
    }

    /// Reads the broker until the service ends. Does nothing without `fleet:`.
    pub(crate) async fn run(&self) {
        let Some(settings) = &self.settings else {
            return;
        };
        let started = link(settings).and_then(|l| connect(&l).map_err(|e| e.to_string()));
        let (publisher, mut events) = match started {
            Ok(pair) => pair,
            Err(e) => {
                tracing::error!("the status of other gateways is not read: {e}");
                return;
            }
        };
        loop {
            match events.next().await {
                LinkEvent::Connected { .. } => {
                    {
                        let mut shared = lock(&self.shared);
                        shared.connected = true;
                        // The broker sends every retained status again.
                        shared.seen.clear();
                    }
                    for root in &settings.roots {
                        for tail in ["_heptgon/+/status", "_heptgon/+/connections/+/status"] {
                            let filter = format!("{root}/{tail}");
                            if publisher.subscribe(&filter, 1).await.is_err() {
                                return;
                            }
                        }
                    }
                }
                LinkEvent::Disconnected { reason } => {
                    if std::mem::replace(&mut lock(&self.shared).connected, false) {
                        tracing::warn!(%reason, "lost the broker of the gateway status");
                    }
                }
                LinkEvent::Message { topic, payload } => {
                    take(&mut lock(&self.shared).seen, &topic, &payload);
                }
                _ => {}
            }
        }
    }

    pub(crate) fn view(&self) -> View {
        let now = OffsetDateTime::from_unix_timestamp_nanos(UtcTime::now().unix_nanos())
            .unwrap_or(OffsetDateTime::UNIX_EPOCH);
        let shared = lock(&self.shared);
        let gateways = shared
            .seen
            .iter()
            .map(|((root, node), g)| GatewayView {
                root: root.clone(),
                node: node.clone(),
                state: state(g.status.as_ref(), now),
                reason: g.status.as_ref().and_then(|s| s.reason.clone()),
                version: g.status.as_ref().and_then(|s| s.version.clone()),
                ts: g.status.as_ref().and_then(|s| s.ts.clone()),
                connections: g
                    .connections
                    .iter()
                    .map(|(id, c)| ConnectionView {
                        id: id.clone(),
                        state: c.state.clone(),
                        error_code: c.error_code.clone(),
                    })
                    .collect(),
                standby_of: g.status.as_ref().and_then(|s| s.standby_of.clone()),
                config_differs: differs(&shared.seen, root, g),
            })
            .collect();
        View {
            enabled: self.settings.is_some(),
            connected: shared.connected,
            gateways,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const ONLINE: &[u8] = br#"{"online":true,"node":"n1","version":"1.2.0",
        "ts":"2026-12-27T10:00:00.000Z","heartbeat_s":10}"#;

    fn at(text: &str) -> OffsetDateTime {
        OffsetDateTime::parse(text, &Rfc3339).unwrap()
    }

    #[test]
    fn what_the_broker_sends_is_kept_within_a_total() {
        let mut seen = Seen::new();
        for node in 0..100 {
            for id in 0..200 {
                let topic = format!("e/s/_heptgon/n{node}/connections/c{id}/status");
                take(&mut seen, &topic, br#"{"state":"online"}"#);
            }
        }
        let kept: usize = seen.values().map(|g| g.connections.len()).sum();
        assert_eq!(kept, MAX_ALL_CONNECTIONS);
        // One that is known is still updated.
        let known = "e/s/_heptgon/n0/connections/c0/status";
        take(&mut seen, known, br#"{"state":"faulted"}"#);
        let first = &seen[&("e/s".to_owned(), "n0".to_owned())];
        assert_eq!(first.connections["c0"].state, "faulted");
        let long = "c".repeat(MAX_TEXT + 1);
        let mut seen = Seen::new();
        take(&mut seen, &format!("e/s/_heptgon/{long}/status"), ONLINE);
        assert!(seen.is_empty());
    }

    #[test]
    fn status_topics_make_gateways_and_empty_messages_take_them_away() {
        let mut seen = Seen::new();
        take(&mut seen, "e/s/_heptgon/n1/status", ONLINE);
        take(
            &mut seen,
            "e/s/_heptgon/n1/connections/plc/status",
            br#"{"state":"online"}"#,
        );
        // Not status topics, not JSON, too large.
        take(&mut seen, "e/s/line/asset/data/x", ONLINE);
        take(&mut seen, "e/s/_heptgon/n2/status", b"no");
        take(
            &mut seen,
            "e/s/_heptgon/n3/status",
            &[b' '; MAX_PAYLOAD + 1],
        );
        assert_eq!(seen.len(), 1);
        let gateway = &seen[&("e/s".to_owned(), "n1".to_owned())];
        assert_eq!(gateway.connections["plc"].state, "online");
        take(&mut seen, "e/s/_heptgon/n1/connections/plc/status", b"");
        take(&mut seen, "e/s/_heptgon/n1/status", b"");
        assert!(seen.is_empty());
    }

    #[test]
    fn an_old_online_message_is_stale() {
        let mut seen = Seen::new();
        take(&mut seen, "e/s/_heptgon/n1/status", ONLINE);
        let status = seen.values().next().unwrap().status.as_ref();
        assert_eq!(state(status, at("2026-12-27T10:00:30Z")), "online");
        assert_eq!(state(status, at("2026-12-27T10:00:31Z")), "stale");
        assert_eq!(state(None, at("2026-12-27T10:00:00Z")), "unknown");
    }

    /// Needs the test broker: runs when `HEPTGON_TEST_MQTT_HOST` names it.
    #[tokio::test]
    async fn retained_status_is_read_from_a_real_broker() {
        let Ok(host) = std::env::var("HEPTGON_TEST_MQTT_HOST") else {
            return;
        };
        let settings = FleetSettings {
            host,
            port: std::env::var("HEPTGON_TEST_MQTT_PORT").map_or(11883, |p| p.parse().unwrap()),
            tls: false,
            ca_file: None,
            username: None,
            password_file: None,
            roots: vec!["fleet-test/+".into()],
        };
        let mut writer = link(&settings).unwrap();
        writer.client_id.push('w');
        let (publisher, mut events) = connect(&writer).unwrap();
        // What is queued before the broker has accepted the connection is dropped.
        while !matches!(events.next().await, LinkEvent::Connected { .. }) {}
        let driving = tokio::spawn(async move {
            loop {
                events.next().await;
            }
        });
        let message = |payload: &[u8]| Message {
            topic: "fleet-test/s/_heptgon/n1/status".into(),
            payload: payload.to_vec(),
            retain: true,
            qos: 1,
        };
        publisher.publish(&message(ONLINE)).await.unwrap();

        let fleet = Arc::new(Fleet::new(Some(settings)));
        let reading = Arc::clone(&fleet);
        let reader = tokio::spawn(async move { reading.run().await });
        let wait = async {
            while fleet.view().gateways.is_empty() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), wait)
            .await
            .unwrap();
        let view = fleet.view();
        assert!(view.connected);
        assert_eq!(view.gateways[0].node, "n1");
        // Takes the retained message away again.
        publisher.publish(&message(b"")).await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(fleet.view().gateways.is_empty());
        reader.abort();
        driving.abort();
    }

    #[test]
    fn a_standby_is_compared_with_its_active_gateway() {
        let status = |of: &str, connections: &str| {
            format!(
                r#"{{"online":true,{of}"config":{{"hierarchy":"h","sinks":"s","connections":"{connections}"}}}}"#
            )
        };
        let mut seen = Seen::new();
        let found = |seen: &Seen| {
            let key = ("e/s".to_owned(), "n2".to_owned());
            differs(seen, "e/s", &seen[&key])
        };
        let standby = status(r#""standby_of":"n1","#, "b");
        take(&mut seen, "e/s/_heptgon/n2/status", standby.as_bytes());
        // The active one is not there, then offline, then other, then the same.
        assert!(found(&seen).is_empty());
        take(&mut seen, "e/s/_heptgon/n1/status", br#"{"online":false}"#);
        assert!(found(&seen).is_empty());
        take(
            &mut seen,
            "e/s/_heptgon/n1/status",
            status("", "a").as_bytes(),
        );
        assert_eq!(found(&seen), ["connections"]);
        take(
            &mut seen,
            "e/s/_heptgon/n1/status",
            status("", "b").as_bytes(),
        );
        assert!(found(&seen).is_empty());
    }

    #[test]
    fn one_site_that_fills_its_room_does_not_hide_another() {
        let mut seen = Seen::new();
        for n in 0..MAX_GATEWAYS + 5 {
            take(&mut seen, &format!("e/s/_heptgon/n{n}/status"), ONLINE);
        }
        take(&mut seen, "e/other/_heptgon/n1/status", ONLINE);
        assert_eq!(seen.len(), MAX_GATEWAYS + 1);
    }

    #[test]
    fn the_number_of_gateways_is_bounded() {
        let mut seen = Seen::new();
        for n in 0..MAX_GATEWAYS + 5 {
            take(&mut seen, &format!("e/s/_heptgon/n{n}/status"), ONLINE);
        }
        assert_eq!(seen.len(), MAX_GATEWAYS);
    }
}
