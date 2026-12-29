//! The latest state of each alarm, in memory, for `GET /v1/alarms` (FR-C10). This is what the
//! sources reported while the daemon ran, not the list of everything that is active there.

use std::collections::HashMap;

use heptgon_api::AlarmEntry;
use heptgon_connector_sdk::AlarmReport;

/// Most alarms kept.
const MAX_ALARMS: usize = 500;
/// Most characters of one text.
const MAX_TEXT: usize = 1024;

#[derive(Debug, Default)]
pub(crate) struct Alarms {
    /// By connection, source and condition; an event without a condition by its message.
    latest: HashMap<(String, String, String), (u64, AlarmEntry)>,
    count: u64,
}

impl Alarms {
    pub(crate) fn put(&mut self, report: &AlarmReport) {
        let alarm = &report.alarm;
        let cut = |text: &str| text.chars().take(MAX_TEXT).collect::<String>();
        let entry = AlarmEntry {
            connection: report.connection.to_string(),
            source: cut(&alarm.source),
            condition: alarm.condition.as_deref().map(cut),
            message: cut(&alarm.message),
            severity: alarm.severity,
            active: alarm.active,
            acked: alarm.acked,
            ts: alarm.ts.map(|t| t.to_rfc3339_millis()),
            ets: report.edge_ts.to_rfc3339_millis(),
        };
        let what = entry
            .condition
            .clone()
            .unwrap_or_else(|| entry.message.clone());
        let key = (entry.connection.clone(), entry.source.clone(), what);
        if self.latest.len() >= MAX_ALARMS && !self.latest.contains_key(&key) {
            // From the connection that holds the most, so that a noisy one loses its own: the
            // one that is over, else any, the oldest first.
            let mut held: HashMap<&str, usize> = HashMap::new();
            for (connection, _, _) in self.latest.keys() {
                *held.entry(connection).or_default() += 1;
            }
            let noisy = held
                .into_iter()
                .max_by_key(|(c, n)| (*n, *c))
                .map(|(c, _)| c);
            let oldest = self
                .latest
                .iter()
                .filter(|((c, _, _), _)| noisy == Some(c.as_str()))
                .min_by_key(|(_, (n, e))| (e.active == Some(true), *n))
                .map(|(k, _)| k.clone());
            if let Some(oldest) = oldest {
                self.latest.remove(&oldest);
            }
        }
        self.count += 1;
        self.latest.insert(key, (self.count, entry));
    }

    pub(crate) fn forget(&mut self, connection: &str) {
        self.latest.retain(|(c, _, _), _| c != connection);
    }

    /// Active first, then the newest first.
    pub(crate) fn list(&self) -> Vec<AlarmEntry> {
        let mut all: Vec<&(u64, AlarmEntry)> = self.latest.values().collect();
        all.sort_by_key(|(n, e)| (e.active != Some(true), std::cmp::Reverse(*n)));
        all.into_iter().map(|(_, e)| e.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use heptgon_core::alarm::Alarm;
    use heptgon_core::names::Segment;
    use heptgon_core::time::UtcTime;

    fn report(source: &str, active: Option<bool>) -> AlarmReport {
        AlarmReport {
            connection: Segment::new("c1").unwrap(),
            alarm: Alarm {
                id: "1".into(),
                source: source.into(),
                condition: Some("Hot".into()),
                message: "hot".into(),
                severity: 500,
                active,
                acked: None,
                ts: None,
            },
            edge_ts: UtcTime::now(),
        }
    }

    #[test]
    fn a_noisy_connection_loses_its_own_alarms_first() {
        let mut alarms = Alarms::default();
        let mut quiet = report("quiet", Some(true));
        quiet.connection = Segment::new("c2").unwrap();
        alarms.put(&quiet);
        for n in 0..MAX_ALARMS * 2 {
            alarms.put(&report(&format!("s{n}"), Some(true)));
        }
        assert!(alarms.list().iter().any(|e| e.source == "quiet"));
        assert_eq!(alarms.list().len(), MAX_ALARMS);
    }

    #[test]
    fn one_entry_per_condition_active_first_and_bounded() {
        let mut alarms = Alarms::default();
        alarms.put(&report("a", Some(true)));
        alarms.put(&report("b", Some(true)));
        alarms.put(&report("a", Some(false)));
        let sources: Vec<_> = alarms.list().into_iter().map(|e| e.source).collect();
        assert_eq!(sources, ["b", "a"]);
        for n in 0..MAX_ALARMS {
            alarms.put(&report(&format!("s{n}"), Some(true)));
        }
        let all = alarms.list();
        assert_eq!(all.len(), MAX_ALARMS);
        assert!(
            all.iter().all(|e| e.source != "a"),
            "the ended one goes first"
        );
        alarms.forget("c1");
        assert!(alarms.list().is_empty());
    }
}
