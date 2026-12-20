//! Simulator connector: sine, ramp, counter, toggle, constant, random, and fault injection.
//!
//! Requirements: FR-C06 and PRD 4.3. The simulator is read-only like every connector.
//! Address syntax: see [`SimConnector`].

mod signal;

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use heptgon_connector_sdk::{Capabilities, Connector, ConnectorError, PointSpec, Reading};
use heptgon_core::hierarchy::PointId;
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::time::UtcTime;
use heptgon_core::value::DataType;
use tokio::time::Instant;

use signal::{PointFault, Signal};

/// A repeating window: the fault is active for the last `duration` of every `every`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// Length of one cycle.
    pub every: Duration,
    /// How long the fault lasts at the end of the cycle. Less than `every`.
    pub duration: Duration,
}

impl Window {
    fn active(self, elapsed: Duration) -> bool {
        let cycle = self.every.as_millis().max(1);
        let pos = elapsed.as_millis() % cycle;
        pos >= cycle.saturating_sub(self.duration.as_millis())
    }
}

/// Connection-level settings and faults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimOptions {
    /// Seed of the `random` signal.
    pub seed: u64,
    /// Add a source timestamp to readings (`tsrc: source`). Off gives edge timestamps.
    pub source_timestamps: bool,
    /// Drop the connection periodically.
    pub disconnect: Option<Window>,
    /// Make reads hang periodically, so the supervisor times them out.
    pub read_timeout: Option<Window>,
}

impl Default for SimOptions {
    fn default() -> Self {
        Self {
            seed: 1,
            source_timestamps: true,
            disconnect: None,
            read_timeout: None,
        }
    }
}

/// The simulator.
///
/// Point addresses are `kind[:key=value,...]`; see the `signal` module table. Add
/// `fault=bad|uncertain|nan` to force a quality on one point. Addresses are checked in
/// [`SimConnector::new`], so a wrong address stops the daemon at start-up.
#[derive(Debug)]
pub struct SimConnector {
    options: SimOptions,
    created: Instant,
    connected: AtomicBool,
    signals: HashMap<PointId, Mutex<Signal>>,
}

impl SimConnector {
    /// Builds the simulator for `points`.
    ///
    /// # Errors
    /// Returns [`ConnectorError::Config`] naming the point if an address is invalid.
    pub fn new(options: SimOptions, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        let mut signals = HashMap::new();
        for (i, p) in points.iter().enumerate() {
            let seed = options
                .seed
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .wrapping_add(i as u64 + 1);
            let signal = Signal::parse(&p.address, seed, &p.data_type).map_err(|e| match e {
                ConnectorError::Config(m) => {
                    ConnectorError::Config(format!("point '{}': {m}", p.id))
                }
                other => other,
            })?;
            signals.insert(p.id.clone(), Mutex::new(signal));
        }
        Ok(Self {
            options,
            created: Instant::now(),
            connected: AtomicBool::new(false),
            signals,
        })
    }

    fn disconnect_active(&self) -> bool {
        self.options
            .disconnect
            .is_some_and(|w| w.active(self.created.elapsed()))
    }
}

impl Connector for SimConnector {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            browse: false,
            read: true,
            subscribe: false,
            batch: true,
            data_types: vec![
                DataType::Bool,
                DataType::Int8,
                DataType::Int16,
                DataType::Int32,
                DataType::Int64,
                DataType::UInt8,
                DataType::UInt16,
                DataType::UInt32,
                DataType::UInt64,
                DataType::Float32,
                DataType::Float64,
                DataType::String,
            ],
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        if self.disconnect_active() {
            return Err(ConnectorError::Connect("simulated disconnect".into()));
        }
        self.connected.store(true, Ordering::SeqCst);
        Ok(())
    }

    async fn disconnect(&mut self) {
        self.connected.store(false, Ordering::SeqCst);
    }

    async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
        if !self.connected.load(Ordering::SeqCst) {
            return Err(ConnectorError::Connect("not connected".into()));
        }
        if self.disconnect_active() {
            self.connected.store(false, Ordering::SeqCst);
            return Err(ConnectorError::Connect("simulated disconnect".into()));
        }
        if self
            .options
            .read_timeout
            .is_some_and(|w| w.active(self.created.elapsed()))
        {
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
        let t = self.created.elapsed().as_secs_f64();
        let source_ts = self.options.source_timestamps.then(UtcTime::now);
        points
            .iter()
            .map(|p| {
                let cell = self.signals.get(&p.id).ok_or_else(|| {
                    ConnectorError::Config(format!("point '{}' was not configured", p.id))
                })?;
                let mut signal = cell
                    .lock()
                    .map_err(|_| ConnectorError::Protocol("signal state poisoned".into()))?;
                if signal.fault == Some(PointFault::Bad) {
                    return Ok(Reading::bad(QualityReason::SimulatedFault));
                }
                let value = match signal.next(t, &p.data_type) {
                    Ok(v) => v,
                    // A value that cannot be represented is one bad point, not a dead link.
                    Err(ConnectorError::Protocol(_)) => {
                        return Ok(Reading::bad(QualityReason::TypeMismatch));
                    }
                    Err(e) => return Err(e),
                };
                Ok(if signal.fault == Some(PointFault::Uncertain) {
                    Reading {
                        value: Some(value),
                        quality: Quality::Uncertain,
                        reason: Some(QualityReason::SimulatedFault),
                        source_ts,
                    }
                } else {
                    Reading::good(value, source_ts)
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointPath};
    use heptgon_core::value::Value;

    use super::*;

    fn spec(name: &str, address: &str, ty: DataType) -> PointSpec {
        let h = Hierarchy::new(&[Level::Asset]).unwrap();
        PointSpec {
            id: PointId::new(
                AssetPath::parse(&h, "a1").unwrap(),
                PointPath::parse(name).unwrap(),
            ),
            address: address.into(),
            data_type: ty,
            interval: Duration::from_millis(100),
        }
    }

    #[test]
    fn invalid_address_names_the_point() {
        let err = SimConnector::new(
            SimOptions::default(),
            &[spec("p", "wave", DataType::Float64)],
        )
        .unwrap_err();
        assert_eq!(
            err,
            ConnectorError::Config("point 'a1/p': unknown signal 'wave'".into())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn reads_one_reading_per_point_with_source_time() {
        let points = vec![
            spec("a", "sine", DataType::Float64),
            spec("b", "counter", DataType::Int32),
        ];
        let mut sim = SimConnector::new(SimOptions::default(), &points).unwrap();
        assert!(
            sim.read(&points).await.is_err(),
            "read before connect must fail"
        );
        sim.connect().await.unwrap();
        let r = sim.read(&points).await.unwrap();
        assert_eq!(r.len(), 2);
        assert!(
            r.iter()
                .all(|x| x.quality == Quality::Good && x.source_ts.is_some())
        );
        assert_eq!(r[1].value, Some(Value::I32(0)));
        assert_eq!(
            sim.read(&points).await.unwrap()[1].value,
            Some(Value::I32(1))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn source_timestamps_can_be_off() {
        let points = vec![spec("a", "sine", DataType::Float64)];
        let opts = SimOptions {
            source_timestamps: false,
            ..SimOptions::default()
        };
        let mut sim = SimConnector::new(opts, &points).unwrap();
        sim.connect().await.unwrap();
        assert_eq!(sim.read(&points).await.unwrap()[0].source_ts, None);
    }

    #[tokio::test(start_paused = true)]
    async fn forced_point_faults() {
        let points = vec![
            spec("bad", "sine:fault=bad", DataType::Float64),
            spec("unc", "sine:fault=uncertain", DataType::Float64),
            spec("nan", "sine:fault=nan", DataType::Float64),
            spec("big", "sine:amplitude=1e9", DataType::Int16),
        ];
        let mut sim = SimConnector::new(SimOptions::default(), &points).unwrap();
        sim.connect().await.unwrap();
        tokio::time::advance(Duration::from_millis(2500)).await;
        let r = sim.read(&points).await.unwrap();
        assert_eq!(
            (r[0].quality, r[0].value.clone(), r[0].reason),
            (Quality::Bad, None, Some(QualityReason::SimulatedFault))
        );
        assert_eq!(
            (r[1].quality, r[1].reason),
            (Quality::Uncertain, Some(QualityReason::SimulatedFault))
        );
        assert!(r[1].value.is_some());
        assert!(matches!(r[2].value, Some(Value::F64(x)) if x.is_nan()));
        assert_eq!(
            (r[3].quality, r[3].reason),
            (Quality::Bad, Some(QualityReason::TypeMismatch))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn disconnect_window_drops_the_link() {
        let points = vec![spec("a", "sine", DataType::Float64)];
        let opts = SimOptions {
            disconnect: Some(Window {
                every: Duration::from_secs(10),
                duration: Duration::from_secs(3),
            }),
            ..SimOptions::default()
        };
        let mut sim = SimConnector::new(opts, &points).unwrap();
        sim.connect().await.unwrap();
        assert!(sim.read(&points).await.is_ok());
        tokio::time::advance(Duration::from_secs(8)).await; // inside 7..10
        assert!(matches!(
            sim.read(&points).await,
            Err(ConnectorError::Connect(_))
        ));
        assert!(matches!(
            sim.connect().await,
            Err(ConnectorError::Connect(_))
        ));
        tokio::time::advance(Duration::from_secs(3)).await; // 11 s: back up
        sim.connect().await.unwrap();
        assert!(sim.read(&points).await.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_window_hangs_reads_until_the_supervisor_cuts_them_off() {
        let points = vec![spec("a", "sine", DataType::Float64)];
        let opts = SimOptions {
            read_timeout: Some(Window {
                every: Duration::from_secs(10),
                duration: Duration::from_secs(5),
            }),
            ..SimOptions::default()
        };
        let mut sim = SimConnector::new(opts, &points).unwrap();
        sim.connect().await.unwrap();
        tokio::time::advance(Duration::from_secs(6)).await;
        let hung = tokio::time::timeout(Duration::from_secs(1), sim.read(&points)).await;
        assert!(hung.is_err(), "read should hang inside the window");
    }

    #[test]
    fn window_math() {
        let w = Window {
            every: Duration::from_secs(10),
            duration: Duration::from_secs(2),
        };
        assert!(!w.active(Duration::from_secs(7)));
        assert!(w.active(Duration::from_secs(8)));
        assert!(w.active(Duration::from_secs(9)));
        assert!(!w.active(Duration::from_secs(10)));
        assert!(w.active(Duration::from_secs(19)));
    }

    #[tokio::test]
    async fn passes_the_sdk_conformance_checks() {
        let points = vec![
            spec("a", "sine:period_s=2", DataType::Float64),
            spec("b", "counter", DataType::Int32),
            spec("c", "toggle", DataType::Bool),
            spec("d", "constant:value=run", DataType::String),
            spec("e", "sine:fault=bad", DataType::Float64),
        ];
        let sim = SimConnector::new(SimOptions::default(), &points).unwrap();
        heptgon_connector_sdk::conformance::check_basic(sim, points)
            .await
            .unwrap();
    }
}
