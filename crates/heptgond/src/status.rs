//! Live status shared between the runtime and the management API.

use std::collections::BTreeMap;
use std::sync::Mutex;

use heptgon_api::{ConnectionReport, Report, SinkReport, StatusSource};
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

    pub(crate) fn connections(&self) -> Vec<(String, ConnectionStatus)> {
        self.connections
            .lock()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default()
    }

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

impl StatusSource for DaemonStatus {
    fn report(&self) -> Report {
        let connections: Vec<ConnectionReport> = self
            .connections()
            .into_iter()
            .map(|(id, c)| ConnectionReport {
                id,
                state: c.state.as_str().to_owned(),
                since: c.since.to_rfc3339_millis(),
                error_code: c.error_code.map(str::to_owned),
                points: c.points,
            })
            .collect();
        let sinks: Vec<SinkReport> = self
            .sinks()
            .into_iter()
            .map(|(id, s)| SinkReport {
                id,
                connected: s.connected,
                connects: s.connects,
                published: s.published,
                last_error: s.last_error,
            })
            .collect();
        Report {
            status: Report::verdict(&connections, &sinks),
            node: self.node.clone(),
            version: self.version.to_owned(),
            epoch: self.epoch.clone(),
            started: self.started.to_rfc3339_millis(),
            connections,
            sinks,
        }
    }
}

#[cfg(test)]
mod tests {
    use heptgon_core::names::Segment;

    use super::*;

    #[test]
    fn report_reflects_connections_and_sinks() {
        let s = DaemonStatus::new("edge-01".into(), "abcd".into());
        s.register_connection("c1", 3);
        let (tx, rx) = watch::channel(SinkStatus::default());
        s.register_sink("json", rx);
        let r = s.report();
        assert_eq!(
            (r.status.as_str(), r.connections[0].state.as_str()),
            ("degraded", "disconnected")
        );
        assert!(!r.sinks[0].connected);

        s.connection_changed(&StateChange {
            connection: Segment::new("c1").unwrap(),
            state: ConnectionState::Online,
            since: UtcTime::now(),
            error_code: None,
        });
        tx.send_modify(|v| {
            v.connected = true;
            v.connects = 1;
            v.published = 7;
        });
        let r = s.report();
        assert_eq!(r.status, "ok");
        assert_eq!(
            (r.node.as_str(), r.epoch.as_str(), r.sinks[0].published),
            ("edge-01", "abcd", 7)
        );
        assert_eq!(r.connections[0].points, 3);
    }
}
