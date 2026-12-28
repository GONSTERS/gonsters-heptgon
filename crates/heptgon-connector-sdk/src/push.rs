//! Push (subscription) channel between a connector and the supervisor (FR-C04, ADR-0015).
//!
//! The connector keeps a [`PushSender`] and calls [`PushSender::send`] for every change. It never
//! blocks: a value that is still pending for the same point is replaced by the newer one, and the
//! replaced values are counted. So at most one change per point waits, which bounds memory by
//! the number of points. The supervisor reads from the [`Subscription`].

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use heptgon_core::alarm::Alarm;
use tokio::sync::Notify;

use crate::connector::{ConnectorError, Reading};

/// Most alarms that wait. A source that floods loses the oldest ones, counted.
const MAX_ALARMS: usize = 1000;

struct State {
    pending: Vec<Option<Reading>>,
    order: VecDeque<usize>,
    alarms: VecDeque<Alarm>,
    closed: Option<ConnectorError>,
}

struct Shared {
    state: Mutex<State>,
    notify: Notify,
    replaced: AtomicU64,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // A poisoned lock only means another thread panicked: the data is still consistent.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn close(&self, error: ConnectorError) {
        let mut s = self.lock();
        if s.closed.is_none() {
            s.closed = Some(error);
        }
        drop(s);
        self.notify.notify_one();
    }
}

/// Closes the channel when the last [`PushSender`] clone is dropped.
struct Guard(Arc<Shared>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0
            .close(ConnectorError::Protocol("subscription ended".into()));
    }
}

/// The sending end, held by the connector. Cheap to clone.
#[derive(Clone)]
pub struct PushSender {
    shared: Arc<Shared>,
    _guard: Arc<Guard>,
}

impl PushSender {
    /// Reports a new reading of point `index` (an index into the point list given to `subscribe`).
    /// Returns `false` if the index is unknown. Never blocks.
    pub fn send(&self, index: usize, reading: Reading) -> bool {
        let mut s = self.shared.lock();
        let Some(slot) = s.pending.get_mut(index) else {
            return false;
        };
        let was_pending = slot.replace(reading).is_some();
        if was_pending {
            self.shared.replaced.fetch_add(1, Ordering::Relaxed);
        } else {
            s.order.push_back(index);
        }
        drop(s);
        self.shared.notify.notify_one();
        true
    }

    /// Reports an alarm. Never blocks. Returns `false` if the oldest waiting one was dropped for
    /// it, because more than 1000 wait.
    pub fn alarm(&self, alarm: Alarm) -> bool {
        let mut s = self.shared.lock();
        let full = s.alarms.len() == MAX_ALARMS;
        if full {
            s.alarms.pop_front();
        }
        s.alarms.push_back(alarm);
        drop(s);
        self.shared.notify.notify_one();
        !full
    }

    /// Ends the subscription with a reason. The supervisor treats it as a lost connection.
    pub fn close(&self, error: ConnectorError) {
        self.shared.close(error);
    }

    /// `true` once the receiving end is gone or the channel was closed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.shared.lock().closed.is_some() || Arc::strong_count(&self.shared) < 2
    }

    /// Values replaced before they were read.
    #[must_use]
    pub fn replaced(&self) -> u64 {
        self.shared.replaced.load(Ordering::Relaxed)
    }
}

/// What the supervisor receives.
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    /// A new reading.
    Change {
        /// Index into the point list.
        index: usize,
        /// The reading.
        reading: Reading,
    },
    /// An alarm of the source.
    Alarm(Alarm),
    /// The subscription ended. Pending changes were delivered first.
    Closed(ConnectorError),
}

/// The receiving end, returned by `Connector::subscribe`.
pub struct Subscription {
    shared: Arc<Shared>,
}

impl Subscription {
    /// Waits for the next change, or for the end of the subscription.
    pub async fn recv(&mut self) -> Update {
        loop {
            {
                let mut s = self.shared.lock();
                // Alarms first: values replace each other while they wait, alarms do not.
                if let Some(alarm) = s.alarms.pop_front() {
                    return Update::Alarm(alarm);
                }
                while let Some(index) = s.order.pop_front() {
                    if let Some(reading) = s.pending.get_mut(index).and_then(Option::take) {
                        return Update::Change { index, reading };
                    }
                }
                if let Some(e) = &s.closed {
                    return Update::Closed(e.clone());
                }
            }
            self.shared.notify.notified().await;
        }
    }

    /// Values replaced before they were read.
    #[must_use]
    pub fn replaced(&self) -> u64 {
        self.shared.replaced.load(Ordering::Relaxed)
    }
}

/// A channel for `points` points.
#[must_use]
pub fn channel(points: usize) -> (PushSender, Subscription) {
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            pending: vec![None; points],
            order: VecDeque::new(),
            alarms: VecDeque::new(),
            closed: None,
        }),
        notify: Notify::new(),
        replaced: AtomicU64::new(0),
    });
    (
        PushSender {
            shared: Arc::clone(&shared),
            _guard: Arc::new(Guard(Arc::clone(&shared))),
        },
        Subscription { shared },
    )
}

#[cfg(test)]
mod tests {
    use heptgon_core::value::Value;

    use super::*;

    fn r(v: i64) -> Reading {
        Reading::good(Value::I64(v), None)
    }

    #[tokio::test]
    async fn every_alarm_arrives_until_too_many_wait() {
        let (tx, mut rx) = channel(1);
        let alarm = |id: usize| Alarm {
            id: id.to_string(),
            source: "press".into(),
            condition: None,
            message: "m".into(),
            severity: 500,
            active: None,
            acked: None,
            ts: None,
        };
        for i in 0..MAX_ALARMS {
            assert!(tx.alarm(alarm(i)));
        }
        assert!(!tx.alarm(alarm(MAX_ALARMS)), "the oldest went");
        assert_eq!(rx.recv().await, Update::Alarm(alarm(1)));
    }

    #[tokio::test]
    async fn a_newer_value_replaces_the_pending_one_of_the_same_point() {
        let (tx, mut rx) = channel(2);
        assert!(tx.send(0, r(1)));
        assert!(tx.send(1, r(10)));
        assert!(tx.send(0, r(2)));
        assert_eq!(tx.replaced(), 1);
        assert_eq!(
            rx.recv().await,
            Update::Change {
                index: 0,
                reading: r(2)
            }
        );
        assert_eq!(
            rx.recv().await,
            Update::Change {
                index: 1,
                reading: r(10)
            }
        );
    }

    #[tokio::test]
    async fn an_unknown_point_is_refused() {
        let (tx, _rx) = channel(1);
        assert!(!tx.send(5, r(1)));
    }

    #[tokio::test]
    async fn close_delivers_what_is_pending_first() {
        let (tx, mut rx) = channel(1);
        tx.send(0, r(1));
        tx.close(ConnectorError::Connect("gone".into()));
        assert!(matches!(rx.recv().await, Update::Change { .. }));
        assert_eq!(
            rx.recv().await,
            Update::Closed(ConnectorError::Connect("gone".into()))
        );
        // The end stays the end.
        assert!(matches!(rx.recv().await, Update::Closed(_)));
    }

    #[tokio::test]
    async fn dropping_every_sender_ends_the_stream() {
        let (tx, mut rx) = channel(1);
        let tx2 = tx.clone();
        drop(tx);
        tx2.send(0, r(1));
        drop(tx2);
        assert!(matches!(rx.recv().await, Update::Change { .. }));
        assert!(matches!(
            rx.recv().await,
            Update::Closed(ConnectorError::Protocol(_))
        ));
    }

    #[tokio::test]
    async fn recv_waits_for_a_late_change() {
        let (tx, mut rx) = channel(1);
        let h = tokio::spawn(async move { rx.recv().await });
        tokio::task::yield_now().await;
        tx.send(0, r(7));
        assert!(matches!(h.await, Ok(Update::Change { index: 0, .. })));
    }
}
