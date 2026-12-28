//! Feeds a Sparkplug B sink from the daemon's common input (FR-S06, ADR-0011, ADR-0014).
//!
//! The pipeline sends the same [`Input`] to every sink: samples, connection states and the point
//! and connection changes of a hot reload. The JSON sink reads those as they are. The Sparkplug
//! sink thinks in devices (one per asset) and metrics, so this adapter keeps the device list in
//! step with the reloads and turns connection states into device deaths and births. It runs in
//! front of that one sink only; the two sinks share no state.

use std::collections::{HashMap, HashSet};

use heptgon_connector_sdk::ConnectionState;
use heptgon_sink_json::encode::PointMeta;
use heptgon_sink_json::sink::{Input, Update};
use heptgon_sink_sparkplug::mapping::MetricDef;
use heptgon_sink_sparkplug::session::DeviceDef;
use heptgon_sink_sparkplug::sink::Input as SparkplugInput;
use heptgon_sink_sparkplug::topic::device_id;
use tokio::sync::{mpsc, watch};

/// The device list and connection map a sink works from.
pub(crate) struct Model {
    devices: Vec<DeviceDef>,
    /// Connection id to device id.
    connections: HashMap<String, String>,
    /// Connections that finished. A device dies only when all of its connections did.
    stopped: HashSet<String>,
}

fn metric(meta: &PointMeta) -> MetricDef {
    MetricDef {
        name: meta.id.point().to_string(),
        data_type: meta.data_type.clone(),
        unit: meta.unit.clone(),
        description: meta.description.clone(),
        range: meta.range,
    }
}

impl Model {
    pub(crate) fn new(devices: Vec<DeviceDef>, connections: HashMap<String, String>) -> Self {
        Self {
            devices,
            connections,
            stopped: HashSet::new(),
        }
    }

    /// Applies the changes of a reload. `true` if the device list is not what it was.
    fn update(&mut self, update: &Update) -> bool {
        let before = self.devices.clone();
        for id in &update.removed_points {
            let Ok(device) = device_id(&id.asset().to_string()) else {
                continue;
            };
            let name = id.point().to_string();
            if let Some(d) = self.devices.iter_mut().find(|d| d.id == device) {
                d.metrics.retain(|m| m.name != name);
            }
        }
        for meta in &update.points {
            let Ok(device) = device_id(&meta.id.asset().to_string()) else {
                continue;
            };
            let def = metric(meta);
            let d = match self.devices.iter().position(|d| d.id == device) {
                Some(i) => &mut self.devices[i],
                None => {
                    self.devices.push(DeviceDef {
                        id: device,
                        metrics: Vec::new(),
                    });
                    let last = self.devices.len() - 1;
                    &mut self.devices[last]
                }
            };
            match d.metrics.iter_mut().find(|m| m.name == def.name) {
                Some(slot) => *slot = def,
                None => d.metrics.push(def),
            }
        }
        for c in &update.removed_connections {
            self.connections.remove(c.as_str());
            self.stopped.remove(c.as_str());
        }
        for c in &update.connections {
            if let Ok(device) = device_id(&c.asset.to_string()) {
                self.connections.insert(c.id.to_string(), device);
            }
        }
        // A device without metrics has nothing to say.
        self.devices.retain(|d| !d.metrics.is_empty());
        self.devices != before
    }

    /// What to send to the sink for one input. Nothing for inputs it does not care about.
    pub(crate) fn translate(&mut self, input: Input) -> Vec<SparkplugInput> {
        match input {
            Input::Sample(s) => vec![SparkplugInput::Sample(s)],
            // Sparkplug B has no alarm message of its own: alarms are on the JSON UNS only.
            Input::Alarm(_) => Vec::new(),
            Input::Connection(change) => {
                let conn = change.connection.to_string();
                let Some(device) = self.connections.get(&conn).cloned() else {
                    return Vec::new();
                };
                if change.state != ConnectionState::Stopped {
                    self.stopped.remove(&conn);
                    return vec![SparkplugInput::DeviceRunning(device)];
                }
                self.stopped.insert(conn);
                let all_stopped = self
                    .connections
                    .iter()
                    .filter(|(_, d)| **d == device)
                    .all(|(c, _)| self.stopped.contains(c));
                if all_stopped {
                    vec![SparkplugInput::DeviceStopped(device)]
                } else {
                    Vec::new()
                }
            }
            Input::Update(update) => {
                if self.update(&update) {
                    vec![SparkplugInput::Devices(self.devices.clone())]
                } else {
                    Vec::new()
                }
            }
        }
    }
}

async fn stopped(rx: &mut watch::Receiver<bool>) {
    // A `true` value and a dropped sender both mean: stop.
    let _ = rx.wait_for(|stop| *stop).await;
}

/// Forwards inputs until `stop` turns `true` or the sender side closes, then forwards what is
/// still waiting, so the last states reach the sink before it is told to finish. Dropping `tx`
/// is what finishes the sink; `keep_alive` is the sink's own (never used) stop signal, held until
/// then because a sink treats a dropped signal as a stop request.
pub(crate) async fn feed(
    mut rx: mpsc::Receiver<Input>,
    tx: mpsc::Sender<SparkplugInput>,
    mut stop: watch::Receiver<bool>,
    mut model: Model,
    keep_alive: watch::Sender<bool>,
) {
    let _keep_alive = keep_alive;
    loop {
        let input = tokio::select! {
            biased;
            () = stopped(&mut stop) => {
                while let Ok(input) = rx.try_recv() {
                    for out in model.translate(input) {
                        if tx.send(out).await.is_err() {
                            return;
                        }
                    }
                }
                return;
            }
            () = tx.closed() => return,
            input = rx.recv() => match input {
                Some(i) => i,
                None => return,
            },
        };
        for out in model.translate(input) {
            // The sink is gone: nothing left to feed.
            if tx.send(out).await.is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use heptgon_connector_sdk::StateChange;
    use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
    use heptgon_core::names::Segment;
    use heptgon_core::time::UtcTime;
    use heptgon_core::value::DataType;
    use heptgon_sink_json::sink::ConnectionInfo;

    fn asset(path: &str) -> AssetPath {
        let h = Hierarchy::new(&[Level::Line, Level::Asset]).unwrap_or_else(|_| unreachable!("h"));
        AssetPath::parse(&h, path).unwrap_or_else(|_| unreachable!("asset"))
    }

    fn id(a: &str, p: &str) -> PointId {
        PointId::new(
            asset(a),
            PointPath::parse(p).unwrap_or_else(|_| unreachable!("point")),
        )
    }

    fn meta(a: &str, p: &str, ty: DataType) -> PointMeta {
        PointMeta {
            id: id(a, p),
            data_type: ty,
            unit: None,
            description: None,
            range: None,
            connector: "sim".into(),
            address: "a".into(),
        }
    }

    fn def(name: &str, ty: DataType) -> MetricDef {
        MetricDef {
            name: name.into(),
            data_type: ty,
            unit: None,
            description: None,
            range: None,
        }
    }

    fn model() -> Model {
        Model::new(
            vec![DeviceDef {
                id: "line1.press".into(),
                metrics: vec![def("speed", DataType::Float64)],
            }],
            HashMap::from([("sim01".to_owned(), "line1.press".to_owned())]),
        )
    }

    fn state(conn: &str, state: ConnectionState) -> Input {
        Input::Connection(StateChange {
            connection: Segment::new(conn).unwrap_or_else(|_| unreachable!("segment")),
            state,
            since: UtcTime::now(),
            error_code: None,
        })
    }

    fn kinds(out: &[SparkplugInput]) -> Vec<String> {
        out.iter()
            .map(|i| match i {
                SparkplugInput::Sample(_) => "sample".to_owned(),
                SparkplugInput::Devices(d) => format!(
                    "devices {}",
                    d.iter()
                        .map(|d| format!("{}:{}", d.id, d.metrics.len()))
                        .collect::<Vec<_>>()
                        .join(",")
                ),
                SparkplugInput::DeviceStopped(d) => format!("stopped {d}"),
                SparkplugInput::DeviceRunning(d) => format!("running {d}"),
            })
            .collect()
    }

    #[test]
    fn a_stopped_connection_stops_its_device_and_any_other_state_runs_it() {
        let mut m = model();
        assert_eq!(
            kinds(&m.translate(state("sim01", ConnectionState::Stopped))),
            ["stopped line1.press"]
        );
        for s in [
            ConnectionState::Connecting,
            ConnectionState::Online,
            ConnectionState::Degraded,
            ConnectionState::Retrying,
        ] {
            assert_eq!(
                kinds(&m.translate(state("sim01", s))),
                ["running line1.press"]
            );
        }
        assert!(
            m.translate(state("unknown", ConnectionState::Stopped))
                .is_empty()
        );
    }

    #[test]
    fn a_reload_that_adds_points_and_assets_yields_the_whole_list() {
        let mut m = model();
        let update = Update {
            points: vec![
                meta("line1/press", "temp", DataType::Float64),
                meta("line1/cnc", "rpm", DataType::Int32),
            ],
            connections: vec![ConnectionInfo {
                id: Segment::new("sim02").unwrap_or_else(|_| unreachable!("segment")),
                asset: asset("line1/cnc"),
            }],
            ..Update::default()
        };
        assert_eq!(
            kinds(&m.translate(Input::Update(update.clone()))),
            ["devices line1.press:2,line1.cnc:1"]
        );
        // The same update again changes nothing, so nothing is sent.
        assert!(m.translate(Input::Update(update)).is_empty());
        assert_eq!(
            kinds(&m.translate(state("sim02", ConnectionState::Stopped))),
            ["stopped line1.cnc"]
        );
    }

    #[test]
    fn removed_points_and_connections_shrink_the_list() {
        let mut m = model();
        let update = Update {
            removed_points: vec![id("line1/press", "speed")],
            removed_connections: vec![Segment::new("sim01").unwrap_or_else(|_| unreachable!("s"))],
            ..Update::default()
        };
        assert_eq!(kinds(&m.translate(Input::Update(update))), ["devices "]);
        assert!(
            m.translate(state("sim01", ConnectionState::Online))
                .is_empty()
        );
    }

    #[test]
    fn a_changed_point_type_changes_the_device() {
        let mut m = model();
        let update = Update {
            points: vec![meta("line1/press", "speed", DataType::Int32)],
            ..Update::default()
        };
        assert_eq!(
            kinds(&m.translate(Input::Update(update))),
            ["devices line1.press:1"]
        );
    }

    #[tokio::test]
    async fn feed_forwards_what_waits_when_it_is_told_to_stop() {
        let (tx_in, rx_in) = mpsc::channel(8);
        let (tx_out, mut rx_out) = mpsc::channel(8);
        let (stop_tx, stop_rx) = watch::channel(false);
        let (alive, _alive_rx) = watch::channel(false);
        tx_in
            .send(state("sim01", ConnectionState::Stopped))
            .await
            .unwrap_or_else(|_| unreachable!("send"));
        stop_tx.send(true).unwrap_or_else(|_| unreachable!("stop"));
        feed(rx_in, tx_out, stop_rx, model(), alive).await;
        let got = rx_out.recv().await;
        assert!(matches!(got, Some(SparkplugInput::DeviceStopped(d)) if d == "line1.press"));
        assert!(rx_out.recv().await.is_none(), "the sink's input is closed");
    }

    #[test]
    fn a_device_with_two_connections_dies_only_when_both_stopped() {
        let mut m = model();
        m.connections.insert("sim02".into(), "line1.press".into());
        assert!(
            m.translate(state("sim01", ConnectionState::Stopped))
                .is_empty()
        );
        assert_eq!(
            kinds(&m.translate(state("sim02", ConnectionState::Stopped))),
            ["stopped line1.press"]
        );
        assert_eq!(
            kinds(&m.translate(state("sim01", ConnectionState::Online))),
            ["running line1.press"]
        );
    }

    #[tokio::test]
    async fn feed_ends_when_the_sink_is_gone_without_new_input() {
        let (_tx_in, rx_in) = mpsc::channel::<Input>(8);
        let (tx_out, rx_out) = mpsc::channel(8);
        let (_stop_tx, stop_rx) = watch::channel(false);
        let (alive, _alive_rx) = watch::channel(false);
        drop(rx_out);
        let done = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            feed(rx_in, tx_out, stop_rx, model(), alive),
        )
        .await;
        assert!(done.is_ok(), "the feeder must notice the closed sink");
    }
}
