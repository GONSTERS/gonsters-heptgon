//! The recent events kept in memory for `GET /v1/events`.

use std::collections::VecDeque;

use heptgon_api::EventRecord;
use heptgon_core::time::UtcTime;

/// Most events kept.
const CAPACITY: usize = 500;
/// Most kept of one kind of event for one target: a flapping device must not push the rest out.
const PER_TARGET: usize = 50;

/// A bounded log; the oldest event goes first.
#[derive(Debug, Default)]
pub(crate) struct EventLog {
    last_id: u64,
    entries: VecDeque<EventRecord>,
}

impl EventLog {
    pub(crate) fn push(
        &mut self,
        kind: &str,
        target: &str,
        state: Option<&str>,
        code: Option<&str>,
    ) {
        self.last_id += 1;
        let same = |e: &EventRecord| e.kind == kind && e.target == target;
        if self.entries.iter().filter(|e| same(e)).count() >= PER_TARGET
            && let Some(oldest) = self.entries.iter().position(same)
        {
            self.entries.remove(oldest);
        }
        if self.entries.len() == CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back(EventRecord {
            id: self.last_id,
            ts: UtcTime::now().to_rfc3339_millis(),
            kind: kind.to_owned(),
            target: target.to_owned(),
            state: state.map(str::to_owned),
            code: code.map(str::to_owned),
        });
    }

    /// The events with an id larger than `id`, oldest first.
    pub(crate) fn after(&self, id: u64) -> Vec<EventRecord> {
        self.entries.iter().filter(|e| e.id > id).cloned().collect()
    }

    /// Id of the oldest event kept, 0 if there is none.
    pub(crate) fn oldest(&self) -> u64 {
        self.entries.front().map_or(0, |e| e.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_noisy_target_does_not_push_the_others_out() {
        let mut log = EventLog::default();
        log.push("sink", "cloud", Some("down"), None);
        for _ in 0..1000 {
            log.push("source_clock", "plc", Some("bad"), None);
        }
        let all = log.after(0);
        assert_eq!(all[0].target, "cloud");
        assert_eq!(all.len(), 1 + PER_TARGET);
        assert_eq!(all.last().map(|e| e.id), Some(1001));
    }

    #[test]
    fn the_log_keeps_the_newest_500_and_reports_the_oldest_id() {
        let mut log = EventLog::default();
        assert_eq!((log.oldest(), log.after(0).len()), (0, 0));
        for i in 0..502 {
            log.push("sink", &i.to_string(), Some("connected"), None);
        }
        let all = log.after(0);
        assert_eq!((all.len(), log.oldest()), (500, 3));
        assert_eq!((all[0].id, all[499].id), (3, 502));
        assert_eq!(all[499].target, "501");
        assert_eq!(log.after(500).len(), 2);
        assert!(log.after(502).is_empty());
    }
}
