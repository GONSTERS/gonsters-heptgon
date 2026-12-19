//! Asset hierarchy and point identity (FR-D04, decision C4, ADR-0005 section 1).
//!
//! The full order is enterprise, site, area, line, cell, asset. `enterprise` and `site` belong to
//! the node. A node declares which of `area`, `line` and `cell` it uses, always ending in
//! `asset`. An asset path must then have exactly that many segments: levels are declared, never
//! guessed from a path.

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::names::{Segment, SegmentError};

/// Maximum number of segments in a point path.
pub const MAX_POINT_PATH_SEGMENTS: usize = 8;

/// A level of the asset hierarchy, from the most general to the most specific.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// The company or owner. Set once per node.
    Enterprise,
    /// The plant or location. Set once per node.
    Site,
    /// An optional area inside the site.
    Area,
    /// An optional production line.
    Line,
    /// An optional cell.
    Cell,
    /// The machine or device that owns the points. Always present.
    Asset,
}

impl Level {
    /// The lower-case name used in configuration.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enterprise => "enterprise",
            Self::Site => "site",
            Self::Area => "area",
            Self::Line => "line",
            Self::Cell => "cell",
            Self::Asset => "asset",
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a hierarchy declaration was rejected.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HierarchyError {
    /// No levels were declared.
    #[error("the hierarchy must declare at least the 'asset' level")]
    Empty,
    /// `enterprise` or `site` appeared in the list.
    #[error("'{level}' is set once on the node and cannot be part of the asset path levels")]
    NodeLevel {
        /// The offending level.
        level: Level,
    },
    /// Levels are not in the fixed order area, line, cell, asset, or repeat.
    #[error("level '{next}' cannot follow '{previous}': the order is area, line, cell, asset")]
    OutOfOrder {
        /// The level before.
        previous: Level,
        /// The level that does not fit.
        next: Level,
    },
    /// The last level is not `asset`.
    #[error("the last level must be 'asset', found '{last}'")]
    NotEndingInAsset {
        /// The actual last level.
        last: Level,
    },
}

/// The levels of an asset path, for example `[area, line, cell, asset]` or just `[asset]`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Hierarchy {
    levels: Vec<Level>,
}

impl Hierarchy {
    /// Validates a declared level list.
    ///
    /// # Errors
    /// Returns an error if the list is empty, contains `enterprise` or `site`, is out of order,
    /// or does not end in `asset`.
    pub fn new(levels: &[Level]) -> Result<Self, HierarchyError> {
        let Some(&last) = levels.last() else {
            return Err(HierarchyError::Empty);
        };
        for &level in levels {
            if matches!(level, Level::Enterprise | Level::Site) {
                return Err(HierarchyError::NodeLevel { level });
            }
        }
        for pair in levels.windows(2) {
            if let [previous, next] = *pair
                && previous >= next
            {
                return Err(HierarchyError::OutOfOrder { previous, next });
            }
        }
        if last != Level::Asset {
            return Err(HierarchyError::NotEndingInAsset { last });
        }
        Ok(Self {
            levels: levels.to_vec(),
        })
    }

    /// The declared levels, in order.
    #[must_use]
    pub fn levels(&self) -> &[Level] {
        &self.levels
    }

    /// The number of segments an asset path must have.
    #[must_use]
    pub fn depth(&self) -> usize {
        self.levels.len()
    }
}

/// Why an asset path or a point path was rejected.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PathError {
    /// The asset path has the wrong number of segments for the declared hierarchy.
    #[error("asset path has {found} segment(s) but the hierarchy declares {expected} ({levels})")]
    WrongSegmentCount {
        /// Segments required.
        expected: usize,
        /// Segments found.
        found: usize,
        /// The declared levels, for example `area/line/cell/asset`.
        levels: String,
    },
    /// A segment of the asset path is invalid.
    #[error("invalid {level} name '{name}': {source}")]
    InvalidLevelName {
        /// The level the segment belongs to.
        level: Level,
        /// The text that was rejected.
        name: String,
        /// The reason.
        source: SegmentError,
    },
    /// The point path has no segments or too many.
    #[error("point path has {found} segment(s), it must have 1 to {MAX_POINT_PATH_SEGMENTS}")]
    PointPathLength {
        /// Segments found.
        found: usize,
    },
    /// A segment of the point path is invalid.
    #[error("invalid point path segment {index} '{name}': {source}")]
    InvalidPointSegment {
        /// Position of the segment, counted from 0.
        index: usize,
        /// The text that was rejected.
        name: String,
        /// The reason.
        source: SegmentError,
    },
}

/// The path of an asset below the node's enterprise and site, for example `mech/line1/cell2/cnc01`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AssetPath {
    segments: Vec<Segment>,
}

impl AssetPath {
    /// Parses `path` (segments separated by `/`) against a declared hierarchy.
    ///
    /// # Errors
    /// Returns an error if the segment count differs from the hierarchy depth or a segment is invalid.
    pub fn parse(hierarchy: &Hierarchy, path: &str) -> Result<Self, PathError> {
        let parts: Vec<&str> = path.split('/').collect();
        if parts.len() != hierarchy.depth() {
            let levels: Vec<&str> = hierarchy.levels().iter().map(|l| l.as_str()).collect();
            return Err(PathError::WrongSegmentCount {
                expected: hierarchy.depth(),
                found: parts.len(),
                levels: levels.join("/"),
            });
        }
        let mut segments = Vec::with_capacity(parts.len());
        for (part, &level) in parts.iter().zip(hierarchy.levels()) {
            let segment =
                Segment::new_level(part).map_err(|source| PathError::InvalidLevelName {
                    level,
                    name: (*part).to_owned(),
                    source,
                })?;
            segments.push(segment);
        }
        Ok(Self { segments })
    }

    /// The segments, from the first declared level to the asset.
    #[must_use]
    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }
}

impl fmt::Display for AssetPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_joined(f, &self.segments)
    }
}

/// The path of a point below its asset, for example `spindle/speed`. One to eight segments.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PointPath {
    segments: Vec<Segment>,
}

impl PointPath {
    /// Parses `path` (segments separated by `/`).
    ///
    /// # Errors
    /// Returns an error if there are no segments, more than [`MAX_POINT_PATH_SEGMENTS`], or a
    /// segment is invalid.
    pub fn parse(path: &str) -> Result<Self, PathError> {
        let parts: Vec<&str> = path.split('/').collect();
        if parts.is_empty() || parts.len() > MAX_POINT_PATH_SEGMENTS {
            return Err(PathError::PointPathLength { found: parts.len() });
        }
        let mut segments = Vec::with_capacity(parts.len());
        for (index, part) in parts.iter().enumerate() {
            let segment = Segment::new(part).map_err(|source| PathError::InvalidPointSegment {
                index,
                name: (*part).to_owned(),
                source,
            })?;
            segments.push(segment);
        }
        Ok(Self { segments })
    }

    /// The segments.
    #[must_use]
    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }
}

impl fmt::Display for PointPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_joined(f, &self.segments)
    }
}

fn write_joined(f: &mut fmt::Formatter<'_>, segments: &[Segment]) -> fmt::Result {
    for (i, segment) in segments.iter().enumerate() {
        if i > 0 {
            f.write_str("/")?;
        }
        f.write_str(segment.as_str())?;
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct PointIdInner {
    asset: AssetPath,
    point: PointPath,
}

/// The stable identity of a point within a node: its asset path plus its point path.
///
/// It is the key for per-point sequence numbers and appears in topics. Cloning is cheap.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PointId(Arc<PointIdInner>);

impl PointId {
    /// Combines an asset path and a point path.
    #[must_use]
    pub fn new(asset: AssetPath, point: PointPath) -> Self {
        Self(Arc::new(PointIdInner { asset, point }))
    }

    /// The asset the point belongs to.
    #[must_use]
    pub fn asset(&self) -> &AssetPath {
        &self.0.asset
    }

    /// The point's path below the asset.
    #[must_use]
    pub fn point(&self) -> &PointPath {
        &self.0.point
    }
}

impl fmt::Display for PointId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.0.asset, self.0.point)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> Hierarchy {
        Hierarchy::new(&[Level::Area, Level::Line, Level::Cell, Level::Asset]).unwrap()
    }

    #[test]
    fn hierarchy_accepts_valid_declarations() {
        assert_eq!(full().depth(), 4);
        assert_eq!(Hierarchy::new(&[Level::Asset]).unwrap().depth(), 1);
        assert!(Hierarchy::new(&[Level::Area, Level::Asset]).is_ok());
        assert!(Hierarchy::new(&[Level::Line, Level::Cell, Level::Asset]).is_ok());
    }

    #[test]
    fn hierarchy_rejects_bad_declarations() {
        assert_eq!(Hierarchy::new(&[]), Err(HierarchyError::Empty));
        assert_eq!(
            Hierarchy::new(&[Level::Site, Level::Asset]),
            Err(HierarchyError::NodeLevel { level: Level::Site })
        );
        assert_eq!(
            Hierarchy::new(&[Level::Enterprise, Level::Asset]),
            Err(HierarchyError::NodeLevel {
                level: Level::Enterprise
            })
        );
        assert_eq!(
            Hierarchy::new(&[Level::Line, Level::Area, Level::Asset]),
            Err(HierarchyError::OutOfOrder {
                previous: Level::Line,
                next: Level::Area
            })
        );
        assert_eq!(
            Hierarchy::new(&[Level::Area, Level::Area, Level::Asset]),
            Err(HierarchyError::OutOfOrder {
                previous: Level::Area,
                next: Level::Area
            })
        );
        assert_eq!(
            Hierarchy::new(&[Level::Area, Level::Line]),
            Err(HierarchyError::NotEndingInAsset { last: Level::Line })
        );
    }

    #[test]
    fn asset_path_must_match_declared_depth() {
        let h = full();
        let ok = AssetPath::parse(&h, "mech/line1/cell2/cnc01").unwrap();
        assert_eq!(ok.to_string(), "mech/line1/cell2/cnc01");
        assert_eq!(ok.segments().len(), 4);

        let err = AssetPath::parse(&h, "mech/line1/cnc01").unwrap_err();
        assert_eq!(
            err,
            PathError::WrongSegmentCount {
                expected: 4,
                found: 3,
                levels: "area/line/cell/asset".to_owned()
            }
        );
        assert!(err.to_string().contains("area/line/cell/asset"));
    }

    #[test]
    fn asset_path_errors_name_the_level() {
        let h = full();
        let err = AssetPath::parse(&h, "mech/line 1/cell2/cnc01").unwrap_err();
        match err {
            PathError::InvalidLevelName { level, name, .. } => {
                assert_eq!(level, Level::Line);
                assert_eq!(name, "line 1");
            }
            other => panic!("unexpected error {other:?}"),
        }
        assert!(matches!(
            AssetPath::parse(&h, "mech/line1/cell2/data"),
            Err(PathError::InvalidLevelName {
                level: Level::Asset,
                ..
            })
        ));
        assert!(matches!(
            AssetPath::parse(&h, "mech//cell2/cnc01"),
            Err(PathError::InvalidLevelName {
                level: Level::Line,
                ..
            })
        ));
    }

    #[test]
    fn point_path_rules() {
        assert_eq!(PointPath::parse("speed").unwrap().segments().len(), 1);
        assert_eq!(
            PointPath::parse("spindle/speed").unwrap().to_string(),
            "spindle/speed"
        );
        assert!(PointPath::parse("a/b/c/d/e/f/g/h").is_ok());
        assert_eq!(
            PointPath::parse("a/b/c/d/e/f/g/h/i"),
            Err(PathError::PointPathLength { found: 9 })
        );
        assert!(matches!(
            PointPath::parse(""),
            Err(PathError::InvalidPointSegment { index: 0, .. })
        ));
        assert!(matches!(
            PointPath::parse("a//b"),
            Err(PathError::InvalidPointSegment { index: 1, .. })
        ));
        assert!(matches!(
            PointPath::parse("a/+"),
            Err(PathError::InvalidPointSegment { index: 1, .. })
        ));
        // `data` is only reserved for hierarchy levels, not for point segments.
        assert!(PointPath::parse("data/meta").is_ok());
    }

    #[test]
    fn point_id_displays_asset_then_point() {
        let h = full();
        let id = PointId::new(
            AssetPath::parse(&h, "mech/line1/cell2/cnc01").unwrap(),
            PointPath::parse("spindle/speed").unwrap(),
        );
        assert_eq!(id.to_string(), "mech/line1/cell2/cnc01/spindle/speed");
        assert_eq!(id.clone(), id);
        assert_eq!(id.point().to_string(), "spindle/speed");
    }
}
