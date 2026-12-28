//! Runs a processor plugin (ADR-0046): a program that computes points from other points.
//!
//! The rules (FR-C05): a bad input gives bad outputs without a call; an uncertain input gives at
//! most uncertain outputs; a program that hangs, ends or answers wrongly makes its outputs bad and
//! nothing else. It is started again with a growing pause.

use std::time::{Duration, Instant};

use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec, Reading};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::time::UtcTime;
use heptgon_core::value::DataType;
use heptgon_plugin_proto::{error, reading, to_reading, v1};
use tokio::time::timeout;

use crate::{PluginConnector, PluginOptions, refuse};

/// Pause before the first new start, doubled after each failure up to `MAX_PAUSE`.
const PAUSE: Duration = Duration::from_secs(1);
const MAX_PAUSE: Duration = Duration::from_secs(60);

/// The outputs of one call.
#[derive(Debug)]
pub struct Step {
    /// One reading for each output, whatever happened.
    pub readings: Vec<Reading>,
    /// What failed, if the program did. The text is cut and has no secrets of the daemon.
    pub error: Option<String>,
}

/// One processor and the process that runs it.
#[derive(Debug)]
pub struct Processor {
    plugin: PluginConnector,
    outputs: Vec<DataType>,
    deadline: Duration,
    pause: Duration,
    not_before: Option<Instant>,
}

fn reason(e: &ConnectorError) -> QualityReason {
    match e {
        ConnectorError::Timeout(_) => QualityReason::Timeout,
        ConnectorError::Config(_) => QualityReason::ConfigError,
        _ => QualityReason::CommFailure,
    }
}

impl Processor {
    /// Keeps the settings; the program starts at the first call. `deadline` bounds one call.
    #[must_use]
    pub fn new(
        options: PluginOptions,
        inputs: Vec<String>,
        outputs: &[PointSpec],
        deadline: Duration,
    ) -> Self {
        let mut plugin = PluginConnector::new(options, outputs);
        plugin.inputs = inputs;
        Self {
            plugin,
            outputs: outputs.iter().map(|p| p.data_type.clone()).collect(),
            deadline,
            pause: PAUSE,
            not_before: None,
        }
    }

    fn all(&self, why: QualityReason, error: Option<String>) -> Step {
        Step {
            readings: self.outputs.iter().map(|_| Reading::bad(why)).collect(),
            error,
        }
    }

    /// Kills the program and waits before the next start.
    fn failed(&mut self, why: QualityReason, error: String) -> Step {
        // Dropping the session kills the process; a program that hangs would not answer.
        self.plugin.session = None;
        self.not_before = Some(Instant::now() + self.pause);
        self.pause = (self.pause * 2).min(MAX_PAUSE);
        self.all(why, Some(error))
    }

    async fn call(
        &mut self,
        inputs: &[Reading],
        at: UtcTime,
    ) -> Result<Vec<v1::Reading>, ConnectorError> {
        if self.plugin.session.is_none() {
            self.plugin.connect().await?;
        }
        let session = self.plugin.session()?;
        if !session.process {
            return Err(refuse("the program is not a processor"));
        }
        let mut client = session.client.clone();
        let request = v1::ProcessRequest {
            inputs: inputs.iter().map(reading).collect(),
            unix_nanos: i64::try_from(at.unix_nanos()).unwrap_or(i64::MAX),
        };
        let mut request = tonic::Request::new(request);
        request.set_timeout(self.deadline);
        let reply = timeout(self.deadline, client.process(request))
            .await
            .map_err(|_| ConnectorError::Timeout("processor".into()))?
            .map_err(|s| error(&s))?;
        Ok(reply.into_inner().readings)
    }

    /// Computes the outputs from `inputs`.
    pub async fn step(&mut self, inputs: &[Reading], at: UtcTime) -> Step {
        if let Some(bad) = inputs.iter().find(|r| r.quality == Quality::Bad) {
            return self.all(bad.reason.unwrap_or(QualityReason::Unknown), None);
        }
        if self.plugin.session.is_none() && self.not_before.is_some_and(|t| Instant::now() < t) {
            return self.all(QualityReason::CommFailure, None);
        }
        let answer = match self.call(inputs, at).await {
            Ok(answer) => answer,
            // A program that ends in a call gives a protocol error: that is a lost connection.
            Err(e) => return self.failed(reason(&e), e.to_string()),
        };
        if answer.len() != self.outputs.len() {
            let error = "the processor answered with another number of outputs".into();
            return self.failed(QualityReason::TypeMismatch, error);
        }
        self.pause = PAUSE;
        let doubt = inputs.iter().find(|r| r.quality == Quality::Uncertain);
        let readings = answer
            .into_iter()
            .zip(&self.outputs)
            .map(|(r, ty)| {
                let mut r = to_reading(r, ty);
                if r.value.as_ref().is_some_and(|v| v.has_non_finite()) {
                    return Reading::bad(QualityReason::NonFinite);
                }
                if let Some(doubt) = doubt
                    && r.quality == Quality::Good
                {
                    r.quality = Quality::Uncertain;
                    r.reason = doubt.reason.or(Some(QualityReason::Unknown));
                }
                r
            })
            .collect();
        Step {
            readings,
            error: None,
        }
    }

    /// Ends the program.
    pub async fn stop(&mut self) {
        self.plugin.disconnect().await;
    }
}
