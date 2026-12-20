//! Mapping from raw connector readings to canonical samples (FR-D01..FR-D03).
//!
//! Looks up the point's declared type, converts the value exactly or marks the sample bad,
//! downgrades non-finite floats, and assigns the daemon epoch and per-point sequence number.
//! Scaling, deadband and stale detection are Phase 2.

use heptgon_config::Config;
use heptgon_config::model::ConnectorKind;
use heptgon_connector_sdk::{ConnectorError, PointSpec, Reading};
use heptgon_connector_sim::{SimConnector, SimOptions, Window};
use heptgon_core::epoch::{EpochError, Sequencer, SequencerError};
use heptgon_core::hierarchy::PointId;
use heptgon_core::names::Segment;
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::sample::{Sample, SampleError, SampleParts, SourceRef};
use heptgon_core::time::UtcTime;
use heptgon_core::value::DataType;
use thiserror::Error;

/// A connection ready to be supervised.
#[derive(Debug)]
pub(crate) struct ConnectionPlan {
    pub(crate) id: Segment,
    /// Index of this connection's first point in the daemon-wide point numbering.
    pub(crate) offset: usize,
    pub(crate) specs: Vec<PointSpec>,
    pub(crate) connector: SimConnector,
    /// Scheduling of this connection (FR-C03).
    pub(crate) schedule: heptgon_config::model::ScheduleSettings,
    /// The connection's default polling interval, the default start jitter window.
    pub(crate) interval: std::time::Duration,
}

/// Builds every connector. A wrong point address is reported here, before anything starts.
pub(crate) fn build_plan(config: &Config) -> Result<Vec<ConnectionPlan>, ConnectorError> {
    let mut plans = Vec::new();
    let mut offset = 0;
    for conn in &config.connections {
        let specs: Vec<PointSpec> = conn
            .points
            .iter()
            .map(|p| PointSpec {
                id: conn.point_id(p),
                address: p.address.clone(),
                data_type: p.data_type.clone(),
                interval: p.interval,
            })
            .collect();
        let connector = match conn.connector {
            ConnectorKind::Sim => {
                let s = conn.sim;
                let options = SimOptions {
                    seed: s.seed,
                    source_timestamps: s.source_timestamps,
                    disconnect: s.disconnect.map(|w| Window {
                        every: w.every,
                        duration: w.duration,
                    }),
                    read_timeout: s.read_timeout.map(|w| Window {
                        every: w.every,
                        duration: w.duration,
                    }),
                };
                SimConnector::new(options, &specs).map_err(|e| match e {
                    ConnectorError::Config(m) => {
                        ConnectorError::Config(format!("connection '{}': {m}", conn.id))
                    }
                    other => other,
                })?
            }
        };
        let n = specs.len();
        plans.push(ConnectionPlan {
            id: conn.id.clone(),
            offset,
            specs,
            connector,
            schedule: conn.schedule,
            interval: conn.interval,
        });
        offset += n;
    }
    Ok(plans)
}

#[derive(Debug, Error)]
pub(crate) enum MapError {
    #[error("random source failed: {0}")]
    Epoch(#[from] EpochError),
    #[error(transparent)]
    Sequencer(#[from] SequencerError),
    #[error("internal error: {0}")]
    Sample(#[from] SampleError),
    #[error("unknown point index {0}")]
    UnknownPoint(usize),
}

#[derive(Debug)]
struct PointInfo {
    id: PointId,
    address: String,
    connection: Segment,
    data_type: DataType,
}

/// Turns readings into samples. One per daemon: the epoch is per daemon (ADR-0007).
#[derive(Debug)]
pub(crate) struct Mapper {
    points: Vec<PointInfo>,
    sequencer: Sequencer,
}

impl Mapper {
    pub(crate) fn new(plan: &[ConnectionPlan]) -> Result<Self, MapError> {
        let points: Vec<PointInfo> = plan
            .iter()
            .flat_map(|c| {
                c.specs.iter().map(|s| PointInfo {
                    id: s.id.clone(),
                    address: s.address.clone(),
                    connection: c.id.clone(),
                    data_type: s.data_type.clone(),
                })
            })
            .collect();
        let sequencer = Sequencer::new(points.len())?;
        Ok(Self { points, sequencer })
    }

    pub(crate) fn sequencer(&self) -> &Sequencer {
        &self.sequencer
    }

    /// Maps one reading. `index` is the daemon-wide point number.
    pub(crate) fn map(
        &mut self,
        index: usize,
        reading: Reading,
        edge_ts: UtcTime,
    ) -> Result<Sample, MapError> {
        let info = self
            .points
            .get(index)
            .ok_or(MapError::UnknownPoint(index))?;
        let Reading {
            value,
            mut quality,
            mut reason,
            source_ts,
        } = reading;

        let mut value = match value {
            // A bad reading must not carry a value (FR-C05).
            Some(_) if quality == Quality::Bad => None,
            Some(v) => match v.coerce(&info.data_type) {
                Ok(converted) => Some(converted),
                Err(e) => {
                    quality = Quality::Bad;
                    reason = Some(e.quality_reason());
                    None
                }
            },
            None => {
                if quality != Quality::Bad {
                    quality = Quality::Bad;
                    reason = Some(QualityReason::Unknown);
                }
                None
            }
        };
        if quality == Quality::Good && value.as_ref().is_some_and(|v| v.has_non_finite()) {
            quality = Quality::Uncertain;
            reason = Some(QualityReason::NonFinite);
        }
        if quality == Quality::Good {
            reason = None;
        } else if reason.is_none() {
            reason = Some(QualityReason::Unknown);
        }
        if quality == Quality::Bad {
            value = None;
        }

        let assigned = self.sequencer.next(index)?;
        let info = self
            .points
            .get(index)
            .ok_or(MapError::UnknownPoint(index))?;
        Ok(Sample::new(SampleParts {
            point: info.id.clone(),
            value,
            quality,
            quality_reason: reason,
            source_ts,
            edge_ts,
            seq: assigned.seq,
            epoch: assigned.epoch,
            source: SourceRef {
                connection: info.connection.clone(),
                address: info.address.clone(),
            },
        })?)
    }
}

#[cfg(test)]
mod tests {
    use heptgon_core::value::Value;

    use super::*;

    const YAML: &str = "\
node: { id: n1, enterprise: e, site: s }
sinks: [{ id: j, type: mqtt-json, url: 'mqtt://localhost', queue: { overflow: drop_oldest } }]
connections:
  - id: c1
    connector: sim
    asset: a1
    points:
      - { path: f, address: sine, type: float64 }
      - { path: i, address: counter, type: int16 }
  - id: c2
    connector: sim
    asset: a2
    points:
      - { path: t, address: toggle, type: bool }
";

    fn mapper() -> (Mapper, Vec<ConnectionPlan>) {
        let config = Config::parse(YAML).unwrap();
        let plan = build_plan(&config).unwrap();
        (Mapper::new(&plan).unwrap(), plan)
    }

    fn now() -> UtcTime {
        UtcTime::from_unix_nanos(1_700_000_000_000_000_000).unwrap()
    }

    #[test]
    fn plan_numbers_points_across_connections() {
        let (_, plan) = mapper();
        assert_eq!(
            plan.iter()
                .map(|p| (p.offset, p.specs.len()))
                .collect::<Vec<_>>(),
            [(0, 2), (2, 1)]
        );
    }

    #[test]
    fn bad_sim_address_is_reported_with_the_connection() {
        let config = Config::parse(&YAML.replace("address: toggle", "address: wobble")).unwrap();
        let err = build_plan(&config).unwrap_err();
        assert_eq!(
            err,
            ConnectorError::Config("connection 'c2': point 'a2/t': unknown signal 'wobble'".into())
        );
    }

    #[test]
    fn good_reading_is_converted_and_numbered() {
        let (mut m, _) = mapper();
        let s = m.map(1, Reading::good(Value::I64(7), None), now()).unwrap();
        assert_eq!(s.value(), Some(&Value::I16(7)));
        assert_eq!(s.quality(), Quality::Good);
        assert_eq!(s.seq().get(), 1);
        assert_eq!(s.epoch(), m.sequencer().epoch());
        let s2 = m.map(1, Reading::good(Value::I64(8), None), now()).unwrap();
        assert_eq!(s2.seq().get(), 2);
        let other = m
            .map(0, Reading::good(Value::F64(1.5), None), now())
            .unwrap();
        assert_eq!(other.seq().get(), 1, "each point has its own counter");
    }

    #[test]
    fn inexact_conversion_becomes_bad_type_mismatch() {
        let (mut m, _) = mapper();
        let s = m
            .map(1, Reading::good(Value::I64(70_000), None), now())
            .unwrap();
        assert_eq!((s.quality(), s.value()), (Quality::Bad, None));
        assert!(s.quality_reason().is_some());
        let s = m
            .map(1, Reading::good(Value::String("x".into()), None), now())
            .unwrap();
        assert_eq!(s.quality(), Quality::Bad);
    }

    #[test]
    fn nan_is_downgraded_to_uncertain_non_finite() {
        let (mut m, _) = mapper();
        let s = m
            .map(0, Reading::good(Value::F64(f64::NAN), None), now())
            .unwrap();
        assert_eq!(
            (s.quality(), s.quality_reason()),
            (Quality::Uncertain, Some(QualityReason::NonFinite))
        );
        assert!(s.value().is_some());
    }

    #[test]
    fn bad_never_keeps_a_value_and_gaps_get_a_reason() {
        let (mut m, _) = mapper();
        let sneaky = Reading {
            value: Some(Value::F64(1.0)),
            quality: Quality::Bad,
            reason: Some(QualityReason::CommFailure),
            source_ts: None,
        };
        let s = m.map(0, sneaky, now()).unwrap();
        assert_eq!((s.quality(), s.value()), (Quality::Bad, None));
        let empty_good = Reading {
            value: None,
            quality: Quality::Good,
            reason: None,
            source_ts: None,
        };
        let s = m.map(0, empty_good, now()).unwrap();
        assert_eq!(
            (s.quality(), s.quality_reason()),
            (Quality::Bad, Some(QualityReason::Unknown))
        );
        let no_reason = Reading {
            value: Some(Value::F64(1.0)),
            quality: Quality::Uncertain,
            reason: None,
            source_ts: None,
        };
        let s = m.map(0, no_reason, now()).unwrap();
        assert_eq!(s.quality_reason(), Some(QualityReason::Unknown));
    }

    #[test]
    fn source_timestamp_is_kept() {
        let (mut m, _) = mapper();
        let t = UtcTime::from_unix_nanos(1_600_000_000_000_000_000).unwrap();
        let s = m
            .map(0, Reading::good(Value::F64(1.0), Some(t)), now())
            .unwrap();
        assert_eq!(s.source_ts(), Some(t));
        assert_eq!(s.ts(), t);
    }

    #[test]
    fn unknown_point_is_an_error() {
        let (mut m, _) = mapper();
        assert!(matches!(
            m.map(9, Reading::bad(QualityReason::Timeout), now()),
            Err(MapError::UnknownPoint(9))
        ));
    }
}
