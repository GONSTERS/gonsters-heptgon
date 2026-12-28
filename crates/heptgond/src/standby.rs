//! Warm standby (FR-R06): the daemon watches the status of another gateway on the broker and
//! reads the devices only while that one is away. It subscribes and nothing else.

use std::sync::Arc;
use std::time::Duration;

use heptgon_sink_json::client::{Events, LinkEvent, Publisher};
use heptgon_sink_json::encode::SharedConfig;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::shared::differences;
use crate::status::DaemonStatus;

/// Decides from what arrives whether this gateway has to take over. The clocks of the two
/// gateways are never compared.
struct Watch {
    after: Duration,
    /// When to take over if nothing else arrives. `None` without a broker: a gateway that
    /// cannot see the other one does not change what it does.
    deadline: Option<Instant>,
    offline: bool,
    last_ts: Option<String>,
}

impl Watch {
    fn connected(&mut self, now: Instant) {
        self.deadline = Some(now + self.after);
        self.offline = false;
    }

    fn lost(&mut self) {
        self.deadline = None;
    }

    /// `true` when the other gateway is back.
    fn status(&mut self, payload: &[u8], now: Instant) -> bool {
        // The keys of a node status that matter here (docs/json-uns.md).
        let Ok(status) = serde_json::from_slice::<serde_json::Value>(payload) else {
            return false;
        };
        let Some(online) = status["online"].as_bool() else {
            return false;
        };
        if !online {
            let soon = now + self.after;
            if !self.offline {
                self.deadline = Some(self.deadline.map_or(soon, |d| d.min(soon)));
            }
            self.offline = true;
            return false;
        }
        // A retained message that the broker sends again says nothing new.
        let ts = status["ts"].as_str().map(str::to_owned);
        if ts.is_some() && ts == self.last_ts {
            return false;
        }
        self.last_ts = ts;
        self.offline = false;
        let heartbeats =
            Duration::from_secs(status["heartbeat_s"].as_u64().unwrap_or(10).min(3600) * 3);
        self.deadline = Some(now + self.after.max(heartbeats));
        true
    }
}

/// Compares the config of the active gateway, as its status tells it, with the own one.
pub(crate) struct Compare {
    pub(crate) mine: watch::Receiver<SharedConfig>,
    pub(crate) status: Arc<DaemonStatus>,
    /// Node id of the active gateway.
    pub(crate) of: String,
}

/// Sends `true` on `active` when this gateway has to read, `false` when the other one is back.
pub(crate) async fn watch_active<P: Publisher, E: Events>(
    publisher: P,
    mut events: E,
    topic: String,
    after: Duration,
    active: watch::Sender<bool>,
    mut compare: Compare,
) {
    // The last status of the active gateway, to compare again after a reload of this one.
    let mut theirs: Vec<u8> = Vec::new();
    let mut watch = Watch {
        after,
        deadline: None,
        offline: false,
        last_ts: None,
    };
    loop {
        let deadline = watch.deadline;
        let due = async move {
            match deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = due => {
                watch.deadline = None;
                active.send_if_modified(|a| !std::mem::replace(a, true));
            }
            event = events.next() => match event {
                LinkEvent::Connected { .. } => {
                    watch.connected(Instant::now());
                    if publisher.subscribe(&topic, 1).await.is_err() {
                        return;
                    }
                }
                LinkEvent::Disconnected { .. } => watch.lost(),
                LinkEvent::Message { topic: at, payload } if at == topic => {
                    if watch.status(&payload, Instant::now()) {
                        active.send_if_modified(|a| std::mem::replace(a, false));
                    }
                    if let Some(found) = differences(&compare.mine.borrow(), &payload) {
                        compare.status.standby_differs(&compare.of, &found);
                        theirs = payload;
                    }
                }
                _ => {}
            },
            Ok(()) = compare.mine.changed() => {
                if let Some(found) = differences(&compare.mine.borrow_and_update(), &theirs) {
                    compare.status.standby_differs(&compare.of, &found);
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const AFTER: Duration = Duration::from_secs(30);

    fn online(ts: u8) -> Vec<u8> {
        format!(r#"{{"online":true,"ts":"{ts}","heartbeat_s":10}}"#).into_bytes()
    }

    const OFFLINE: &[u8] = br#"{"online":false,"reason":"connection_lost"}"#;

    fn watch() -> (Watch, Instant) {
        let now = Instant::now();
        let mut watch = Watch {
            after: AFTER,
            deadline: None,
            offline: false,
            last_ts: None,
        };
        watch.connected(now);
        (watch, now)
    }

    #[tokio::test]
    async fn heartbeats_push_the_takeover_away_and_offline_does_not() {
        let (mut w, t) = watch();
        let second = Duration::from_secs(1);
        assert!(w.status(&online(1), t + second));
        assert_eq!(w.deadline, Some(t + second + AFTER));
        assert!(!w.status(OFFLINE, t + 2 * second));
        assert_eq!(w.deadline, Some(t + second + AFTER));
        // Offline told again, or after a long quiet, does not move it.
        assert!(!w.status(OFFLINE, t + 20 * second));
        assert_eq!(w.deadline, Some(t + second + AFTER));
    }

    #[tokio::test]
    async fn an_old_message_sent_again_is_no_sign_of_life() {
        let (mut w, t) = watch();
        assert!(w.status(&online(1), t));
        w.lost();
        assert_eq!(w.deadline, None);
        let later = t + Duration::from_secs(100);
        w.connected(later);
        assert!(!w.status(&online(1), later));
        assert_eq!(w.deadline, Some(later + AFTER));
        assert!(w.status(&online(2), later));
        assert!(!w.status(b"no", later));
    }

    #[tokio::test]
    async fn a_slow_heartbeat_gets_three_of_its_periods() {
        let (mut w, t) = watch();
        assert!(w.status(br#"{"online":true,"ts":"1","heartbeat_s":60}"#, t));
        assert_eq!(w.deadline, Some(t + Duration::from_secs(180)));
    }
}
