//! An alarm or event that a source reports (FR-C10). It is not a sample: it has no point and no
//! value, and each one is published once.

use crate::time::UtcTime;

/// One report of an alarm, as the source worded it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alarm {
    /// Unique for this report, so that a consumer can drop a duplicate.
    pub id: String,
    /// What the alarm is about.
    pub source: String,
    /// Which alarm of that source, if the source has conditions.
    pub condition: Option<String>,
    /// The text of the source.
    pub message: String,
    /// 1 (lowest) to 1000 (highest).
    pub severity: u16,
    /// Whether the condition holds now, if the source says.
    pub active: Option<bool>,
    /// Whether somebody acknowledged it, if the source says.
    pub acked: Option<bool>,
    /// When it happened, by the source.
    pub ts: Option<UtcTime>,
}
