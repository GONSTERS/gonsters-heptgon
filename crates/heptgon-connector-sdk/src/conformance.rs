//! Reusable conformance checks for connectors (FR-C06 skeleton).
//!
//! A connector passes if, under the supervisor, it connects, reports one valid reading per
//! point, and stops cleanly on shutdown. Failure paths (bad on disconnect, timeouts,
//! cancellation) are tested in this crate with a scripted connector; real connectors join
//! the fault-injection part in Phase 3.

use std::time::Duration;

use heptgon_core::names::Segment;
use heptgon_core::quality::Quality;
use tokio::sync::{mpsc, watch};

use crate::connector::{Connector, PointSpec};
use crate::state::ConnectionState;
use crate::supervisor::{Event, Settings, supervise};

/// Runs the basic checks against a connector. Returns a description of the first violation.
///
/// `points` must be readable by the connector (for the simulator: valid addresses).
///
/// # Errors
/// Returns a message naming the violated rule.
pub async fn check_basic<C: Connector + Sync>(
    connector: C,
    points: Vec<PointSpec>,
) -> Result<(), String> {
    let caps = connector.capabilities();
    if !caps.read {
        return Err("capabilities().read must be true".into());
    }
    if caps.write() {
        return Err("write capability must always be false (FR-M07)".into());
    }

    let (tx, mut rx) = mpsc::channel(256);
    let (stop_tx, stop_rx) = watch::channel(false);
    let id = Segment::new("conformance").map_err(|e| e.to_string())?;
    let n = points.len();
    let handle = tokio::spawn(supervise(
        connector,
        id,
        points,
        Settings::default(),
        tx,
        stop_rx,
    ));

    let mut states = Vec::new();
    let mut seen = vec![false; n];
    let deadline = Duration::from_secs(10);
    let collected = tokio::time::timeout(deadline, async {
        while seen.iter().any(|s| !s) {
            match rx.recv().await {
                Some(Event::State(change)) => states.push(change.state),
                Some(Event::Reading(r)) => {
                    let ok = match r.reading.quality {
                        Quality::Good => r.reading.value.is_some() && r.reading.reason.is_none(),
                        Quality::Bad => r.reading.value.is_none() && r.reading.reason.is_some(),
                        Quality::Uncertain => {
                            r.reading.value.is_some() && r.reading.reason.is_some()
                        }
                    };
                    if !ok {
                        return Err(format!("inconsistent reading for point {}", r.index));
                    }
                    match seen.get_mut(r.index) {
                        Some(slot) => *slot = true,
                        None => return Err(format!("reading for unknown point {}", r.index)),
                    }
                }
                Some(Event::Alarm(_)) => {}
                None => return Err("supervisor ended before every point was read".into()),
            }
        }
        Ok(())
    })
    .await
    .map_err(|_| "no reading for every point within 10 s".to_owned())?;
    collected?;

    if states.first() != Some(&ConnectionState::Connecting)
        || !states.contains(&ConnectionState::Online)
    {
        return Err(format!("expected connecting then online, saw {states:?}"));
    }

    let _ = stop_tx.send(true);
    let last = tokio::time::timeout(Duration::from_secs(5), async {
        let mut last = None;
        while let Some(event) = rx.recv().await {
            if let Event::State(change) = event {
                last = Some(change.state);
            }
        }
        last
    })
    .await
    .map_err(|_| "supervisor did not stop within 5 s of shutdown".to_owned())?;
    handle.await.map_err(|e| e.to_string())?;
    if last != Some(ConnectionState::Stopped) {
        return Err(format!("expected final state stopped, saw {last:?}"));
    }
    Ok(())
}

/// A supervised connector for scenario tests: connector tests drive their own fault (stop the
/// server, cut the proxy) and use this to observe the events.
pub struct Harness {
    events: mpsc::Receiver<Event>,
    stop: watch::Sender<bool>,
    handle: tokio::task::JoinHandle<()>,
    points: usize,
}

impl Harness {
    /// Starts supervising `connector`.
    ///
    /// # Panics
    /// Never; the name `conformance` is a valid segment.
    #[must_use]
    pub fn start<C: Connector + Sync>(
        connector: C,
        points: Vec<PointSpec>,
        settings: Settings,
    ) -> Self {
        let (tx, events) = mpsc::channel(4096);
        let (stop, stop_rx) = watch::channel(false);
        let n = points.len();
        let id = Segment::new("conformance")
            .unwrap_or_else(|_| unreachable!("`conformance` is a valid segment"));
        let handle = tokio::spawn(supervise(connector, id, points, settings, tx, stop_rx));
        Self {
            events,
            stop,
            handle,
            points: n,
        }
    }

    /// Waits for the next event.
    ///
    /// # Errors
    /// Returns a message if nothing arrives within `within` or the supervisor ended.
    pub async fn next(&mut self, within: Duration) -> Result<Event, String> {
        match tokio::time::timeout(within, self.events.recv()).await {
            Ok(Some(e)) => Ok(e),
            Ok(None) => Err("supervisor ended".into()),
            Err(_) => Err(format!("no event within {within:?}")),
        }
    }

    /// Reads events until `want` is true for one of them (earlier events are dropped).
    ///
    /// # Errors
    /// Returns `what` and a message if it does not happen within `within`.
    pub async fn wait_for(
        &mut self,
        what: &str,
        within: Duration,
        mut want: impl FnMut(&Event) -> bool,
    ) -> Result<(), String> {
        let end = tokio::time::Instant::now() + within;
        loop {
            let left = end.saturating_duration_since(tokio::time::Instant::now());
            let e = self
                .next(left)
                .await
                .map_err(|e| format!("waiting for {what}: {e}"))?;
            if want(&e) {
                return Ok(());
            }
        }
    }

    /// Waits until every point has a good reading, checking each reading is consistent.
    ///
    /// # Errors
    /// Returns a message if that does not happen within `within`.
    pub async fn wait_all_good(&mut self, within: Duration) -> Result<(), String> {
        let mut good = vec![false; self.points];
        self.wait_for("a good reading of every point", within, |e| {
            if let Event::Reading(r) = e
                && r.reading.quality == Quality::Good
                && r.reading.value.is_some()
                && let Some(slot) = good.get_mut(r.index)
            {
                *slot = true;
            }
            good.iter().all(|g| *g)
        })
        .await
    }

    /// Waits until every point was reported bad, with a reason and no value (FR-C05).
    ///
    /// # Errors
    /// Returns a message if that does not happen within `within`, or a bad reading carries a value.
    pub async fn wait_all_bad(&mut self, within: Duration) -> Result<(), String> {
        let mut bad = vec![false; self.points];
        let mut broken = None;
        let r = self
            .wait_for("every point reported bad", within, |e| {
                if let Event::Reading(r) = e
                    && r.reading.quality == Quality::Bad
                {
                    if r.reading.value.is_some() || r.reading.reason.is_none() {
                        broken = Some(r.index);
                    }
                    if let Some(slot) = bad.get_mut(r.index) {
                        *slot = true;
                    }
                }
                broken.is_some() || bad.iter().all(|b| *b)
            })
            .await;
        match broken {
            Some(i) => Err(format!("bad reading of point {i} has a value or no reason")),
            None => r,
        }
    }

    /// Waits for a connection state.
    ///
    /// # Errors
    /// Returns a message if the state does not come within `within`.
    pub async fn wait_state(
        &mut self,
        state: ConnectionState,
        within: Duration,
    ) -> Result<(), String> {
        self.wait_for(
            &format!("state {state}"),
            within,
            |e| matches!(e, Event::State(c) if c.state == state),
        )
        .await
    }

    /// Stops the connection and checks that it ends in `stopped` within `within`.
    ///
    /// # Errors
    /// Returns a message if it does not stop in time or does not end with `stopped`.
    pub async fn finish(mut self, within: Duration) -> Result<(), String> {
        let _ = self.stop.send(true);
        let last = tokio::time::timeout(within, async {
            let mut last = None;
            while let Some(e) = self.events.recv().await {
                if let Event::State(c) = e {
                    last = Some(c.state);
                }
            }
            last
        })
        .await
        .map_err(|_| format!("did not stop within {within:?} of shutdown (cancellation)"))?;
        self.handle.await.map_err(|e| e.to_string())?;
        if last == Some(ConnectionState::Stopped) {
            Ok(())
        } else {
            Err(format!("expected final state stopped, saw {last:?}"))
        }
    }
}

/// The outage scenario every connector must pass (FR-C02, FR-C05, reconnect): online with good
/// readings, then `cut` the source, then every point is bad and the state is `retrying`, then
/// `restore` the source, then online with good readings again, then a clean stop.
///
/// `cut` and `restore` are the connector test's own fault injection (a stopped server, a cut
/// proxy). Nothing is written to the source.
///
/// # Errors
/// Returns a message naming the first violated rule.
pub async fn check_outage_cycle<C: Connector + Sync>(
    connector: C,
    points: Vec<PointSpec>,
    settings: Settings,
    mut cut: impl FnMut(),
    mut restore: impl FnMut(),
) -> Result<(), String> {
    let mut h = Harness::start(connector, points, settings);
    let t = Duration::from_secs(20);
    h.wait_state(ConnectionState::Online, t).await?;
    h.wait_all_good(t).await?;
    cut();
    h.wait_all_bad(t).await?;
    h.wait_state(ConnectionState::Retrying, t).await?;
    restore();
    h.wait_state(ConnectionState::Online, Duration::from_secs(40))
        .await?;
    h.wait_all_good(t).await?;
    h.finish(Duration::from_secs(5)).await
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
    use heptgon_core::quality::QualityReason;
    use heptgon_core::value::{DataType, Value};

    use super::*;
    use crate::connector::{Capabilities, ConnectorError, Reading};

    #[derive(Clone)]
    enum Step {
        Ok,
        Err(ConnectorError),
        Hang,
        WrongCount,
    }

    struct Mock {
        connects: VecDeque<Result<(), ConnectorError>>,
        reads: Mutex<VecDeque<Step>>,
        disconnects: Arc<AtomicUsize>,
    }

    impl Mock {
        fn new() -> (Self, Arc<AtomicUsize>) {
            let d = Arc::new(AtomicUsize::new(0));
            (
                Self {
                    connects: VecDeque::new(),
                    reads: Mutex::new(VecDeque::new()),
                    disconnects: d.clone(),
                },
                d,
            )
        }
    }

    impl Connector for Mock {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                read: true,
                batch: true,
                data_types: vec![DataType::Float64],
                ..Capabilities::default()
            }
        }
        async fn connect(&mut self) -> Result<(), ConnectorError> {
            self.connects.pop_front().unwrap_or(Ok(()))
        }
        async fn disconnect(&mut self) {
            self.disconnects.fetch_add(1, Ordering::SeqCst);
        }
        async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
            let step = self.reads.lock().unwrap().pop_front();
            match step.unwrap_or(Step::Ok) {
                Step::Ok => Ok(points
                    .iter()
                    .map(|_| Reading::good(Value::F64(1.0), None))
                    .collect()),
                Step::Err(e) => Err(e),
                Step::Hang => std::future::pending().await,
                Step::WrongCount => Ok(vec![]),
            }
        }
    }

    fn spec(name: &str, interval_ms: u64) -> PointSpec {
        let h = Hierarchy::new(&[Level::Asset]).unwrap();
        PointSpec {
            id: PointId::new(
                AssetPath::parse(&h, "a1").unwrap(),
                PointPath::parse(name).unwrap(),
            ),
            address: "x".into(),
            data_type: DataType::Float64,
            interval: Duration::from_millis(interval_ms),
        }
    }

    struct Run {
        rx: mpsc::Receiver<Event>,
        stop: watch::Sender<bool>,
        handle: tokio::task::JoinHandle<()>,
    }

    fn start(mock: Mock, points: Vec<PointSpec>, settings: Settings) -> Run {
        let (tx, rx) = mpsc::channel(1024);
        let (stop, stop_rx) = watch::channel(false);
        let handle = tokio::spawn(supervise(
            mock,
            Segment::new("c1").unwrap(),
            points,
            settings,
            tx,
            stop_rx,
        ));
        Run { rx, stop, handle }
    }

    fn fast() -> Settings {
        Settings {
            connect_timeout: Duration::from_secs(1),
            read_timeout: Duration::from_millis(500),
            initial_backoff: Duration::from_millis(100),
            max_backoff: Duration::from_millis(400),
            degraded_after: 3,
            ..Settings::default()
        }
    }

    /// Short description of an event, for ordered assertions.
    fn tag(e: &Event) -> String {
        match e {
            Event::Alarm(a) => format!("alarm:{}", a.alarm.id),
            Event::State(s) => match s.error_code {
                Some(c) => format!("{}:{c}", s.state),
                None => s.state.to_string(),
            },
            Event::Reading(r) => match (r.reading.quality, r.reading.reason) {
                (Quality::Good, _) => format!("good{}", r.index),
                (_, Some(reason)) => format!(
                    "{}{}:{}",
                    r.reading.quality.as_str(),
                    r.index,
                    reason.as_str()
                ),
                (q, None) => format!("{}{}", q.as_str(), r.index),
            },
        }
    }

    async fn take(run: &mut Run, n: usize) -> Vec<String> {
        let mut out = Vec::new();
        while out.len() < n {
            out.push(tag(&run.rx.recv().await.expect("supervisor ended early")));
        }
        out
    }

    async fn finish(mut run: Run) -> Vec<String> {
        let _ = run.stop.send(true);
        let mut rest = Vec::new();
        while let Some(e) = run.rx.recv().await {
            rest.push(tag(&e));
        }
        run.handle.await.unwrap();
        rest
    }

    #[tokio::test(start_paused = true)]
    async fn happy_path_then_clean_stop() {
        let (mock, disc) = Mock::new();
        let mut run = start(mock, vec![spec("p1", 100)], fast());
        assert_eq!(take(&mut run, 3).await, ["connecting", "online", "good0"]);
        let rest = finish(run).await;
        assert_eq!(rest.last().map(String::as_str), Some("stopped"));
        assert_eq!(disc.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn connect_failure_marks_all_points_bad_once_then_retries() {
        let (mut mock, _) = Mock::new();
        mock.connects
            .push_back(Err(ConnectorError::Connect("refused".into())));
        let mut run = start(mock, vec![spec("p1", 100), spec("p2", 100)], fast());
        assert_eq!(
            take(&mut run, 7).await,
            [
                "connecting",
                "bad0:comm_failure",
                "bad1:comm_failure",
                "retrying:connect_failed",
                "connecting",
                "online",
                "good0",
            ]
        );
        finish(run).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_connect_that_keeps_failing_reports_bad_only_once() {
        let (mut mock, _) = Mock::new();
        for _ in 0..3 {
            mock.connects
                .push_back(Err(ConnectorError::Connect("refused".into())));
        }
        let mut run = start(mock, vec![spec("p1", 100)], fast());
        let got = take(&mut run, 10).await;
        assert_eq!(
            got,
            [
                "connecting",
                "bad0:comm_failure",
                "retrying:connect_failed",
                "connecting",
                "retrying:connect_failed",
                "connecting",
                "retrying:connect_failed",
                "connecting",
                "online",
                "good0",
            ]
        );
        finish(run).await;
    }

    #[tokio::test(start_paused = true)]
    async fn read_link_error_disconnects_and_reconnects() {
        let (mut mock, disc) = Mock::new();
        mock.reads.get_mut().unwrap().push_back(Step::Ok);
        mock.reads
            .get_mut()
            .unwrap()
            .push_back(Step::Err(ConnectorError::Connect("reset".into())));
        let mut run = start(mock, vec![spec("p1", 100)], fast());
        assert_eq!(
            take(&mut run, 7).await,
            [
                "connecting",
                "online",
                "good0",
                "bad0:comm_failure",
                "retrying:connect_failed",
                "connecting",
                "online"
            ]
        );
        assert_eq!(disc.load(Ordering::SeqCst), 1);
        finish(run).await;
    }

    #[tokio::test(start_paused = true)]
    async fn timeouts_degrade_then_recover_without_reconnect() {
        let (mut mock, disc) = Mock::new();
        mock.reads
            .get_mut()
            .unwrap()
            .push_back(Step::Err(ConnectorError::Timeout("slow".into())));
        let mut run = start(mock, vec![spec("p1", 100)], fast());
        assert_eq!(
            take(&mut run, 6).await,
            [
                "connecting",
                "online",
                "bad0:timeout",
                "degraded:timeout",
                "good0",
                "online"
            ]
        );
        assert_eq!(disc.load(Ordering::SeqCst), 0);
        finish(run).await;
    }

    #[tokio::test(start_paused = true)]
    async fn repeated_timeouts_become_a_disconnect() {
        let (mut mock, disc) = Mock::new();
        for _ in 0..3 {
            mock.reads
                .get_mut()
                .unwrap()
                .push_back(Step::Err(ConnectorError::Timeout("slow".into())));
        }
        let mut run = start(mock, vec![spec("p1", 100)], fast());
        let got = take(&mut run, 9).await;
        assert_eq!(
            got,
            [
                "connecting",
                "online",
                "bad0:timeout",
                "degraded:timeout",
                "bad0:timeout",
                "bad0:timeout",
                "bad0:timeout",
                "retrying:timeout",
                "connecting"
            ]
        );
        assert_eq!(disc.load(Ordering::SeqCst), 1);
        finish(run).await;
    }

    #[tokio::test(start_paused = true)]
    async fn hung_read_is_cut_off_by_the_read_timeout() {
        let (mut mock, _) = Mock::new();
        mock.reads.get_mut().unwrap().push_back(Step::Hang);
        let mut run = start(mock, vec![spec("p1", 100)], fast());
        assert_eq!(
            take(&mut run, 4).await,
            ["connecting", "online", "bad0:timeout", "degraded:timeout"]
        );
        finish(run).await;
    }

    #[tokio::test(start_paused = true)]
    async fn permanent_error_stops_with_config_error() {
        let (mut mock, _) = Mock::new();
        mock.connects
            .push_back(Err(ConnectorError::Config("bad address".into())));
        let run = start(mock, vec![spec("p1", 100)], fast());
        let Run { mut rx, handle, .. } = run;
        let mut all = Vec::new();
        while let Some(e) = rx.recv().await {
            all.push(tag(&e));
        }
        handle.await.unwrap();
        assert_eq!(all, ["connecting", "bad0:config_error", "stopped:config"]);
    }

    #[tokio::test(start_paused = true)]
    async fn wrong_reading_count_is_a_protocol_error() {
        let (mut mock, _) = Mock::new();
        mock.reads.get_mut().unwrap().push_back(Step::WrongCount);
        let mut run = start(mock, vec![spec("p1", 100)], fast());
        assert_eq!(
            take(&mut run, 4).await,
            [
                "connecting",
                "online",
                "bad0:comm_failure",
                "retrying:protocol"
            ]
        );
        finish(run).await;
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_cancels_a_hung_read_promptly() {
        let (mut mock, _) = Mock::new();
        mock.reads.get_mut().unwrap().push_back(Step::Hang);
        let mut settings = fast();
        settings.read_timeout = Duration::from_secs(3600);
        let mut run = start(mock, vec![spec("p1", 100)], settings);
        assert_eq!(take(&mut run, 2).await, ["connecting", "online"]);
        let before = tokio::time::Instant::now();
        let rest = finish(run).await;
        assert_eq!(rest.last().map(String::as_str), Some("stopped"));
        assert!(before.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn points_follow_their_own_interval() {
        let (mock, _) = Mock::new();
        let mut run = start(mock, vec![spec("fast", 100), spec("slow", 1000)], fast());
        let start_at = tokio::time::Instant::now();
        let (mut fast_n, mut slow_n) = (0, 0);
        while start_at.elapsed() < Duration::from_millis(2050) {
            match run.rx.recv().await.unwrap() {
                Event::Reading(r) if r.index == 0 => fast_n += 1,
                Event::Reading(_) => slow_n += 1,
                Event::State(_) | Event::Alarm(_) => {}
            }
        }
        assert!((20..=22).contains(&fast_n), "fast read {fast_n} times");
        assert!((2..=4).contains(&slow_n), "slow read {slow_n} times");
        finish(run).await;
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_the_receiver_ends_the_task() {
        let (mock, _) = Mock::new();
        let run = start(mock, vec![spec("p1", 100)], fast());
        let Run {
            rx,
            handle,
            stop: _stop,
        } = run;
        drop(rx);
        handle.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn check_basic_passes_a_good_connector_and_rejects_a_dead_one() {
        let (mock, _) = Mock::new();
        check_basic(mock, vec![spec("p1", 100)]).await.unwrap();

        let (mut dead, _) = Mock::new();
        for _ in 0..1000 {
            dead.connects
                .push_back(Err(ConnectorError::Connect("down".into())));
        }
        let err = check_basic(dead, vec![spec("p1", 100)]).await.unwrap_err();
        assert!(
            err.contains("expected connecting then online") || err.contains("no reading"),
            "{err}"
        );
    }

    #[test]
    fn errors_map_to_reasons_and_codes() {
        assert_eq!(
            ConnectorError::Connect(String::new()).quality_reason(),
            QualityReason::CommFailure
        );
        assert_eq!(
            ConnectorError::Timeout(String::new()).quality_reason(),
            QualityReason::Timeout
        );
        assert_eq!(
            ConnectorError::Config(String::new()).quality_reason(),
            QualityReason::ConfigError
        );
        assert!(ConnectorError::Unsupported(String::new()).is_permanent());
        assert!(!ConnectorError::Timeout(String::new()).is_permanent());
        assert!(!Capabilities::default().write());
    }

    /// A pushing connector whose source can be switched off from the test.
    struct Pusher {
        up: Arc<std::sync::atomic::AtomicBool>,
        sender: Arc<Mutex<Option<crate::push::PushSender>>>,
    }

    impl Connector for Pusher {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                read: true,
                subscribe: true,
                data_types: vec![DataType::Float64],
                ..Capabilities::default()
            }
        }
        async fn connect(&mut self) -> Result<(), ConnectorError> {
            if self.up.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err(ConnectorError::Connect("source is off".into()))
            }
        }
        async fn disconnect(&mut self) {}
        async fn read(&self, _: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
            Err(ConnectorError::Unsupported("read".into()))
        }
        async fn subscribe(
            &self,
            points: &[PointSpec],
        ) -> Result<crate::push::Subscription, ConnectorError> {
            let (tx, rx) = crate::push::channel(points.len());
            for i in 0..points.len() {
                tx.send(i, Reading::good(Value::F64(1.0), None));
            }
            *self.sender.lock().unwrap() = Some(tx);
            Ok(rx)
        }
    }

    #[tokio::test]
    async fn a_pushing_connector_passes_the_outage_cycle() {
        let up = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let sender = Arc::new(Mutex::new(None));
        let pusher = Pusher {
            up: up.clone(),
            sender: sender.clone(),
        };
        let (up2, sender2, up3) = (up.clone(), sender.clone(), up.clone());
        let result = check_outage_cycle(
            pusher,
            vec![spec("a", 100), spec("b", 100)],
            fast(),
            move || {
                up2.store(false, Ordering::SeqCst);
                if let Some(tx) = sender2.lock().unwrap().take() {
                    tx.close(ConnectorError::Connect("source lost".into()));
                }
            },
            move || up3.store(true, Ordering::SeqCst),
        )
        .await;
        assert_eq!(result, Ok(()));
    }

    #[tokio::test]
    async fn a_failing_subscribe_is_retried_like_a_failing_connect() {
        struct NoSub;
        impl Connector for NoSub {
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
                _: &[PointSpec],
            ) -> Result<crate::push::Subscription, ConnectorError> {
                Err(ConnectorError::Timeout("subscribe".into()))
            }
        }
        let mut h = Harness::start(NoSub, vec![spec("a", 100)], fast());
        h.wait_all_bad(Duration::from_secs(5)).await.unwrap();
        h.wait_state(ConnectionState::Retrying, Duration::from_secs(5))
            .await
            .unwrap();
        h.finish(Duration::from_secs(5)).await.unwrap();
    }
}
