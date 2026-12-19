//! The sink lifecycle (FR-J05, FR-J06, ADR-0005 section 6, ADR-0006).
//!
//! One task owns the publishing. A second task only drives the MQTT event loop, so a full
//! request queue can never stop the connection from being serviced.
//!
//! * While the broker is unreachable the sink does not read its input channel. The channel
//!   fills and the connectors pause (backpressure). Nothing is buffered or replayed in
//!   Phase 1.
//! * On every (re)connect the sink republishes: node status, connection statuses, `meta`,
//!   then the latest sample of every point as retained state.
//! * The node status is republished every `heartbeat_s`.
//! * On shutdown it publishes an explicit offline status and disconnects cleanly.

use std::collections::HashMap;
use std::time::Duration;

use heptgon_connector_sdk::{ConnectionState, StateChange};
use heptgon_core::hierarchy::{AssetPath, PointId};
use heptgon_core::names::Segment;
use heptgon_core::sample::Sample;
use heptgon_core::time::UtcTime;
use heptgon_core::topic::Namespace;
use thiserror::Error;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, MissedTickBehavior};

use crate::client::{Events, LinkError, LinkEvent, Publisher};
use crate::encode::{
    EncodeError, NodeInfo, OfflineReason, Options, PointMeta, connection_event_message,
    connection_event_payload, connection_status_message, connection_status_payload, data_message,
    meta_message, node_offline_payload, node_online_payload, node_status_message,
};
use crate::message::Message;

/// What the sink needs to know about the node.
#[derive(Debug, Clone)]
pub struct Setup {
    /// Topic namespace.
    pub ns: Namespace,
    /// Node identity.
    pub node: NodeInfo,
    /// Publication options.
    pub options: Options,
    /// Every configured point, for `meta`.
    pub points: Vec<PointMeta>,
    /// Every connection and the asset it maps to, for events.
    pub connections: Vec<ConnectionInfo>,
    /// Time allowed for the broker to take the final messages on shutdown.
    pub shutdown_grace: Duration,
}

/// A connection and its asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionInfo {
    /// Connection id.
    pub id: Segment,
    /// The asset its points belong to.
    pub asset: AssetPath,
}

/// What flows into the sink.
#[derive(Debug, Clone)]
pub enum Input {
    /// A live sample.
    Sample(Sample),
    /// A connection changed state.
    Connection(StateChange),
}

/// The sink's state, for the status API.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SinkStatus {
    /// Connected to the broker.
    pub connected: bool,
    /// Times the broker connection was (re)established.
    pub connects: u64,
    /// Messages handed to the MQTT client.
    pub published: u64,
    /// The last connection problem, for logs and `status`. No credentials.
    pub last_error: Option<String>,
}

/// Why the sink stopped.
#[derive(Debug, Error)]
pub enum SinkError {
    /// A topic could not be built.
    #[error(transparent)]
    Encode(#[from] EncodeError),
    /// The MQTT client is gone.
    #[error(transparent)]
    Link(#[from] LinkError),
}

struct State<P: Publisher> {
    setup: Setup,
    publisher: P,
    latest: HashMap<PointId, Sample>,
    connections: HashMap<Segment, StateChange>,
    status: watch::Sender<SinkStatus>,
}

impl<P: Publisher> State<P> {
    async fn send(&self, message: Message) -> Result<(), SinkError> {
        self.publisher.publish(&message).await?;
        self.status.send_modify(|s| s.published += 1);
        Ok(())
    }

    async fn node_online(&self) -> Result<(), SinkError> {
        let payload = node_online_payload(&self.setup.node, UtcTime::now());
        let m = node_status_message(
            &self.setup.ns,
            &self.setup.node,
            payload,
            &self.setup.options,
        )?;
        self.send(m).await
    }

    async fn connection_status(&self, change: &StateChange) -> Result<(), SinkError> {
        let payload = connection_status_payload(
            &change.connection,
            change.state,
            change.since,
            UtcTime::now(),
            change.error_code,
        );
        let m = connection_status_message(
            &self.setup.ns,
            &self.setup.node.node,
            &change.connection,
            payload,
            &self.setup.options,
        )?;
        self.send(m).await
    }

    /// Everything the broker may have lost, in the order ADR-0005 prescribes.
    async fn republish_all(&self) -> Result<(), SinkError> {
        self.node_online().await?;
        for change in self.connections.values() {
            self.connection_status(change).await?;
        }
        for meta in &self.setup.points {
            let m = meta_message(
                &self.setup.ns,
                &self.setup.node.node,
                meta,
                &self.setup.options,
            )?;
            self.send(m).await?;
        }
        for sample in self.latest.values() {
            // Live state, never a replay (ADR-0006).
            let m = data_message(&self.setup.ns, sample, false, &self.setup.options)?;
            self.send(m).await?;
        }
        Ok(())
    }

    async fn handle(&mut self, input: Input) -> Result<(), SinkError> {
        match input {
            Input::Sample(sample) => {
                let m = data_message(&self.setup.ns, &sample, false, &self.setup.options)?;
                self.latest.insert(sample.point().clone(), sample);
                self.send(m).await
            }
            Input::Connection(change) => {
                let from = self
                    .connections
                    .get(&change.connection)
                    .map_or(ConnectionState::Disconnected, |c| c.state);
                self.connection_status(&change).await?;
                if let Some(info) = self
                    .setup
                    .connections
                    .iter()
                    .find(|c| c.id == change.connection)
                {
                    let payload = connection_event_payload(
                        &change.connection,
                        from,
                        change.state,
                        change.since,
                        change.error_code,
                    );
                    let m = connection_event_message(
                        &self.setup.ns,
                        &info.asset,
                        payload,
                        &self.setup.options,
                    )?;
                    self.send(m).await?;
                }
                self.connections.insert(change.connection.clone(), change);
                Ok(())
            }
        }
    }
}

async fn shutdown_requested(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|stop| *stop).await;
}

/// Runs the sink until `shutdown` turns `true` or the input channel closes.
///
/// `heartbeat_s` comes from `setup.node`. On exit the offline status has been published and the
/// client disconnected cleanly (if the broker was reachable).
///
/// # Errors
/// Returns an error if a topic is invalid or the MQTT client has shut down unexpectedly.
pub async fn run<P: Publisher, E: Events>(
    setup: Setup,
    publisher: P,
    events: E,
    mut input: mpsc::Receiver<Input>,
    mut shutdown: watch::Receiver<bool>,
    status: watch::Sender<SinkStatus>,
) -> Result<(), SinkError> {
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let pump = tokio::spawn(async move {
        let mut events = events;
        loop {
            match events.next().await {
                LinkEvent::Other => {}
                other => {
                    if event_tx.send(other).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let period = Duration::from_secs(u64::from(setup.node.heartbeat_s.max(1)));
    let grace = setup.shutdown_grace;
    let mut heartbeat = tokio::time::interval_at(Instant::now() + period, period);
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);

    let mut state = State {
        setup,
        publisher,
        latest: HashMap::new(),
        connections: HashMap::new(),
        status,
    };
    let mut connected = false;

    let result: Result<(), SinkError> = async {
        loop {
            tokio::select! {
                biased;
                () = shutdown_requested(&mut shutdown) => return Ok(()),
                event = event_rx.recv() => match event {
                    Some(LinkEvent::Connected { .. }) => {
                        connected = true;
                        state.status.send_modify(|s| {
                            s.connected = true;
                            s.connects += 1;
                            s.last_error = None;
                        });
                        state.republish_all().await?;
                    }
                    Some(LinkEvent::Disconnected { reason }) => {
                        connected = false;
                        state.status.send_modify(|s| {
                            s.connected = false;
                            s.last_error = Some(reason);
                        });
                    }
                    Some(LinkEvent::Other | LinkEvent::Delivered { .. } | LinkEvent::Rejected { .. }) => {}
                    None => return Ok(()),
                },
                _ = heartbeat.tick(), if connected => state.node_online().await?,
                next = input.recv(), if connected => match next {
                    Some(i) => state.handle(i).await?,
                    None => return Ok(()),
                },
            }
        }
    }
    .await;

    if connected && result.is_ok() {
        // Deliver what is already queued (for example the final connection states), so a
        // clean stop does not lose them.
        while let Ok(pending) = input.try_recv() {
            state.handle(pending).await?;
        }
        let payload = node_offline_payload(
            &state.setup.node,
            OfflineReason::Shutdown,
            Some(UtcTime::now()),
        );
        let offline = node_status_message(
            &state.setup.ns,
            &state.setup.node,
            payload,
            &state.setup.options,
        )?;
        state.send(offline).await?;
        let _ = state.publisher.disconnect().await;
        // Keep servicing the connection until the client reports it is closed.
        let _ = tokio::time::timeout(grace, async {
            while let Some(e) = event_rx.recv().await {
                if matches!(e, LinkEvent::Disconnected { .. }) {
                    break;
                }
            }
        })
        .await;
    }
    pump.abort();
    state.status.send_modify(|s| s.connected = false);
    result
}
