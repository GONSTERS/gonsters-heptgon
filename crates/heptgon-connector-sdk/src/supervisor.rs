//! The basic supervisor: one task per connection (FR-C02, FR-C05). The full scheduler
//! (batching, concurrency, rate limits) is Phase 2.

use std::time::Duration;

use heptgon_core::names::Segment;
use heptgon_core::time::UtcTime;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::connector::{Connector, ConnectorError, PointSpec, Reading};
use crate::state::{ConnectionState, StateChange};

/// Supervisor timing.
#[derive(Debug, Clone)]
pub struct Settings {
    /// Longest wait for `connect`.
    pub connect_timeout: Duration,
    /// Longest wait for one `read` call.
    pub read_timeout: Duration,
    /// First wait before reconnecting.
    pub initial_backoff: Duration,
    /// Longest wait before reconnecting.
    pub max_backoff: Duration,
    /// Consecutive failed reads that turn `degraded` into a disconnect.
    pub degraded_after: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(10),
            read_timeout: Duration::from_secs(5),
            initial_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(30),
            degraded_after: 3,
        }
    }
}

/// A reading for one point, with the time Heptgon received it.
#[derive(Debug, Clone, PartialEq)]
pub struct PointReading {
    /// Index into the point list given to [`supervise`].
    pub index: usize,
    /// The reading.
    pub reading: Reading,
    /// When Heptgon got it.
    pub edge_ts: UtcTime,
}

/// What a supervisor reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A state change.
    State(StateChange),
    /// A reading.
    Reading(PointReading),
}

/// Exponential backoff with +-20 % jitter.
struct Backoff {
    current: Duration,
    initial: Duration,
    max: Duration,
    rng: u64,
}

impl Backoff {
    fn new(settings: &Settings) -> Self {
        let seed = UtcTime::now().unix_nanos() as u64;
        Self {
            current: settings.initial_backoff,
            initial: settings.initial_backoff,
            max: settings.max_backoff,
            rng: seed | 1,
        }
    }

    fn reset(&mut self) {
        self.current = self.initial;
    }

    fn next_delay(&mut self) -> Duration {
        // xorshift64: jitter does not need a cryptographic source.
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        let jitter = 0.8 + (self.rng % 4001) as f64 / 10_000.0;
        let delay = self.current.mul_f64(jitter);
        self.current = (self.current * 2).min(self.max);
        delay
    }
}

struct Ctx<'a> {
    id: &'a Segment,
    tx: &'a mpsc::Sender<Event>,
    state: ConnectionState,
    /// Every point was already reported bad for the current outage (reset by a good read).
    all_bad: bool,
}

impl Ctx<'_> {
    /// Returns `false` when the receiver is gone, which means: stop.
    async fn set_state(&mut self, state: ConnectionState, error: Option<&'static str>) -> bool {
        self.state = state;
        let change = StateChange {
            connection: self.id.clone(),
            state,
            since: UtcTime::now(),
            error_code: error,
        };
        self.tx.send(Event::State(change)).await.is_ok()
    }

    async fn emit(&self, index: usize, reading: Reading) -> bool {
        let event = Event::Reading(PointReading {
            index,
            reading,
            edge_ts: UtcTime::now(),
        });
        self.tx.send(event).await.is_ok()
    }

    /// Marks the given points bad. Never fabricates a value (FR-C05).
    async fn emit_bad(&self, indices: impl Iterator<Item = usize>, err: &ConnectorError) -> bool {
        for index in indices {
            if !self.emit(index, Reading::bad(err.quality_reason())).await {
                return false;
            }
        }
        true
    }
}

async fn shutdown_requested(rx: &mut watch::Receiver<bool>) {
    // Both a `true` value and a dropped sender mean: stop.
    let _ = rx.wait_for(|stop| *stop).await;
}

/// Runs one connection until `shutdown` turns `true`, the event receiver is dropped, or a
/// permanent error occurs. Ends with state `stopped`.
///
/// On a disconnect, every point is reported `bad` once; reads that fail while the connection
/// is still up report `bad` for the points that were due.
pub async fn supervise<C: Connector>(
    mut connector: C,
    connection: Segment,
    points: Vec<PointSpec>,
    settings: Settings,
    tx: mpsc::Sender<Event>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut ctx = Ctx {
        id: &connection,
        tx: &tx,
        state: ConnectionState::Disconnected,
        all_bad: false,
    };
    let mut backoff = Backoff::new(&settings);
    let all = 0..points.len();

    'outer: loop {
        if !ctx.set_state(ConnectionState::Connecting, None).await {
            break;
        }
        let connected = tokio::select! {
            () = shutdown_requested(&mut shutdown) => break 'outer,
            r = tokio::time::timeout(settings.connect_timeout, connector.connect()) => {
                r.unwrap_or_else(|_| Err(ConnectorError::Timeout("connect".into())))
            }
        };

        let failure = match connected {
            Ok(()) => {
                backoff.reset();
                match run_online(&mut connector, &points, &settings, &mut ctx, &mut shutdown).await
                {
                    Exit::Shutdown => break 'outer,
                    Exit::Failed(e) => e,
                }
            }
            Err(e) => e,
        };

        // Disconnected: report every point bad once, then wait and retry.
        connector.disconnect().await;
        // Once per outage: a connect that keeps failing does not repeat the bad samples.
        if !ctx.all_bad {
            ctx.all_bad = true;
            if !ctx.emit_bad(all.clone(), &failure).await {
                break;
            }
        }
        if failure.is_permanent() {
            let _ = ctx
                .set_state(ConnectionState::Stopped, Some(failure.code()))
                .await;
            return;
        }
        if !ctx
            .set_state(ConnectionState::Retrying, Some(failure.code()))
            .await
        {
            break;
        }
        tokio::select! {
            () = shutdown_requested(&mut shutdown) => break 'outer,
            () = tokio::time::sleep(backoff.next_delay()) => {}
        }
    }

    connector.disconnect().await;
    let _ = ctx.set_state(ConnectionState::Stopped, None).await;
}

enum Exit {
    Shutdown,
    Failed(ConnectorError),
}

async fn run_online<C: Connector>(
    connector: &mut C,
    points: &[PointSpec],
    settings: &Settings,
    ctx: &mut Ctx<'_>,
    shutdown: &mut watch::Receiver<bool>,
) -> Exit {
    if !ctx.set_state(ConnectionState::Online, None).await {
        return Exit::Shutdown;
    }
    let start = Instant::now();
    let mut due: Vec<Instant> = vec![start; points.len()];
    let mut failures = 0_u32;

    loop {
        let Some(next) = due.iter().copied().min() else {
            // No points: nothing to read; wait for shutdown.
            shutdown_requested(shutdown).await;
            return Exit::Shutdown;
        };
        tokio::select! {
            () = shutdown_requested(shutdown) => return Exit::Shutdown,
            () = tokio::time::sleep_until(next) => {}
        }

        let now = Instant::now();
        let indices: Vec<usize> = (0..points.len()).filter(|&i| due[i] <= now).collect();
        let specs: Vec<PointSpec> = indices.iter().map(|&i| points[i].clone()).collect();
        for &i in &indices {
            due[i] = now + points[i].interval;
        }

        let result = tokio::select! {
            () = shutdown_requested(shutdown) => return Exit::Shutdown,
            r = tokio::time::timeout(settings.read_timeout, connector.read(&specs)) => {
                r.unwrap_or_else(|_| Err(ConnectorError::Timeout("read".into())))
            }
        };
        let result = match result {
            Ok(readings) if readings.len() == specs.len() => Ok(readings),
            Ok(readings) => Err(ConnectorError::Protocol(format!(
                "connector returned {} readings for {} points",
                readings.len(),
                specs.len()
            ))),
            Err(e) => Err(e),
        };

        match result {
            Ok(readings) => {
                failures = 0;
                ctx.all_bad = false;
                for (&index, reading) in indices.iter().zip(readings) {
                    if !ctx.emit(index, reading).await {
                        return Exit::Shutdown;
                    }
                }
                if ctx.state == ConnectionState::Degraded
                    && !ctx.set_state(ConnectionState::Online, None).await
                {
                    return Exit::Shutdown;
                }
            }
            Err(e) if e.is_permanent() => return Exit::Failed(e),
            Err(e @ (ConnectorError::Connect(_) | ConnectorError::Protocol(_))) => {
                return Exit::Failed(e);
            }
            Err(e) => {
                // A timeout: the link may still be up.
                failures += 1;
                if !ctx.emit_bad(indices.iter().copied(), &e).await {
                    return Exit::Shutdown;
                }
                if failures >= settings.degraded_after {
                    return Exit::Failed(e);
                }
                if ctx.state != ConnectionState::Degraded
                    && !ctx
                        .set_state(ConnectionState::Degraded, Some(e.code()))
                        .await
                {
                    return Exit::Shutdown;
                }
            }
        }
    }
}
