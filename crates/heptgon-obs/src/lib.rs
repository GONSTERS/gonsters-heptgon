//! Metrics primitives and the Prometheus text exposition format (FR-M06, ADR-0012).
//!
//! No dependency, no global registry. Producers own [`Counter`], [`Counters`] and
//! [`Histogram`] values and update them with relaxed atomics. The daemon builds a [`Page`] at
//! scrape time from those values and from status snapshots. Label sets are bounded by
//! construction: label values come from enums and configured ids, never from point paths or
//! free text.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// A monotonically increasing count.
#[derive(Debug, Default)]
pub struct Counter(AtomicU64);

impl Counter {
    /// Adds one.
    pub fn inc(&self) {
        self.add(1);
    }

    /// Adds `n`.
    pub fn add(&self, n: u64) {
        self.0.fetch_add(n, Ordering::Relaxed);
    }

    /// The current value.
    #[must_use]
    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// Counts keyed by one label value, for example the error code. The number of distinct keys
/// is capped, so a bug cannot create unbounded series: later keys count as `other`.
#[derive(Debug, Default)]
pub struct Counters(Mutex<BTreeMap<String, u64>>);

/// Most distinct label values one [`Counters`] keeps.
pub const MAX_LABEL_VALUES: usize = 32;

impl Counters {
    /// Adds one for `key`.
    pub fn inc(&self, key: &str) {
        if let Ok(mut map) = self.0.lock() {
            let key = if map.contains_key(key) || map.len() < MAX_LABEL_VALUES {
                key
            } else {
                "other"
            };
            *map.entry(key.to_owned()).or_insert(0) += 1;
        }
    }

    /// A snapshot, sorted by key.
    #[must_use]
    pub fn snapshot(&self) -> Vec<(String, u64)> {
        self.0
            .lock()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), *v)).collect())
            .unwrap_or_default()
    }
}

/// Upper bounds of the latency buckets, in seconds.
pub const LATENCY_BUCKETS: [f64; 12] = [
    0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 10.0,
];

/// A latency histogram with fixed buckets ([`LATENCY_BUCKETS`]).
#[derive(Debug, Default)]
pub struct Histogram {
    buckets: [AtomicU64; LATENCY_BUCKETS.len()],
    count: AtomicU64,
    sum_micros: AtomicU64,
}

impl Histogram {
    /// Records one observation.
    pub fn observe(&self, d: Duration) {
        let secs = d.as_secs_f64();
        if let Some(i) = LATENCY_BUCKETS.iter().position(|b| secs <= *b) {
            self.buckets[i].fetch_add(1, Ordering::Relaxed);
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        let micros = u64::try_from(d.as_micros()).unwrap_or(u64::MAX);
        self.sum_micros.fetch_add(micros, Ordering::Relaxed);
    }

    /// Observations so far.
    #[must_use]
    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }

    fn snapshot(&self) -> HistogramSnapshot {
        let mut cumulative = 0;
        let buckets = LATENCY_BUCKETS
            .iter()
            .zip(&self.buckets)
            .map(|(le, c)| {
                cumulative += c.load(Ordering::Relaxed);
                (*le, cumulative)
            })
            .collect();
        #[allow(clippy::cast_precision_loss)]
        let sum = self.sum_micros.load(Ordering::Relaxed) as f64 / 1e6;
        HistogramSnapshot {
            buckets,
            count: self.count(),
            sum,
        }
    }
}

struct HistogramSnapshot {
    buckets: Vec<(f64, u64)>,
    count: u64,
    sum: f64,
}

/// Escapes a label value for the text format.
fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            _ => out.push(c),
        }
    }
    out
}

fn labels(pairs: &[(&str, &str)]) -> String {
    if pairs.is_empty() {
        return String::new();
    }
    let body: Vec<String> = pairs
        .iter()
        .map(|(k, v)| format!("{k}=\"{}\"", escape(v)))
        .collect();
    format!("{{{}}}", body.join(","))
}

/// A page of the Prometheus text exposition format (version 0.0.4).
#[derive(Debug, Default)]
pub struct Page {
    text: String,
}

impl Page {
    /// An empty page.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn header(&mut self, name: &str, help: &str, kind: &str) {
        let _ = writeln!(self.text, "# HELP {name} {}", help.replace('\n', " "));
        let _ = writeln!(self.text, "# TYPE {name} {kind}");
    }

    /// A counter family. Each sample is a label set and its value. The name should end in
    /// `_total`.
    pub fn counter(&mut self, name: &str, help: &str, samples: &[(Vec<(&str, &str)>, u64)]) {
        self.header(name, help, "counter");
        for (l, v) in samples {
            let _ = writeln!(self.text, "{name}{} {v}", labels(l));
        }
    }

    /// A gauge family.
    pub fn gauge(&mut self, name: &str, help: &str, samples: &[(Vec<(&str, &str)>, f64)]) {
        self.header(name, help, "gauge");
        for (l, v) in samples {
            let _ = writeln!(self.text, "{name}{} {v}", labels(l));
        }
    }

    /// A histogram family with one series per label set.
    pub fn histogram(
        &mut self,
        name: &str,
        help: &str,
        series: &[(Vec<(&str, &str)>, &Histogram)],
    ) {
        self.header(name, help, "histogram");
        for (l, h) in series {
            let snap = h.snapshot();
            for (le, n) in &snap.buckets {
                let mut with_le = l.clone();
                let le_text = le.to_string();
                with_le.push(("le", &le_text));
                let _ = writeln!(self.text, "{name}_bucket{} {n}", labels(&with_le));
            }
            let mut inf = l.clone();
            inf.push(("le", "+Inf"));
            let _ = writeln!(self.text, "{name}_bucket{} {}", labels(&inf), snap.count);
            let _ = writeln!(self.text, "{name}_sum{} {}", labels(l), snap.sum);
            let _ = writeln!(self.text, "{name}_count{} {}", labels(l), snap.count);
        }
    }

    /// The finished page.
    #[must_use]
    pub fn finish(self) -> String {
        self.text
    }
}

/// Resident set size of this process in bytes, from `/proc/self/status` (Linux).
#[must_use]
pub fn resident_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    kb.checked_mul(1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_cap_their_label_values() {
        let c = Counters::default();
        for i in 0..100 {
            c.inc(&format!("code{i}"));
        }
        let snap = c.snapshot();
        assert_eq!(snap.len(), MAX_LABEL_VALUES + 1, "32 keys and 'other'");
        assert_eq!(
            snap.iter().find(|(k, _)| k == "other").map(|(_, v)| *v),
            Some(68)
        );
        c.inc("code0");
        assert_eq!(snap.len(), c.snapshot().len());
    }

    #[test]
    fn histogram_buckets_are_cumulative() {
        let h = Histogram::default();
        h.observe(Duration::from_millis(3));
        h.observe(Duration::from_millis(30));
        h.observe(Duration::from_secs(60));
        let mut p = Page::new();
        p.histogram("lat_seconds", "x", &[(vec![("c", "a")], &h)]);
        let text = p.finish();
        assert!(
            text.contains("lat_seconds_bucket{c=\"a\",le=\"0.005\"} 1"),
            "{text}"
        );
        assert!(text.contains("lat_seconds_bucket{c=\"a\",le=\"0.05\"} 2"));
        assert!(text.contains("lat_seconds_bucket{c=\"a\",le=\"10\"} 2"));
        assert!(text.contains("lat_seconds_bucket{c=\"a\",le=\"+Inf\"} 3"));
        assert!(text.contains("lat_seconds_count{c=\"a\"} 3"));
        assert!(text.contains("# TYPE lat_seconds histogram"));
    }

    #[test]
    fn label_values_are_escaped() {
        let mut p = Page::new();
        p.gauge("g", "h", &[(vec![("id", "a\"b\\c\nd")], 1.0)]);
        assert!(p.finish().contains(r#"g{id="a\"b\\c\nd"} 1"#));
    }

    #[test]
    fn page_has_help_type_and_plain_samples() {
        let mut p = Page::new();
        p.counter("x_total", "things", &[(vec![], 5)]);
        p.counter(
            "y_total",
            "by kind",
            &[(vec![("kind", "a")], 1), (vec![("kind", "b")], 2)],
        );
        assert_eq!(
            p.finish(),
            "# HELP x_total things\n# TYPE x_total counter\nx_total 5\n# HELP y_total by kind\n# TYPE y_total counter\ny_total{kind=\"a\"} 1\ny_total{kind=\"b\"} 2\n"
        );
    }

    #[test]
    fn rss_is_readable_on_linux() {
        if cfg!(target_os = "linux") {
            assert!(resident_bytes().is_some_and(|b| b > 0));
        }
    }
}
