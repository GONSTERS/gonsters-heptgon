//! Alarms and events of the server (FR-C10): which fields are asked for and what they become.
//!
//! Only a subscription is made. There is no condition refresh and no acknowledge: both are method
//! calls, and this connector never calls one (FR-M07). So a condition that was already active when
//! the session began is reported at its next change.

use heptgon_core::alarm::Alarm;
use heptgon_core::time::UtcTime;
use opcua::types::{
    AttributeId, ContentFilter, EventFilter, NodeId, NumericRange, QualifiedName,
    SimpleAttributeOperand, Variant,
};

/// The fields, in the order [`alarm`] reads them: the declaring type and the browse path.
const FIELDS: [(u32, &[&str]); 9] = [
    // BaseEventType.
    (2041, &["EventId"]),
    (2041, &["SourceName"]),
    (2041, &["Message"]),
    (2041, &["Severity"]),
    (2041, &["Time"]),
    // ConditionType, AlarmConditionType and AcknowledgeableConditionType.
    (2782, &["ConditionName"]),
    (2915, &["ActiveState", "Id"]),
    (2881, &["AckedState", "Id"]),
    // To tell an event without a message from no event.
    (2041, &["EventType"]),
];

pub(crate) fn filter() -> EventFilter {
    let select = FIELDS
        .iter()
        .map(|(ty, path)| SimpleAttributeOperand {
            type_definition_id: NodeId::new(0, *ty),
            browse_path: Some(path.iter().map(|p| QualifiedName::new(0, *p)).collect()),
            attribute_id: AttributeId::Value as u32,
            index_range: NumericRange::None,
        })
        .collect();
    EventFilter {
        select_clauses: Some(select),
        where_clause: ContentFilter { elements: None },
    }
}

/// The event of one notification. `None` if it is not one, or below `min_severity`.
pub(crate) fn alarm(fields: &[Variant], min_severity: u16) -> Option<Alarm> {
    let [
        id,
        source,
        message,
        severity,
        time,
        condition,
        active,
        acked,
        _,
    ] = fields
    else {
        return None;
    };
    let text = |v: &Variant| match v {
        Variant::String(s) => s.value().clone(),
        Variant::LocalizedText(t) => t.text.value().clone(),
        _ => None,
    };
    let flag = |v: &Variant| match v {
        Variant::Boolean(b) => Some(*b),
        _ => None,
    };
    let severity = match severity {
        Variant::UInt16(s) => *s,
        _ => return None,
    };
    if severity < min_severity {
        return None;
    }
    let id = match id {
        Variant::ByteString(bytes) => bytes
            .value
            .as_deref()?
            .iter()
            .take(64)
            .map(|b| format!("{b:02x}"))
            .collect(),
        _ => return None,
    };
    let ts = match time {
        Variant::DateTime(t) => t
            .as_chrono()
            .timestamp_nanos_opt()
            .and_then(|n| UtcTime::from_unix_nanos(i128::from(n)).ok()),
        _ => None,
    };
    Some(Alarm {
        id,
        source: text(source).unwrap_or_default(),
        condition: text(condition),
        message: text(message).unwrap_or_default(),
        severity,
        active: flag(active),
        acked: flag(acked),
        ts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use opcua::types::{ByteString, LocalizedText, UAString};

    fn fields(severity: u16) -> Vec<Variant> {
        vec![
            Variant::from(ByteString::from(vec![0xab_u8, 0x01])),
            Variant::from(UAString::from("Press1")),
            Variant::from(LocalizedText::from("Oil hot")),
            Variant::UInt16(severity),
            Variant::Empty,
            Variant::from(UAString::from("OilTemp")),
            Variant::Boolean(true),
            Variant::Empty,
            Variant::Empty,
        ]
    }

    #[test]
    fn a_notification_becomes_an_alarm_above_the_threshold() {
        let alarm = alarm(&fields(500), 500).unwrap();
        assert_eq!(
            (alarm.id.as_str(), alarm.source.as_str(), alarm.severity),
            ("ab01", "Press1", 500)
        );
        assert_eq!(alarm.message, "Oil hot");
        assert_eq!(alarm.condition.as_deref(), Some("OilTemp"));
        assert_eq!(
            (alarm.active, alarm.acked, alarm.ts),
            (Some(true), None, None)
        );
    }

    #[test]
    fn too_low_or_unreadable_is_left_out() {
        assert!(alarm(&fields(499), 500).is_none());
        assert!(alarm(&fields(500)[..3], 1).is_none());
        let mut no_id = fields(500);
        no_id[0] = Variant::Empty;
        assert!(alarm(&no_id, 1).is_none());
    }

    #[test]
    fn every_field_of_the_filter_is_read() {
        assert_eq!(filter().select_clauses.map(|c| c.len()), Some(9));
    }
}
