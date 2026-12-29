//! Changes that agents propose and an Engineer applies (FR-A02, FR-A03):
//! `<state_dir>/proposals.json`, what a change may not do (decision 5 of phase 6.3), and the
//! change of the text. Applying is [`crate::apply`]'s.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use heptgon_config::{Change, Item, items, secret_references};
use heptgon_core::time::UtcTime;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::files;
use crate::server::Unusable;

const FILE: &str = "proposals.json";
const MAX_OPEN_PER_AGENT: usize = 20;
const MAX_OPEN: usize = 100;
/// The newest of the applied and rejected ones that stay.
const KEEP_CLOSED: usize = 100;
/// Characters of a reason.
const MAX_REASON: usize = 1000;
/// Changes of one proposal.
pub(crate) const MAX_CHANGES: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum State {
    Open,
    Applied,
    Rejected,
}

/// `reason` and `change` are text of an agent: shown, never logged.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Proposal {
    pub(crate) id: u64,
    pub(crate) agent: String,
    pub(crate) reason: String,
    /// As the agent sent it; see [`change`].
    pub(crate) change: Value,
    /// Of the config file that the change was made for.
    pub(crate) base_sha256: String,
    pub(crate) created: String,
    pub(crate) state: State,
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    proposals: Vec<Proposal>,
}

/// The proposals file. Only this process writes it.
#[derive(Debug)]
pub(crate) struct ProposalStore {
    path: PathBuf,
    writing: Mutex<()>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum AddError {
    #[error("too many open proposals")]
    Full,
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl ProposalStore {
    pub(crate) fn new(state_dir: &Path) -> Self {
        Self {
            path: state_dir.join(FILE),
            writing: Mutex::default(),
        }
    }

    fn load(&self) -> io::Result<Stored> {
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Stored::default()),
            Err(e) => return Err(e),
        };
        // The parser's message can quote the file.
        serde_json::from_slice(&bytes).map_err(|e| {
            let at = format!("damaged at line {}, column {}", e.line(), e.column());
            io::Error::new(io::ErrorKind::InvalidData, at)
        })
    }

    fn save(&self, stored: &Stored) -> io::Result<()> {
        files::replace(&self.path, &serde_json::to_vec(stored)?)
    }

    /// Oldest first.
    pub(crate) fn list(&self) -> io::Result<Vec<Proposal>> {
        Ok(self.load()?.proposals)
    }

    pub(crate) fn get(&self, id: u64) -> io::Result<Option<Proposal>> {
        Ok(self.list()?.into_iter().find(|p| p.id == id))
    }

    pub(crate) fn add(
        &self,
        agent: &str,
        reason: String,
        change: Value,
        base_sha256: String,
    ) -> Result<u64, AddError> {
        let _one = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let mut stored = self.load()?;
        let open = |p: &&Proposal| p.state == State::Open;
        let all = stored.proposals.iter().filter(open);
        let mine = all.clone().filter(|p| p.agent == agent).count();
        if mine >= MAX_OPEN_PER_AGENT || all.count() >= MAX_OPEN {
            return Err(AddError::Full);
        }
        // Pruning takes the oldest, so an id is not used again.
        let id = stored.proposals.iter().map(|p| p.id).max().unwrap_or(0) + 1;
        stored.proposals.push(Proposal {
            id,
            agent: agent.to_owned(),
            reason,
            change,
            base_sha256,
            created: UtcTime::now().to_rfc3339_millis(),
            state: State::Open,
        });
        self.save(&stored)?;
        Ok(id)
    }

    pub(crate) fn close(&self, id: u64, state: State) -> io::Result<()> {
        let _one = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let mut stored = self.load()?;
        for proposal in stored.proposals.iter_mut().filter(|p| p.id == id) {
            proposal.state = state;
        }
        let closed = stored.proposals.iter().filter(|p| p.state != State::Open);
        let mut over = closed.count().saturating_sub(KEEP_CLOSED);
        stored.proposals.retain(|p| {
            let goes = over > 0 && p.state != State::Open;
            over -= usize::from(goes);
            !goes
        });
        self.save(&stored)
    }
}

/// Whether a text of an agent can be shown as it is: no control characters, and none of those
/// that reorder or hide what is around them.
pub(crate) fn plain(text: &str) -> bool {
    !text.chars().any(|c| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}'
                | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}'
                | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
    })
}

fn plain_value(value: &Value) -> bool {
    match value {
        Value::String(text) => plain(text),
        Value::Array(items) => items.iter().all(plain_value),
        Value::Object(fields) => fields.iter().all(|(k, v)| plain(k) && plain_value(v)),
        _ => true,
    }
}

pub(crate) fn valid_reason(reason: &str) -> bool {
    !reason.trim().is_empty() && reason.chars().count() <= MAX_REASON && plain(reason)
}

/// The changes of an agent: one, or a list of at most [`MAX_CHANGES`], with no field that a person
/// would not see.
pub(crate) fn changes(value: &Value) -> Option<Vec<Change>> {
    let one = |value: &Value| {
        let known = |k: &String| matches!(k.as_str(), "op" | "kind" | "id" | "value");
        let fields = value.as_object()?;
        if !fields.keys().all(known) || !plain_value(value) {
            return None;
        }
        Change::deserialize(value).ok()
    };
    match value {
        Value::Array(list) if (1..=MAX_CHANGES).contains(&list.len()) => {
            list.iter().map(one).collect()
        }
        Value::Array(_) => None,
        value => one(value).map(|change| vec![change]),
    }
}

/// The references of an entry. `None` if it cannot be known, which is refused.
fn references(item: &Item) -> Option<BTreeSet<String>> {
    // JSON is YAML.
    secret_references(&item.value.to_string()).ok()
}

/// Where the query of a URL starts, if it may hold a key: any but the one that heptgon reads
/// itself, `sslmode` of PostgreSQL.
pub(crate) fn query_with_key(text: &str) -> Option<usize> {
    let (at, _) = text.match_indices('?').next()?;
    let query = &text[at + 1..];
    let known = query
        .strip_prefix("sslmode=")
        .is_some_and(|mode| mode.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'));
    (text.contains("://") && !known && !query.is_empty()).then_some(at)
}

/// Whether a URL in the settings of an entry may hold a key.
fn has_key(value: &Value) -> bool {
    match value {
        Value::String(text) => query_with_key(text).is_some(),
        Value::Array(items) => items.iter().any(has_key),
        Value::Object(fields) => fields.values().any(has_key),
        _ => false,
    }
}

/// All but the points: where an entry connects, and as whom.
fn settings(item: &Item) -> Value {
    let mut value = item.value.clone();
    if let Value::Object(fields) = &mut value {
        fields.remove("points");
    }
    value
}

/// Decision 5: every entry of `new` that holds a secret was there with the same settings and no
/// fewer references, and unless it is a removal none that held one, or a key in a URL, is gone
/// or other.
fn keeps_secrets(old: &[Item], new: &[Item], removal: bool) -> bool {
    let same = |a: &Item, b: &Item| a.id == b.id && settings(a) == settings(b);
    let added_none = new.iter().all(|n| {
        references(n).is_some_and(|held| {
            held.is_empty()
                || old.iter().any(|o| {
                    same(o, n) && references(o).is_some_and(|before| held.is_subset(&before))
                })
        })
    });
    let kept = removal
        || old.iter().all(|o| {
            let bare = references(o).is_some_and(|held| held.is_empty()) && !has_key(&settings(o));
            bare || new.iter().any(|n| same(o, n))
        });
    added_none && kept
}

/// A change made to a text.
pub(crate) struct Edited {
    pub(crate) text: String,
    /// Whether an agent may make it.
    pub(crate) allowed: bool,
}

fn lists(text: &str) -> Result<(Vec<Item>, Vec<Item>), &'static str> {
    let (connections, sinks, _) = items(text).map_err(|_| "unparsable")?;
    Ok((connections, sinks))
}

/// `old` with `changes`, one after the other, or the code of why not. The secret rule holds for
/// every step, so that a list can do nothing that the same changes cannot do one by one.
pub(crate) fn edited(old: &str, changes: &[Change]) -> Result<Edited, &'static str> {
    let mut text = old.to_owned();
    let mut allowed = true;
    for change in changes {
        let next = heptgon_config::change(&text, change).map_err(|e| Unusable::edit(e).code)?;
        let (old_connections, old_sinks) = lists(&text)?;
        let (connections, sinks) = lists(&next)?;
        let removal = matches!(change, Change::Remove { .. });
        allowed &= keeps_secrets(&old_connections, &connections, removal)
            && keeps_secrets(&old_sinks, &sinks, removal);
        text = next;
    }
    Ok(Edited { text, allowed })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn characters_that_cannot_be_seen_are_not_plain() {
        for hidden in [
            '\u{34f}',
            '\u{61c}',
            '\u{115f}',
            '\u{180e}',
            '\u{3164}',
            '\u{fe0f}',
            '\u{ffa0}',
            '\u{e0041}',
        ] {
            assert!(!plain(&format!("a{hidden}b")), "{:x}", u32::from(hidden));
        }
        assert!(plain("Gerät 1 — 東京"));
    }

    #[test]
    fn the_oldest_closed_ones_go_and_ids_are_not_used_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProposalStore::new(dir.path());
        let add = || store.add("a", "r".into(), Value::Null, "s".into()).unwrap();
        let open = add();
        for _ in 0..KEEP_CLOSED + 5 {
            store.close(add(), State::Rejected).unwrap();
        }
        let all = store.list().unwrap();
        assert_eq!(all.len(), KEEP_CLOSED + 1);
        assert_eq!((all[0].id, all[1].id), (open, open + 6));
        assert_eq!(add(), open + KEEP_CLOSED as u64 + 6);
    }

    #[test]
    fn a_damaged_file_is_not_written_over() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), "{").unwrap();
        let store = ProposalStore::new(dir.path());
        assert!(store.add("a", "r".into(), Value::Null, "s".into()).is_err());
        assert_eq!(std::fs::read(dir.path().join(FILE)).unwrap(), b"{");
    }
}
