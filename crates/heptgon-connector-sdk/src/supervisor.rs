//! The supervisor and poll scheduler: one task per connection (FR-C02, FR-C03, FR-C05).
//!
//! Scheduling: every point has its own interval. The first read of each interval group is
//! delayed by a stable offset (`start_jitter`) so connections and groups do not start in
//! step. Due points are grouped into read calls of at most `max_batch` points when the
//! connector can batch, otherwise one point per call. At most `max_inflight` calls run at the
//! same time, and at most `max_reads_per_s` calls start per second. A call that panics is
//! caught at the task boundary and handled as a protocol failure of that connection only.

use std::sync::Arc;
use std::time::Duration;

use heptgon_core::names::Segment;
use heptgon_core::time::UtcTime;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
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
    /// Read calls that may run at the same time (at least 1).
    pub max_inflight: usize,
    /// Read calls that may start per second. `None` is unlimited.
    pub max_reads_per_s: Option<u32>,
    /// Most points in one read call, when the connector can batch (at least 1).
    pub max_batch: usize,
    /// The first reads are spread over this time. `None` starts everything at once.
    pub start_jitter: Option<Duration>,
    /// Where read counts, errors and latency go. `None` records nothing.
    pub metrics: Option<Arc<ReadMetrics>>,
}

/// What the scheduler measures about the reads of one connection (FR-M06).
#[derive(Debug, Default)]
pub struct ReadMetrics {
    /// Read calls finished (successful or not).
    pub reads: heptgon_obs::Counter,
    /// Failed read calls by error code.
    pub errors: heptgon_obs::Counters,
    /// Duration of read calls.
    pub latency: heptgon_obs::Histogram,
    /// Pushed values replaced before they were read (ADR-0015).
    pub replaced: heptgon_obs::Counter,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(10),
            read_timeout: Duration::from_secs(5),
            initial_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(30),
            degraded_after: 3,
            max_inflight: 1,
            max_reads_per_s: None,
            max_batch: 100,
            start_jitter: None,
            metrics: None,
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
    /// An alarm of the source.
    Alarm(Box<AlarmReport>),
}

/// An alarm and where it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct AlarmReport {
    /// The connection that reported it.
    pub connection: Segment,
    /// The alarm.
    pub alarm: heptgon_core::alarm::Alarm,
    /// When Heptgon got it.
    pub edge_ts: UtcTime,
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
pub async fn supervise<C: Connector + Sync>(
    connector: C,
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
    let mut connector = Arc::new(connector);
    let mut backoff = Backoff::new(&settings);
    let all = 0..points.len();

    'outer: loop {
        if !ctx.set_state(ConnectionState::Connecting, None).await {
            break;
        }
        let connected = tokio::select! {
            () = shutdown_requested(&mut shutdown) => break 'outer,
            r = connect_once(&mut connector, settings.connect_timeout) => r,
        };

        let failure = match connected {
            Ok(()) => {
                backoff.reset();
                match run_online(&connector, &points, &settings, &mut ctx, &mut shutdown).await {
                    Exit::Shutdown => break 'outer,
                    Exit::Failed(e) => e,
                }
            }
            Err(e) => e,
        };

        // Disconnected: report every point bad once, then wait and retry.
        disconnect_once(&mut connector).await;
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

    disconnect_once(&mut connector).await;
    let _ = ctx.set_state(ConnectionState::Stopped, None).await;
}

/// Connects. No read task is alive between online periods, so this has the only handle.
async fn connect_once<C: Connector + Sync>(
    connector: &mut Arc<C>,
    timeout: Duration,
) -> Result<(), ConnectorError> {
    let Some(c) = Arc::get_mut(connector) else {
        return Err(ConnectorError::Protocol("connector is still in use".into()));
    };
    tokio::time::timeout(timeout, c.connect())
        .await
        .unwrap_or_else(|_| Err(ConnectorError::Timeout("connect".into())))
}

async fn disconnect_once<C: Connector + Sync>(connector: &mut Arc<C>) {
    if let Some(c) = Arc::get_mut(connector) {
        c.disconnect().await;
    }
}

enum Exit {
    Shutdown,
    Failed(ConnectorError),
}

/// Token bucket for read calls.
struct Bucket {
    rate: f64,
    tokens: f64,
    at: Instant,
}

impl Bucket {
    fn new(per_second: u32) -> Self {
        Self {
            rate: f64::from(per_second),
            tokens: 1.0,
            at: Instant::now(),
        }
    }

    /// `Ok` if a call may start now, otherwise how long to wait for the next token.
    fn take(&mut self) -> Result<(), Duration> {
        let now = Instant::now();
        self.tokens = (self.tokens + (now - self.at).as_secs_f64() * self.rate).min(1.0);
        self.at = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            Ok(())
        } else {
            Err(Duration::from_secs_f64((1.0 - self.tokens) / self.rate))
        }
    }
}

/// A stable offset in `[0, window)` for one interval group of one connection.
fn jitter_offset(connection: &Segment, interval: Duration, window: Duration) -> Duration {
    if window.is_zero() {
        return Duration::ZERO;
    }
    // FNV-1a: stable across runs, no randomness needed to spread starts.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in connection
        .as_str()
        .bytes()
        .chain(interval.as_millis().to_le_bytes())
    {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let nanos = window.as_nanos().max(1);
    Duration::from_nanos(u64::try_from(u128::from(h) % nanos).unwrap_or(0))
}

/// What one finished read call returns to the loop.
struct Done {
    elapsed: Duration,
    indices: Vec<usize>,
    result: Result<Vec<Reading>, ConnectorError>,
}

async fn run_online<C: Connector + Sync>(
    connector: &Arc<C>,
    points: &[PointSpec],
    settings: &Settings,
    ctx: &mut Ctx<'_>,
    shutdown: &mut watch::Receiver<bool>,
) -> Exit {
    if !ctx.set_state(ConnectionState::Online, None).await {
        return Exit::Shutdown;
    }
    if points.is_empty() {
        shutdown_requested(shutdown).await;
        return Exit::Shutdown;
    }
    if connector.capabilities().subscribe {
        return run_subscribed(connector, points, settings, ctx, shutdown).await;
    }
    schedule(connector, points, settings, ctx, shutdown).await
}

/// Most changes of one pushing connection that are forwarded in a second. A source can change far
/// faster than anything downstream takes; the newest value of each point is kept meanwhile.
const MAX_PUSHED_PER_S: u32 = 20_000;

/// A pushing connector: the connector sends changes, the supervisor forwards them and ends the
/// online period when the subscription ends (ADR-0015).
async fn run_subscribed<C: Connector + Sync>(
    connector: &Arc<C>,
    points: &[PointSpec],
    settings: &Settings,
    ctx: &mut Ctx<'_>,
    shutdown: &mut watch::Receiver<bool>,
) -> Exit {
    let started = tokio::select! {
        () = shutdown_requested(shutdown) => return Exit::Shutdown,
        r = tokio::time::timeout(settings.connect_timeout, connector.subscribe(points)) => r,
    };
    let mut sub = match started {
        Ok(Ok(sub)) => sub,
        Ok(Err(e)) => return Exit::Failed(e),
        Err(_) => return Exit::Failed(ConnectorError::Timeout("subscribe".into())),
    };
    let mut counted = 0_u64;
    // When the change after those of the last second is due; a second of them may go at once.
    let mut due = Instant::now();
    let step = Duration::from_secs(1) / MAX_PUSHED_PER_S;
    loop {
        let update = tokio::select! {
            () = shutdown_requested(shutdown) => return Exit::Shutdown,
            u = async {
                if let Some(at) = due.checked_sub(Duration::from_secs(1)) {
                    tokio::time::sleep_until(at).await;
                }
                sub.recv().await
            } => u,
        };
        due = due.max(Instant::now()) + step;
        if let Some(m) = &settings.metrics {
            let total = sub.replaced();
            m.replaced.add(total.saturating_sub(counted));
            counted = total;
        }
        match update {
            crate::push::Update::Change { index, reading } => {
                ctx.all_bad = false;
                if !ctx.emit(index, reading).await {
                    return Exit::Shutdown;
                }
            }
            crate::push::Update::Alarm(alarm) => {
                let report = AlarmReport {
                    connection: ctx.id.clone(),
                    alarm,
                    edge_ts: UtcTime::now(),
                };
                if ctx.tx.send(Event::Alarm(Box::new(report))).await.is_err() {
                    return Exit::Shutdown;
                }
            }
            crate::push::Update::Closed(e) => return Exit::Failed(e),
        }
    }
}

async fn schedule<C: Connector + Sync>(
    connector: &Arc<C>,
    points: &[PointSpec],
    settings: &Settings,
    ctx: &mut Ctx<'_>,
    shutdown: &mut watch::Receiver<bool>,
) -> Exit {
    let batch = connector.capabilities().batch;
    let max_batch = if batch { settings.max_batch.max(1) } else { 1 };
    let max_inflight = settings.max_inflight.max(1);
    let mut bucket = settings.max_reads_per_s.filter(|r| *r > 0).map(Bucket::new);
    let start = Instant::now();
    let mut due: Vec<Instant> = points
        .iter()
        .map(|p| {
            let window = settings
                .start_jitter
                .map_or(Duration::ZERO, |j| j.min(p.interval));
            start + jitter_offset(ctx.id, p.interval, window)
        })
        .collect();
    let mut tasks: JoinSet<Done> = JoinSet::new();
    let mut failures = 0_u32;

    let exit = 'run: loop {
        // Start as many calls as are due, the window and the rate allow.
        let now = Instant::now();
        let mut throttled_until: Option<Instant> = None;
        let mut idx: Vec<usize> = (0..points.len()).filter(|&i| due[i] <= now).collect();
        // Oldest due first.
        idx.sort_by_key(|&i| due[i]);
        for chunk in idx.chunks(max_batch) {
            if tasks.len() >= max_inflight {
                break;
            }
            if let Some(b) = bucket.as_mut()
                && let Err(wait) = b.take()
            {
                throttled_until = Some(now + wait);
                break;
            }
            let indices: Vec<usize> = chunk.to_vec();
            for &i in &indices {
                // The next read is one interval after this one was due: no drift, no pile-up.
                due[i] = (due[i] + points[i].interval).max(now);
            }
            let specs: Vec<PointSpec> = indices.iter().map(|&i| points[i].clone()).collect();
            let conn = Arc::clone(connector);
            let timeout = settings.read_timeout;
            tasks.spawn(async move {
                let began = Instant::now();
                let result = match tokio::time::timeout(timeout, conn.read(&specs)).await {
                    Ok(Ok(r)) if r.len() == specs.len() => Ok(r),
                    Ok(Ok(r)) => Err(ConnectorError::Protocol(format!(
                        "connector returned {} readings for {} points",
                        r.len(),
                        specs.len()
                    ))),
                    Ok(Err(e)) => Err(e),
                    Err(_) => Err(ConnectorError::Timeout("read".into())),
                };
                Done {
                    elapsed: began.elapsed(),
                    indices,
                    result,
                }
            });
        }

        // Wait for the next event: a read finishing, a point coming due, the rate limit.
        let wake = throttled_until.or_else(|| due.iter().copied().min());
        // When a window is full, only a finishing task can make progress.
        let window_full = tasks.len() >= max_inflight;
        let finished = tokio::select! {
            () = shutdown_requested(shutdown) => break 'run Exit::Shutdown,
            joined = tasks.join_next(), if !tasks.is_empty() => Some(joined),
            () = async {
                match wake {
                    Some(w) if !window_full => tokio::time::sleep_until(w).await,
                    _ => std::future::pending().await,
                }
            } => None,
        };
        let Some(Some(joined)) = finished else {
            continue;
        };
        let done = match joined {
            Ok(d) => d,
            // A panic inside the connector: contained to this connection (FR-C05).
            Err(e) => Done {
                elapsed: Duration::ZERO,
                indices: Vec::new(),
                result: Err(ConnectorError::Protocol(format!(
                    "connector task failed: {}",
                    if e.is_panic() { "panic" } else { "cancelled" }
                ))),
            },
        };
        if let Some(m) = &settings.metrics {
            m.reads.inc();
            m.latency.observe(done.elapsed);
            if let Err(e) = &done.result {
                m.errors.inc(e.code());
            }
        }
        match done.result {
            Ok(readings) => {
                failures = 0;
                ctx.all_bad = false;
                for (&index, reading) in done.indices.iter().zip(readings) {
                    if !ctx.emit(index, reading).await {
                        break 'run Exit::Shutdown;
                    }
                }
                if ctx.state == ConnectionState::Degraded
                    && !ctx.set_state(ConnectionState::Online, None).await
                {
                    break 'run Exit::Shutdown;
                }
            }
            Err(e) if e.is_permanent() => break 'run Exit::Failed(e),
            Err(e @ (ConnectorError::Connect(_) | ConnectorError::Protocol(_))) => {
                break 'run Exit::Failed(e);
            }
            Err(e) => {
                // A timeout: the link may still be up.
                failures += 1;
                if !ctx.emit_bad(done.indices.iter().copied(), &e).await {
                    break 'run Exit::Shutdown;
                }
                if failures >= settings.degraded_after {
                    break 'run Exit::Failed(e);
                }
                if ctx.state != ConnectionState::Degraded
                    && !ctx
                        .set_state(ConnectionState::Degraded, Some(e.code()))
                        .await
                {
                    break 'run Exit::Shutdown;
                }
            }
        }
    };
    // Stop every call in flight and wait until the tasks have dropped their connector handle.
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    exit
}

#[cfg(test)]
mod scheduler_tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
    use heptgon_core::value::{DataType, Value};

    use super::*;
    use crate::connector::Capabilities;

    #[derive(Default)]
    struct Probe {
        batch: bool,
        /// How long one read takes.
        delay: Duration,
        /// Panic in the first read.
        panic_first: bool,
        /// Block forever.
        hang: bool,
        calls: Mutex<Vec<usize>>,
        starts: Mutex<Vec<Instant>>,
        now: AtomicUsize,
        peak: AtomicUsize,
        panicked: AtomicUsize,
    }

    struct Mock(Arc<Probe>);

    impl Connector for Mock {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                read: true,
                batch: self.0.batch,
                ..Capabilities::default()
            }
        }
        async fn connect(&mut self) -> Result<(), ConnectorError> {
            Ok(())
        }
        async fn disconnect(&mut self) {}
        async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
            let p = &self.0;
            p.calls.lock().unwrap().push(points.len());
            p.starts.lock().unwrap().push(Instant::now());
            let n = p.now.fetch_add(1, Ordering::SeqCst) + 1;
            p.peak.fetch_max(n, Ordering::SeqCst);
            if p.hang {
                std::future::pending::<()>().await;
            }
            tokio::time::sleep(p.delay).await;
            p.now.fetch_sub(1, Ordering::SeqCst);
            if p.panic_first && p.panicked.fetch_add(1, Ordering::SeqCst) == 0 {
                panic!("connector bug");
            }
            Ok(points
                .iter()
                .map(|_| Reading::good(Value::F64(1.0), None))
                .collect())
        }
    }

    fn specs(n: usize, interval_ms: u64) -> Vec<PointSpec> {
        let h = Hierarchy::new(&[Level::Asset]).unwrap();
        (0..n)
            .map(|i| PointSpec {
                id: PointId::new(
                    AssetPath::parse(&h, "a1").unwrap(),
                    PointPath::parse(&format!("p{i}")).unwrap(),
                ),
                address: "x".into(),
                data_type: DataType::Float64,
                interval: Duration::from_millis(interval_ms),
            })
            .collect()
    }

    fn run(
        probe: &Arc<Probe>,
        name: &str,
        points: Vec<PointSpec>,
        settings: Settings,
    ) -> (
        mpsc::Receiver<Event>,
        watch::Sender<bool>,
        tokio::task::JoinHandle<()>,
    ) {
        let (tx, rx) = mpsc::channel(100_000);
        let (stop, stop_rx) = watch::channel(false);
        let handle = tokio::spawn(supervise(
            Mock(Arc::clone(probe)),
            Segment::new(name).unwrap(),
            points,
            settings,
            tx,
            stop_rx,
        ));
        (rx, stop, handle)
    }

    fn settings() -> Settings {
        Settings {
            read_timeout: Duration::from_secs(1),
            initial_backoff: Duration::from_millis(100),
            max_backoff: Duration::from_millis(200),
            ..Settings::default()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn pushed_changes_are_forwarded_at_a_limited_rate() {
        /// A source that changes every point a thousand times a second.
        struct Flood;
        impl Connector for Flood {
            fn capabilities(&self) -> Capabilities {
                Capabilities {
                    read: true,
                    subscribe: true,
                    ..Capabilities::default()
                }
            }
            async fn connect(&mut self) -> Result<(), ConnectorError> {
                Ok(())
            }
            async fn disconnect(&mut self) {}
            async fn read(&self, _: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
                Ok(vec![])
            }
            async fn subscribe(
                &self,
                points: &[PointSpec],
            ) -> Result<crate::push::Subscription, ConnectorError> {
                let (tx, rx) = crate::push::channel(points.len());
                let n = points.len();
                tokio::spawn(async move {
                    while !tx.is_closed() {
                        for i in 0..n {
                            tx.send(i, Reading::good(Value::F64(1.0), None));
                        }
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                });
                Ok(rx)
            }
        }
        let (tx, mut rx) = mpsc::channel(1_000_000);
        let (stop, stop_rx) = watch::channel(false);
        let handle = tokio::spawn(supervise(
            Flood,
            Segment::new("flood").unwrap(),
            specs(1_000, 1000),
            settings(),
            tx,
            stop_rx,
        ));
        tokio::time::sleep(Duration::from_secs(2)).await;
        let mut samples = 0;
        while let Ok(event) = rx.try_recv() {
            samples += usize::from(matches!(event, Event::Reading(_)));
        }
        let _ = stop.send(true);
        handle.await.unwrap();
        let most = 3 * MAX_PUSHED_PER_S as usize;
        assert!(samples <= most, "{samples} in two seconds");
        assert!(samples >= most / 3, "{samples} in two seconds");
    }

    #[test]
    fn jitter_is_stable_bounded_and_spreads_connections() {
        let w = Duration::from_millis(1000);
        let i = Duration::from_millis(100);
        let a = Segment::new("a").unwrap();
        assert_eq!(jitter_offset(&a, i, w), jitter_offset(&a, i, w));
        assert_eq!(jitter_offset(&a, i, Duration::ZERO), Duration::ZERO);
        let offsets: std::collections::HashSet<_> = (0..50)
            .map(|n| {
                let c = Segment::new(&format!("conn{n}")).unwrap();
                let o = jitter_offset(&c, i, w);
                assert!(o < w);
                o
            })
            .collect();
        assert!(
            offsets.len() > 40,
            "{} distinct offsets of 50",
            offsets.len()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn first_reads_are_delayed_by_the_jitter_window() {
        let probe = Arc::new(Probe {
            batch: true,
            ..Probe::default()
        });
        let t0 = Instant::now();
        let (_rx, stop, handle) = run(
            &probe,
            "late",
            specs(1, 1000),
            Settings {
                start_jitter: Some(Duration::from_millis(1000)),
                ..settings()
            },
        );
        tokio::time::sleep(Duration::from_secs(3)).await;
        let _ = stop.send(true);
        handle.await.unwrap();
        let first = probe.starts.lock().unwrap()[0] - t0;
        let expect = jitter_offset(
            &Segment::new("late").unwrap(),
            Duration::from_millis(1000),
            Duration::from_millis(1000),
        );
        assert!(
            first >= expect && first < expect + Duration::from_millis(50),
            "{first:?} vs {expect:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn batching_follows_the_capability_and_max_batch() {
        let probe = Arc::new(Probe {
            batch: true,
            ..Probe::default()
        });
        let (_rx, stop, handle) = run(
            &probe,
            "b",
            specs(5, 1000),
            Settings {
                max_batch: 2,
                max_inflight: 8,
                ..settings()
            },
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = stop.send(true);
        handle.await.unwrap();
        let mut calls = probe.calls.lock().unwrap().clone();
        calls.sort_unstable();
        assert_eq!(calls, [1, 2, 2]);

        let single = Arc::new(Probe::default());
        let (_rx, stop, handle) = run(
            &single,
            "s",
            specs(5, 1000),
            Settings {
                max_batch: 50,
                max_inflight: 8,
                ..settings()
            },
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = stop.send(true);
        handle.await.unwrap();
        assert_eq!(*single.calls.lock().unwrap(), [1, 1, 1, 1, 1]);
    }

    #[tokio::test(start_paused = true)]
    async fn concurrency_never_exceeds_max_inflight() {
        for limit in [1_usize, 3] {
            let probe = Arc::new(Probe {
                delay: Duration::from_millis(200),
                ..Probe::default()
            });
            let (_rx, stop, handle) = run(
                &probe,
                "c",
                specs(8, 100),
                Settings {
                    max_inflight: limit,
                    read_timeout: Duration::from_secs(5),
                    ..settings()
                },
            );
            tokio::time::sleep(Duration::from_secs(3)).await;
            let _ = stop.send(true);
            handle.await.unwrap();
            assert_eq!(probe.peak.load(Ordering::SeqCst), limit);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_rate_limit_caps_read_calls_per_second() {
        let probe = Arc::new(Probe::default());
        let (_rx, stop, handle) = run(
            &probe,
            "r",
            specs(10, 10),
            Settings {
                max_reads_per_s: Some(5),
                max_inflight: 4,
                ..settings()
            },
        );
        tokio::time::sleep(Duration::from_secs(10)).await;
        let _ = stop.send(true);
        handle.await.unwrap();
        let n = probe.calls.lock().unwrap().len();
        assert!((45..=56).contains(&n), "{n} calls in 10 s at 5 per second");
    }

    #[tokio::test(start_paused = true)]
    async fn a_hanging_connection_does_not_delay_another() {
        let hang = Arc::new(Probe {
            hang: true,
            ..Probe::default()
        });
        let ok = Arc::new(Probe::default());
        let (_rx1, stop1, h1) = run(&hang, "hang", specs(2, 100), settings());
        let (mut rx2, stop2, h2) = run(&ok, "fine", specs(1, 100), settings());
        let mut readings = 0;
        let t0 = Instant::now();
        while readings < 20 {
            if let Some(Event::Reading(_)) = rx2.recv().await {
                readings += 1;
            }
        }
        assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
        let _ = (stop1.send(true), stop2.send(true));
        h1.await.unwrap();
        h2.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_panicking_read_is_contained_and_the_connection_recovers() {
        let probe = Arc::new(Probe {
            panic_first: true,
            ..Probe::default()
        });
        let (mut rx, stop, handle) = run(&probe, "p", specs(1, 100), settings());
        let mut states = Vec::new();
        let mut good = 0;
        while good < 3 {
            match rx.recv().await.unwrap() {
                Event::State(s) => states.push((s.state, s.error_code)),
                Event::Reading(r) if r.reading.value.is_some() => good += 1,
                Event::Reading(_) | Event::Alarm(_) => {}
            }
        }
        assert!(
            states.contains(&(ConnectionState::Retrying, Some("protocol"))),
            "{states:?}"
        );
        let _ = stop.send(true);
        handle.await.unwrap();
    }
}
