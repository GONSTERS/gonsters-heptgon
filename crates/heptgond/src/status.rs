//! Live status shared between the runtime and the management API.

use std::collections::BTreeMap;
use std::sync::Mutex;

use heptgon_connector_sdk::{ConnectionState, StateChange};
use heptgon_core::time::UtcTime;
use heptgon_sink_json::sink::SinkStatus;
use tokio::sync::watch;

/// The last known state of one connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConnectionStatus {
    pub(crate) state: ConnectionState,
    pub(crate) since: UtcTime,
    pub(crate) error_code: Option<&'static str>,
    pub(crate) points: usize,
}

/// What `heptgonctl status` shows.
#[derive(Debug)]
#[expect(dead_code, reason = "read by the management API (next commit)")]
pub(crate) struct DaemonStatus {
    pub(crate) node: String,
    pub(crate) version: &'static str,
    pub(crate) epoch: String,
    pub(crate) started: UtcTime,
    connections: Mutex<BTreeMap<String, ConnectionStatus>>,
    sinks: Mutex<Vec<(String, watch::Receiver<SinkStatus>)>>,
}

impl DaemonStatus {
    pub(crate) fn new(node: String, epoch: String) -> Self {
        Self {
            node,
            version: env!("CARGO_PKG_VERSION"),
            epoch,
            started: UtcTime::now(),
            connections: Mutex::new(BTreeMap::new()),
            sinks: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn register_connection(&self, id: &str, points: usize) {
        if let Ok(mut map) = self.connections.lock() {
            map.insert(
                id.to_owned(),
                ConnectionStatus {
                    state: ConnectionState::Disconnected,
                    since: UtcTime::now(),
                    error_code: None,
                    points,
                },
            );
        }
    }

    pub(crate) fn register_sink(&self, id: &str, status: watch::Receiver<SinkStatus>) {
        if let Ok(mut sinks) = self.sinks.lock() {
            sinks.push((id.to_owned(), status));
        }
    }

    pub(crate) fn connection_changed(&self, change: &StateChange) {
        if let Ok(mut map) = self.connections.lock()
            && let Some(entry) = map.get_mut(change.connection.as_str())
        {
            entry.state = change.state;
            entry.since = change.since;
            entry.error_code = change.error_code;
        }
    }

    #[expect(dead_code, reason = "read by the management API (next commit)")]
    pub(crate) fn connections(&self) -> Vec<(String, ConnectionStatus)> {
        self.connections
            .lock()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default()
    }

    #[expect(dead_code, reason = "read by the management API (next commit)")]
    pub(crate) fn sinks(&self) -> Vec<(String, SinkStatus)> {
        self.sinks
            .lock()
            .map(|s| {
                s.iter()
                    .map(|(id, rx)| (id.clone(), rx.borrow().clone()))
                    .collect()
            })
            .unwrap_or_default()
    }
}
