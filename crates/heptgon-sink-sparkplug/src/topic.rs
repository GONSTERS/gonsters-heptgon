//! Sparkplug B topics and device ids (FR-S02, ADR-0014).
//!
//! `spBv1.0/{group_id}/{message_type}/{edge_node_id}[/{device_id}]`, and the host state topic
//! `spBv1.0/STATE/{host_id}`.

use std::collections::BTreeMap;
use std::fmt;

use thiserror::Error;

/// The namespace element of every Sparkplug B topic.
pub const NAMESPACE: &str = "spBv1.0";

/// Sparkplug message types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MessageType {
    /// Node birth.
    NBirth,
    /// Node death.
    NDeath,
    /// Node data.
    NData,
    /// Node command.
    NCmd,
    /// Device birth.
    DBirth,
    /// Device death.
    DDeath,
    /// Device data.
    DData,
    /// Device command.
    DCmd,
}

impl MessageType {
    /// The name in the topic.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NBirth => "NBIRTH",
            Self::NDeath => "NDEATH",
            Self::NData => "NDATA",
            Self::NCmd => "NCMD",
            Self::DBirth => "DBIRTH",
            Self::DDeath => "DDEATH",
            Self::DData => "DDATA",
            Self::DCmd => "DCMD",
        }
    }

    /// The type named in a topic, `None` for anything else.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "NBIRTH" => Self::NBirth,
            "NDEATH" => Self::NDeath,
            "NDATA" => Self::NData,
            "NCMD" => Self::NCmd,
            "DBIRTH" => Self::DBirth,
            "DDEATH" => Self::DDeath,
            "DDATA" => Self::DData,
            "DCMD" => Self::DCmd,
            _ => return None,
        })
    }
}

impl fmt::Display for MessageType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why an identifier cannot be used in a topic.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IdError {
    /// The identifier is empty.
    #[error("{what} is empty")]
    Empty {
        /// Which identifier.
        what: &'static str,
    },
    /// The identifier contains a character that is not allowed in a topic level.
    #[error("{what} {value:?} contains {found:?}, which a Sparkplug topic level may not")]
    BadChar {
        /// Which identifier.
        what: &'static str,
        /// The identifier.
        value: String,
        /// The offending character.
        found: char,
    },
    /// Two assets map to the same device id.
    #[error("assets {first:?} and {second:?} both become device id {device_id:?}")]
    DeviceCollision {
        /// The first asset.
        first: String,
        /// The second asset.
        second: String,
        /// The shared device id.
        device_id: String,
    },
}

/// Checks one topic level: not empty, no `/`, `+`, `#` or NUL.
///
/// # Errors
/// Returns the reason the level cannot be used.
pub fn check_level(what: &'static str, value: &str) -> Result<(), IdError> {
    if value.is_empty() {
        return Err(IdError::Empty { what });
    }
    match value.chars().find(|c| matches!(c, '/' | '+' | '#' | '\0')) {
        Some(found) => Err(IdError::BadChar {
            what,
            value: value.to_owned(),
            found,
        }),
        None => Ok(()),
    }
}

/// The device id of an asset path: `/` becomes `.`.
///
/// # Errors
/// Returns an error if the result is not a valid topic level.
pub fn device_id(asset_path: &str) -> Result<String, IdError> {
    let id = asset_path.replace('/', ".");
    check_level("device id", &id)?;
    Ok(id)
}

/// Rejects asset paths that share a device id (`a.b/c` and `a/b.c`).
///
/// # Errors
/// Returns the first collision found, or an invalid device id.
pub fn check_unique_device_ids<'a>(
    asset_paths: impl IntoIterator<Item = &'a str>,
) -> Result<(), IdError> {
    let mut seen: BTreeMap<String, &str> = BTreeMap::new();
    for path in asset_paths {
        let id = device_id(path)?;
        if let Some(first) = seen.insert(id.clone(), path)
            && first != path
        {
            return Err(IdError::DeviceCollision {
                first: first.to_owned(),
                second: path.to_owned(),
                device_id: id,
            });
        }
    }
    Ok(())
}

/// Topic builder for one edge node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Topics {
    group: String,
    node: String,
}

impl Topics {
    /// Topics for `group_id` / `edge_node_id`.
    ///
    /// # Errors
    /// Returns an error if either is not a valid topic level.
    pub fn new(group_id: &str, edge_node_id: &str) -> Result<Self, IdError> {
        check_level("group_id", group_id)?;
        check_level("edge_node_id", edge_node_id)?;
        Ok(Self {
            group: group_id.to_owned(),
            node: edge_node_id.to_owned(),
        })
    }

    /// The group id.
    #[must_use]
    pub fn group(&self) -> &str {
        &self.group
    }

    /// The edge node id.
    #[must_use]
    pub fn node(&self) -> &str {
        &self.node
    }

    /// A node level topic (`NBIRTH`, `NDEATH`, `NDATA`, `NCMD`).
    #[must_use]
    pub fn node_topic(&self, kind: MessageType) -> String {
        format!("{NAMESPACE}/{}/{kind}/{}", self.group, self.node)
    }

    /// A device level topic (`DBIRTH`, `DDEATH`, `DDATA`, `DCMD`).
    #[must_use]
    pub fn device_topic(&self, kind: MessageType, device_id: &str) -> String {
        format!(
            "{NAMESPACE}/{}/{kind}/{}/{device_id}",
            self.group, self.node
        )
    }
}

/// What an incoming message is, judged by its topic alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Incoming {
    /// `NCMD` for this node.
    NodeCommand,
    /// `DCMD` for a device of this node.
    DeviceCommand,
    /// The state of the primary host.
    HostState,
    /// Anything else.
    Other,
}

impl Topics {
    /// The filter that receives every `DCMD` of this node.
    #[must_use]
    pub fn device_command_filter(&self) -> String {
        format!(
            "{NAMESPACE}/{}/{}/{}/#",
            self.group,
            MessageType::DCmd,
            self.node
        )
    }

    /// Classifies a topic. `host_id` is the configured primary host, if any.
    #[must_use]
    pub fn classify(&self, topic: &str, host_id: Option<&str>) -> Incoming {
        if topic == self.node_topic(MessageType::NCmd) {
            return Incoming::NodeCommand;
        }
        let dcmd = format!(
            "{NAMESPACE}/{}/{}/{}/",
            self.group,
            MessageType::DCmd,
            self.node
        );
        if topic.starts_with(&dcmd) {
            return Incoming::DeviceCommand;
        }
        match host_id {
            Some(h) if state_topic(h).is_ok_and(|t| t == topic) => Incoming::HostState,
            _ => Incoming::Other,
        }
    }
}

/// The state a primary host announced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostState {
    /// The host is online.
    pub online: bool,
    /// The host's timestamp (ms), if it gave one. Older announcements are ignored.
    pub timestamp: Option<u64>,
}

/// Reads a `STATE` payload: the Sparkplug 3.0 JSON `{"online":true,"timestamp":1}`, or the
/// older text `ONLINE` / `OFFLINE`. `None` for anything else.
#[must_use]
pub fn parse_host_state(payload: &[u8]) -> Option<HostState> {
    let text = std::str::from_utf8(payload).ok()?.trim();
    if text.eq_ignore_ascii_case("online") {
        return Some(HostState {
            online: true,
            timestamp: None,
        });
    }
    if text.eq_ignore_ascii_case("offline") {
        return Some(HostState {
            online: false,
            timestamp: None,
        });
    }
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    Some(HostState {
        online: v.get("online")?.as_bool()?,
        timestamp: v.get("timestamp").and_then(serde_json::Value::as_u64),
    })
}

/// The primary host state topic.
///
/// # Errors
/// Returns an error if `host_id` is not a valid topic level.
pub fn state_topic(host_id: &str) -> Result<String, IdError> {
    check_level("primary_host_id", host_id)?;
    Ok(format!("{NAMESPACE}/STATE/{host_id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topics_follow_the_specification() {
        let t = Topics::new("acme-plant1", "edge1").unwrap_or_else(|_| unreachable!("valid"));
        assert_eq!(
            t.node_topic(MessageType::NBirth),
            "spBv1.0/acme-plant1/NBIRTH/edge1"
        );
        assert_eq!(
            t.node_topic(MessageType::NCmd),
            "spBv1.0/acme-plant1/NCMD/edge1"
        );
        assert_eq!(
            t.device_topic(MessageType::DData, "press.1"),
            "spBv1.0/acme-plant1/DDATA/edge1/press.1"
        );
        assert_eq!(state_topic("scada").as_deref(), Ok("spBv1.0/STATE/scada"));
    }

    #[test]
    fn levels_reject_wildcards_slashes_and_empty() {
        for bad in ["", "a/b", "a+", "#", "a\0b"] {
            assert!(Topics::new(bad, "n").is_err(), "{bad:?}");
            assert!(Topics::new("g", bad).is_err(), "{bad:?}");
            assert!(state_topic(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn device_id_replaces_slashes() {
        assert_eq!(
            device_id("line1/cell2/press"),
            Ok("line1.cell2.press".to_owned())
        );
        assert_eq!(device_id("press"), Ok("press".to_owned()));
        assert!(device_id("").is_err());
    }

    #[test]
    fn colliding_device_ids_are_rejected() {
        assert!(
            check_unique_device_ids(["a/b", "a/c", "a/b"]).is_ok(),
            "same asset twice is fine"
        );
        let err = check_unique_device_ids(["a.b/c", "a/b.c"]);
        assert!(
            matches!(err, Err(IdError::DeviceCollision { device_id, .. }) if device_id == "a.b.c")
        );
    }

    #[test]
    fn incoming_topics_are_classified() {
        let t = Topics::new("g", "n").unwrap_or_else(|_| unreachable!("valid"));
        assert_eq!(t.classify("spBv1.0/g/NCMD/n", None), Incoming::NodeCommand);
        assert_eq!(
            t.classify("spBv1.0/g/DCMD/n/dev", None),
            Incoming::DeviceCommand
        );
        assert_eq!(
            t.classify("spBv1.0/g/DCMD/n/a.b", Some("h")),
            Incoming::DeviceCommand
        );
        assert_eq!(
            t.classify("spBv1.0/STATE/h", Some("h")),
            Incoming::HostState
        );
        assert_eq!(t.classify("spBv1.0/STATE/h", None), Incoming::Other);
        assert_eq!(t.classify("spBv1.0/STATE/x", Some("h")), Incoming::Other);
        assert_eq!(t.classify("spBv1.0/g/NCMD/other", None), Incoming::Other);
        assert_eq!(t.classify("spBv1.0/g/DDATA/n/dev", None), Incoming::Other);
        assert_eq!(t.device_command_filter(), "spBv1.0/g/DCMD/n/#");
    }

    #[test]
    fn host_state_formats() {
        let s = |b: &[u8]| parse_host_state(b);
        assert_eq!(
            s(br#"{"online":true,"timestamp":5}"#),
            Some(HostState {
                online: true,
                timestamp: Some(5)
            })
        );
        assert_eq!(
            s(br#"{"online":false}"#),
            Some(HostState {
                online: false,
                timestamp: None
            })
        );
        assert_eq!(
            s(b"ONLINE"),
            Some(HostState {
                online: true,
                timestamp: None
            })
        );
        assert_eq!(
            s(b" offline\n"),
            Some(HostState {
                online: false,
                timestamp: None
            })
        );
        for bad in [
            &b""[..],
            b"{}",
            b"maybe",
            br#"{"online":"yes"}"#,
            &[0xff, 0xfe],
        ] {
            assert_eq!(s(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn message_types_round_trip() {
        for k in [
            MessageType::NBirth,
            MessageType::NDeath,
            MessageType::NData,
            MessageType::NCmd,
            MessageType::DBirth,
            MessageType::DDeath,
            MessageType::DData,
            MessageType::DCmd,
        ] {
            assert_eq!(MessageType::parse(k.as_str()), Some(k));
        }
        assert_eq!(MessageType::parse("STATE"), None);
    }
}
