//! Topic construction for the JSON UNS (ADR-0005, section 1).
//!
//! All topics are built from validated [`Segment`]s, so they cannot contain MQTT wildcards,
//! empty levels or a leading `$`. The total length is checked against [`MAX_TOPIC_LEN`].

use thiserror::Error;

use crate::hierarchy::{AssetPath, Hierarchy, PointId};
use crate::names::Segment;

/// Maximum topic length in bytes.
pub const MAX_TOPIC_LEN: usize = 512;

/// The reserved branch under a site that holds gateway status topics.
pub const SYSTEM_BRANCH: &str = "_heptgon";

/// The two per-point branches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Branch {
    /// Sample values: `.../data/{point_path}`.
    Data,
    /// Point metadata: `.../meta/{point_path}`.
    Meta,
}

impl Branch {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Data => "data",
            Self::Meta => "meta",
        }
    }
}

/// Why a topic could not be built.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TopicError {
    /// The topic is longer than [`MAX_TOPIC_LEN`].
    #[error("topic '{topic}' is {len} bytes, the limit is {MAX_TOPIC_LEN}")]
    TooLong {
        /// The topic that was built.
        topic: String,
        /// Its length in bytes.
        len: usize,
    },
    /// The asset path does not have the number of segments the node's hierarchy declares.
    #[error("asset path has {found} segment(s) but the node's hierarchy has {expected}")]
    HierarchyMismatch {
        /// Segments the hierarchy requires.
        expected: usize,
        /// Segments the asset path has.
        found: usize,
    },
}

/// The node's place in the UNS: enterprise, site and the declared asset hierarchy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Namespace {
    enterprise: Segment,
    site: Segment,
    hierarchy: Hierarchy,
}

impl Namespace {
    /// Creates a namespace.
    #[must_use]
    pub fn new(enterprise: Segment, site: Segment, hierarchy: Hierarchy) -> Self {
        Self {
            enterprise,
            site,
            hierarchy,
        }
    }

    /// The declared asset hierarchy.
    #[must_use]
    pub fn hierarchy(&self) -> &Hierarchy {
        &self.hierarchy
    }

    fn asset_prefix(&self, asset: &AssetPath) -> Result<String, TopicError> {
        if asset.segments().len() != self.hierarchy.depth() {
            return Err(TopicError::HierarchyMismatch {
                expected: self.hierarchy.depth(),
                found: asset.segments().len(),
            });
        }
        Ok(format!("{}/{}/{}", self.enterprise, self.site, asset))
    }

    /// `{enterprise}/{site}/{asset path}/{data|meta}/{point path}`.
    ///
    /// # Errors
    /// Returns an error if the asset path does not match the hierarchy or the topic is too long.
    pub fn point_topic(&self, branch: Branch, id: &PointId) -> Result<String, TopicError> {
        let prefix = self.asset_prefix(id.asset())?;
        check_len(format!("{prefix}/{}/{}", branch.as_str(), id.point()))
    }

    /// `{enterprise}/{site}/{asset path}/event/{event_type}`.
    ///
    /// # Errors
    /// Returns an error if the asset path does not match the hierarchy or the topic is too long.
    pub fn event_topic(
        &self,
        asset: &AssetPath,
        event_type: &Segment,
    ) -> Result<String, TopicError> {
        let prefix = self.asset_prefix(asset)?;
        check_len(format!("{prefix}/event/{event_type}"))
    }

    /// `{enterprise}/{site}/_heptgon/{node_id}/status`.
    ///
    /// # Errors
    /// Returns an error if the topic is too long.
    pub fn node_status_topic(&self, node_id: &Segment) -> Result<String, TopicError> {
        check_len(format!(
            "{}/{}/{SYSTEM_BRANCH}/{node_id}/status",
            self.enterprise, self.site
        ))
    }

    /// `{enterprise}/{site}/_heptgon/{node_id}/connections/{connection_id}/status`.
    ///
    /// # Errors
    /// Returns an error if the topic is too long.
    pub fn connection_status_topic(
        &self,
        node_id: &Segment,
        connection_id: &Segment,
    ) -> Result<String, TopicError> {
        check_len(format!(
            "{}/{}/{SYSTEM_BRANCH}/{node_id}/connections/{connection_id}/status",
            self.enterprise, self.site
        ))
    }
}

fn check_len(topic: String) -> Result<String, TopicError> {
    if topic.len() > MAX_TOPIC_LEN {
        let len = topic.len();
        return Err(TopicError::TooLong { topic, len });
    }
    Ok(topic)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hierarchy::{Level, PointPath};
    use proptest::prelude::*;

    fn ns() -> Namespace {
        Namespace::new(
            Segment::new_level("example").unwrap(),
            Segment::new_level("duisburg").unwrap(),
            Hierarchy::new(&[Level::Area, Level::Line, Level::Cell, Level::Asset]).unwrap(),
        )
    }

    fn id(asset: &str, point: &str) -> PointId {
        PointId::new(
            AssetPath::parse(ns().hierarchy(), asset).unwrap(),
            PointPath::parse(point).unwrap(),
        )
    }

    #[test]
    fn builds_the_documented_topics() {
        let ns = ns();
        let p = id("mech/line1/cell2/cnc01", "spindle/speed");
        assert_eq!(
            ns.point_topic(Branch::Data, &p).unwrap(),
            "example/duisburg/mech/line1/cell2/cnc01/data/spindle/speed"
        );
        assert_eq!(
            ns.point_topic(Branch::Meta, &p).unwrap(),
            "example/duisburg/mech/line1/cell2/cnc01/meta/spindle/speed"
        );
        let ev = Segment::new("connection_state").unwrap();
        assert_eq!(
            ns.event_topic(p.asset(), &ev).unwrap(),
            "example/duisburg/mech/line1/cell2/cnc01/event/connection_state"
        );
        let node = Segment::new("heptgon-edge-01").unwrap();
        let conn = Segment::new("cnc01").unwrap();
        assert_eq!(
            ns.node_status_topic(&node).unwrap(),
            "example/duisburg/_heptgon/heptgon-edge-01/status"
        );
        assert_eq!(
            ns.connection_status_topic(&node, &conn).unwrap(),
            "example/duisburg/_heptgon/heptgon-edge-01/connections/cnc01/status"
        );
    }

    #[test]
    fn optional_levels_are_omitted_when_not_declared() {
        let ns = Namespace::new(
            Segment::new_level("example").unwrap(),
            Segment::new_level("duisburg").unwrap(),
            Hierarchy::new(&[Level::Asset]).unwrap(),
        );
        let p = PointId::new(
            AssetPath::parse(ns.hierarchy(), "plc01").unwrap(),
            PointPath::parse("counter/parts").unwrap(),
        );
        assert_eq!(
            ns.point_topic(Branch::Data, &p).unwrap(),
            "example/duisburg/plc01/data/counter/parts"
        );
    }

    #[test]
    fn rejects_an_asset_from_another_hierarchy() {
        let other = Hierarchy::new(&[Level::Asset]).unwrap();
        let p = PointId::new(
            AssetPath::parse(&other, "plc01").unwrap(),
            PointPath::parse("x").unwrap(),
        );
        assert_eq!(
            ns().point_topic(Branch::Data, &p),
            Err(TopicError::HierarchyMismatch {
                expected: 4,
                found: 1
            })
        );
    }

    #[test]
    fn rejects_topics_over_512_bytes() {
        let long = "a".repeat(64);
        let point = PointPath::parse(&[long.as_str(); 8].join("/")).unwrap();
        let p = PointId::new(
            AssetPath::parse(ns().hierarchy(), "mech/line1/cell2/cnc01").unwrap(),
            point,
        );
        let err = ns().point_topic(Branch::Data, &p).unwrap_err();
        assert!(matches!(err, TopicError::TooLong { len, .. } if len > MAX_TOPIC_LEN));
    }

    fn seg() -> impl Strategy<Value = String> {
        "[A-Za-z0-9][A-Za-z0-9._-]{0,15}"
    }

    proptest! {
        /// ADR-0005: no generated topic contains a wildcard, an empty level or a leading `$`.
        #[test]
        fn generated_topics_are_always_safe(
            area in seg(), line in seg(), cell in seg(), asset in seg(),
            points in proptest::collection::vec(seg(), 1..=8),
        ) {
            let ns = ns();
            let asset_path = format!("{area}/{line}/{cell}/{asset}");
            let point_path = points.join("/");
            // Segments such as `data` are reserved for levels; skip those generated cases.
            prop_assume!([&area, &line, &cell, &asset].iter().all(|s| !crate::names::RESERVED_LEVEL_NAMES.contains(&s.as_str())));
            let id = PointId::new(
                AssetPath::parse(ns.hierarchy(), &asset_path).unwrap(),
                PointPath::parse(&point_path).unwrap(),
            );
            for branch in [Branch::Data, Branch::Meta] {
                let topic = ns.point_topic(branch, &id).unwrap();
                prop_assert!(!topic.contains(['+', '#', '\0']));
                prop_assert!(!topic.starts_with(['$', '/']) && !topic.ends_with('/'));
                prop_assert!(!topic.contains("//"));
                prop_assert!(topic.len() <= MAX_TOPIC_LEN);
                prop_assert!(topic.starts_with("example/duisburg/"));
            }
        }
    }
}
