//! A recording, the CSV of the file output, played back at the pace it was made.

use std::collections::HashMap;

use heptgon_connector_sdk::{ConnectorError, PointSpec, Reading};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::time::UtcTime;
use heptgon_core::value::DataType;

use crate::values::{fields, typed};

/// The columns of a recording that are used.
const COLUMNS: [&str; 7] = [
    "time",
    "asset",
    "point",
    "value",
    "value_bool",
    "value_text",
    "quality",
];

#[derive(Debug)]
struct Sample {
    /// Milliseconds after the first row of the recording.
    at: u64,
    asset: String,
    text: String,
    quality: Quality,
}

#[derive(Debug)]
pub(crate) struct Recording {
    /// By point, in the order of time.
    points: HashMap<String, Vec<Sample>>,
    /// Milliseconds after which it starts again.
    period: u64,
}

fn bad(what: String) -> ConnectorError {
    ConnectorError::Protocol(what)
}

/// The `'` that the file output puts before a text that a spreadsheet would run.
fn inert(text: &str) -> &str {
    match text.strip_prefix('\'') {
        Some(rest) if rest.starts_with(['=', '+', '-', '@', '\t', '\r']) => rest,
        _ => text,
    }
}

impl Recording {
    pub(crate) fn parse(text: &[u8]) -> Result<Self, ConnectorError> {
        let text = std::str::from_utf8(text).map_err(|_| bad("the file is not UTF-8".into()))?;
        let mut lines = text.trim_start_matches('\u{feff}').lines();
        let header = lines.next().and_then(fields).unwrap_or_default();
        let mut at = [0; COLUMNS.len()];
        for (at, name) in at.iter_mut().zip(COLUMNS) {
            *at = header
                .iter()
                .position(|h| h == name)
                .ok_or_else(|| bad(format!("not a recording: there is no column '{name}'")))?;
        }
        let mut rows = Vec::new();
        for (i, line) in lines.enumerate().filter(|(_, line)| !line.is_empty()) {
            let wrong = |what| bad(format!("line {}: {what}", i + 2));
            let cells = fields(line)
                .filter(|c| c.len() == header.len())
                .ok_or_else(|| wrong("not the columns of the header"))?;
            let [time, asset, point, value, flag, words, quality] =
                at.map(|n| cells.get(n).map_or("", String::as_str));
            let time = UtcTime::parse_rfc3339(time).map_err(|_| wrong("not a time"))?;
            let text = [value, flag, inert(words)]
                .into_iter()
                .find(|cell| !cell.is_empty())
                .unwrap_or_default();
            let quality = match quality {
                "good" => Quality::Good,
                "uncertain" => Quality::Uncertain,
                _ => Quality::Bad,
            };
            rows.push((
                time.unix_nanos(),
                asset.to_owned(),
                point.to_owned(),
                text.to_owned(),
                quality,
            ));
        }
        rows.sort_by_key(|row| row.0);
        let first = rows
            .first()
            .map(|row| row.0)
            .ok_or_else(|| bad("the recording has no rows".into()))?;
        let mut points: HashMap<String, Vec<Sample>> = HashMap::new();
        let mut last = 0;
        for (time, asset, point, text, quality) in rows {
            last = u64::try_from((time - first) / 1_000_000).unwrap_or(u64::MAX);
            points.entry(point).or_default().push(Sample {
                at: last,
                asset,
                text,
                quality,
            });
        }
        Ok(Self {
            points,
            // The last row lasts a second before the first comes back.
            period: last.saturating_add(1_000),
        })
    }

    /// What `spec` read `elapsed` milliseconds after the start. Its address is `point` or
    /// `asset:point`.
    pub(crate) fn reading(&self, spec: &PointSpec, elapsed: u64) -> Reading {
        let none = Reading::bad(QualityReason::SourceReported);
        let (asset, point) = match spec.address.split_once(':') {
            Some((asset, point)) => (Some(asset), point),
            None => (None, spec.address.as_str()),
        };
        let Some(samples) = self.points.get(point) else {
            return none;
        };
        let now = elapsed % self.period;
        let past = samples.partition_point(|s| s.at <= now);
        let found = samples
            .iter()
            .take(past)
            .rev()
            .find(|s| asset.is_none_or(|a| s.asset == a));
        match found {
            Some(sample) if sample.quality != Quality::Bad => recorded(sample, &spec.data_type),
            _ => none,
        }
    }
}

fn recorded(sample: &Sample, ty: &DataType) -> Reading {
    match typed(&sample.text, ty) {
        Ok(value) => Reading {
            quality: sample.quality,
            reason: (sample.quality != Quality::Good).then_some(QualityReason::SourceReported),
            ..Reading::good(value, None)
        },
        Err(reason) => Reading::bad(reason),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn random_recordings_never_panic(rows in "\\PC{0,200}") {
            let text = format!("time,asset,point,value,value_bool,value_text,quality\n{rows}");
            let _ = Recording::parse(text.as_bytes());
        }
    }
}
