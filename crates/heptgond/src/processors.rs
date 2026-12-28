//! Calls the processor plugins of a connection on their intervals (FR-D14, ADR-0046). The answers
//! go into the pipeline as readings of the output points, like those of the connector.

use std::sync::{Arc, Mutex};

use heptgon_connector_sdk::{Event, PointReading};
use heptgon_core::hierarchy::PointId;
use heptgon_core::names::Segment;
use heptgon_core::time::UtcTime;
use heptgon_plugin_host::Processor;
use tokio::sync::{mpsc, watch};
use tokio::time::MissedTickBehavior;

use crate::derived::Source;
use crate::pipeline::Mapper;
use crate::status::DaemonStatus;

/// A processor ready to run.
#[derive(Debug)]
pub(crate) struct ProcessorPlan {
    pub(crate) id: Segment,
    pub(crate) processor: Processor,
    pub(crate) inputs: Vec<Source>,
    /// The points it computes, in the order of its answers.
    pub(crate) outputs: Vec<PointId>,
    pub(crate) interval: std::time::Duration,
}

/// Runs until `stop` says so. The outputs have the reading indices from `first` on.
pub(crate) async fn run(
    mut plan: ProcessorPlan,
    first: usize,
    connection: Segment,
    mapper: Arc<Mutex<Mapper>>,
    status: Arc<DaemonStatus>,
    tx: mpsc::Sender<Event>,
    mut stop: watch::Receiver<bool>,
) {
    let mut timer = tokio::time::interval(plan.interval);
    // A call that takes long skips the ones it covered.
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // The first call is due after one interval, when the inputs have been read.
    timer.reset();
    let mut failing = false;
    loop {
        tokio::select! {
            _ = stop.wait_for(|s| *s) => break,
            _ = timer.tick() => {}
        }
        let inputs = match mapper.lock() {
            Ok(m) => plan
                .inputs
                .iter()
                .map(|s| m.input(s))
                .collect::<Option<Vec<_>>>(),
            Err(_) => break,
        };
        // Nothing to say before every input was read once.
        let Some(inputs) = inputs else { continue };
        let step = tokio::select! {
            _ = stop.wait_for(|s| *s) => break,
            step = plan.processor.step(&inputs, UtcTime::now()) => step,
        };
        if let Some(error) = &step.error {
            status.processor_failed(connection.as_str(), plan.id.as_str());
            // Once per failure, not once per interval.
            if !failing {
                tracing::warn!(connection = %connection, processor = %plan.id, error, "processor failed");
            }
            failing = true;
        } else if failing && step.readings.iter().any(|r| r.value.is_some()) {
            tracing::info!(connection = %connection, processor = %plan.id, "processor answers again");
            failing = false;
        }
        for (i, reading) in step
            .readings
            .into_iter()
            .take(plan.outputs.len())
            .enumerate()
        {
            let event = Event::Reading(PointReading {
                index: first + i,
                reading,
                edge_ts: UtcTime::now(),
            });
            if tx.send(event).await.is_err() {
                return;
            }
        }
    }
    plan.processor.stop().await;
}
