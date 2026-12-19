//! Validated name segments (ADR-0005, section 1).
//!
//! Every part of a topic that Heptgon builds from configuration (hierarchy levels, node and
//! connection ids, point path segments) is a [`Segment`]. A segment can never contain
//! `/`, `+`, `#`, spaces, control characters or start with `_` or `$`, so a topic built from
//! segments cannot contain MQTT wildcards or empty levels.

use std::fmt;
use std::str::FromStr;

use thiserror::Error;

/// Maximum length of one segment, in characters (all allowed characters are ASCII).
pub const MAX_SEGMENT_LEN: usize = 64;

/// Names that hierarchy levels may not use, because they are topic branch names.
pub const RESERVED_LEVEL_NAMES: [&str; 3] = ["data", "meta", "event"];

/// Why a name was rejected.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SegmentError {
    /// The name is empty.
    #[error("name is empty")]
    Empty,
    /// The name starts with a character other than a letter or digit.
    #[error("name must start with a letter or digit, found {found:?}")]
    BadStart {
        /// The offending first character.
        found: char,
    },
    /// The name contains a character that is not allowed.
    #[error(
        "character {found:?} at position {index} is not allowed (use letters, digits, '.', '_' and '-')"
    )]
    BadChar {
        /// The offending character.
        found: char,
        /// Its position, counted in characters from 0.
        index: usize,
    },
    /// The name is longer than [`MAX_SEGMENT_LEN`].
    #[error("name has {len} characters, the limit is {MAX_SEGMENT_LEN}")]
    TooLong {
        /// Length in characters.
        len: usize,
    },
    /// The name is reserved for topic branches (`data`, `meta`, `event`).
    #[error(
        "'{name}' is reserved for topic branches (data, meta, event) and cannot name a hierarchy level"
    )]
    Reserved {
        /// The reserved name.
        name: String,
    },
}

/// One validated name: `^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Segment(String);

impl Segment {
    /// Validates `name` as a segment.
    ///
    /// # Errors
    /// Returns the first rule the name breaks.
    pub fn new(name: &str) -> Result<Self, SegmentError> {
        let mut chars = name.chars().enumerate();
        let Some((_, first)) = chars.next() else {
            return Err(SegmentError::Empty);
        };
        if !first.is_ascii_alphanumeric() {
            return Err(SegmentError::BadStart { found: first });
        }
        for (index, found) in chars {
            if !(found.is_ascii_alphanumeric() || matches!(found, '.' | '_' | '-')) {
                return Err(SegmentError::BadChar { found, index });
            }
        }
        // Only ASCII passed the checks above, so bytes and characters are the same.
        if name.len() > MAX_SEGMENT_LEN {
            return Err(SegmentError::TooLong { len: name.len() });
        }
        Ok(Self(name.to_owned()))
    }

    /// Validates `name` as a hierarchy level name: a segment that is not `data`, `meta` or `event`.
    ///
    /// # Errors
    /// Returns the first rule the name breaks.
    pub fn new_level(name: &str) -> Result<Self, SegmentError> {
        let segment = Self::new(name)?;
        if RESERVED_LEVEL_NAMES.contains(&segment.as_str()) {
            return Err(SegmentError::Reserved {
                name: name.to_owned(),
            });
        }
        Ok(segment)
    }

    /// The name as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Segment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for Segment {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl FromStr for Segment {
    type Err = SegmentError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn accepts_typical_names() {
        for ok in [
            "mech",
            "line1",
            "cnc01",
            "a.b-c_d",
            "9x",
            "A",
            "heptgon-edge-01",
        ] {
            assert!(Segment::new(ok).is_ok(), "{ok} should be valid");
        }
    }

    #[test]
    fn rejects_unsafe_names() {
        assert_eq!(Segment::new(""), Err(SegmentError::Empty));
        assert_eq!(
            Segment::new("_heptgon"),
            Err(SegmentError::BadStart { found: '_' })
        );
        assert_eq!(
            Segment::new("$SYS"),
            Err(SegmentError::BadStart { found: '$' })
        );
        assert_eq!(
            Segment::new("+"),
            Err(SegmentError::BadStart { found: '+' })
        );
        assert_eq!(
            Segment::new("#"),
            Err(SegmentError::BadStart { found: '#' })
        );
        assert_eq!(
            Segment::new("a b"),
            Err(SegmentError::BadChar {
                found: ' ',
                index: 1
            })
        );
        assert_eq!(
            Segment::new("a/b"),
            Err(SegmentError::BadChar {
                found: '/',
                index: 1
            })
        );
        assert_eq!(
            Segment::new("a+"),
            Err(SegmentError::BadChar {
                found: '+',
                index: 1
            })
        );
        assert_eq!(
            Segment::new("a\n"),
            Err(SegmentError::BadChar {
                found: '\n',
                index: 1
            })
        );
        assert_eq!(
            Segment::new("a\0b"),
            Err(SegmentError::BadChar {
                found: '\0',
                index: 1
            })
        );
        assert_eq!(
            Segment::new("é"),
            Err(SegmentError::BadStart { found: 'é' })
        );
        assert_eq!(
            Segment::new("aé"),
            Err(SegmentError::BadChar {
                found: 'é',
                index: 1
            })
        );
    }

    #[test]
    fn length_limit_is_64() {
        assert!(Segment::new(&"a".repeat(64)).is_ok());
        assert_eq!(
            Segment::new(&"a".repeat(65)),
            Err(SegmentError::TooLong { len: 65 })
        );
    }

    #[test]
    fn reserved_names_only_apply_to_levels() {
        for name in RESERVED_LEVEL_NAMES {
            assert!(
                Segment::new(name).is_ok(),
                "{name} is fine as a point segment"
            );
            assert_eq!(
                Segment::new_level(name),
                Err(SegmentError::Reserved {
                    name: name.to_owned()
                })
            );
        }
        assert!(
            Segment::new_level("Data").is_ok(),
            "names are case sensitive"
        );
        assert!(Segment::new_level("dataset").is_ok());
    }

    proptest! {
        #[test]
        fn valid_segments_never_contain_topic_metacharacters(s in "\\PC{0,80}") {
            if let Ok(seg) = Segment::new(&s) {
                let t = seg.as_str();
                prop_assert!(!t.is_empty() && t.len() <= MAX_SEGMENT_LEN);
                prop_assert!(!t.contains(['/', '+', '#', ' ', '\0']));
                prop_assert!(!t.starts_with(['_', '$', '.', '-']));
                prop_assert!(t.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')));
            }
        }

        #[test]
        fn ascii_regex_matches_exactly(s in "[A-Za-z0-9][A-Za-z0-9._-]{0,63}") {
            prop_assert!(Segment::new(&s).is_ok());
        }
    }
}
