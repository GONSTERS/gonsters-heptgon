//! Tokens of AI agents (FR-A04): `<state_dir>/agents.json`, SHA-256 hashes only.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use heptgon_core::time::UtcTime;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use time::OffsetDateTime;

use crate::files;
use crate::limiter::Throttle;

const FILE: &str = "agents.json";
const LOCK_FILE: &str = "agents.lock";
const MAX_AGENTS: usize = 50;
const MAX_NAME: usize = 64;
/// Longest life of a token.
const MAX_DAYS: u32 = 365;
/// Life of a token when none is asked for.
pub const DEFAULT_DAYS: u32 = 90;
/// Hex digits of a token and of a hash.
const HEX_LEN: usize = 64;

/// What an agent may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// Reads.
    Read,
    /// Reads, and proposes changes that a person applies.
    Propose,
}

/// An agent as it may be shown: without token or hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Agent {
    /// The name, unique.
    pub name: String,
    /// What it may do.
    pub scope: Scope,
    /// When the token was made, RFC 3339.
    pub created: String,
    /// From when on the token is refused, RFC 3339.
    pub expires: String,
    /// Whether that time has come.
    pub expired: bool,
    /// The Engineer who made the token. It is refused once that user is gone or no Engineer,
    /// also if another account of the name is added.
    pub created_by: String,
    /// Which account of that name: `User::instance` at the time.
    #[serde(skip)]
    pub(crate) creator_instance: String,
}

/// Why an operation failed. Never contains a token or a hash.
#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    /// The name does not match the allowed pattern.
    #[error("an agent name has 1 to {MAX_NAME} characters of a-z, 0-9, `_` and `-`")]
    Name,
    /// The life of the token is out of range.
    #[error("a token lives 1 to {MAX_DAYS} days")]
    Days,
    /// An agent of this name is there already, perhaps expired.
    #[error("the agent exists already")]
    Exists,
    /// Expired agents count too, until they are revoked.
    #[error("there are {MAX_AGENTS} agents already")]
    Full,
    /// There is no agent of this name.
    #[error("there is no such agent")]
    Unknown,
    /// The file cannot be understood. It is left as it is.
    #[error("{} is damaged: {reason}", path.display())]
    Damaged {
        /// The agents file.
        path: PathBuf,
        /// What is wrong, without content of the file.
        reason: String,
    },
    /// A file operation failed, or the system has no random source.
    #[error("{}: {source}", path.display())]
    Io {
        /// The file.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Agents {
    agents: BTreeMap<String, Stored>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    scope: Scope,
    /// Seconds since 1970.
    created: i64,
    expires: i64,
    created_by: String,
    creator_instance: String,
    /// SHA-256 of the token, hex. A token has 256 random bits, so no salt or slow hash is needed.
    hash: String,
}

/// Whether the name is one that an agent may have.
#[must_use]
pub fn valid_name(name: &str) -> bool {
    (1..=MAX_NAME).contains(&name.len())
        && name
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

pub(crate) fn hex_sha256(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Takes the same time wherever the two differ.
fn same(a: &str, b: &str) -> bool {
    let pairs = a.bytes().zip(b.bytes());
    let differences = pairs.fold(0, |d, (a, b)| d | (a ^ b));
    a.len() == b.len() && std::hint::black_box(differences) == 0
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> AgentError {
    |source| AgentError::Io {
        path: path.to_owned(),
        source,
    }
}

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

fn rfc3339(seconds: i64) -> Option<String> {
    let time = UtcTime::from_unix_nanos(i128::from(seconds) * 1_000_000_000);
    time.ok().map(|t| t.to_rfc3339_millis())
}

fn shown(name: String, stored: &Stored) -> Option<Agent> {
    Some(Agent {
        name,
        scope: stored.scope,
        created: rfc3339(stored.created)?,
        expires: rfc3339(stored.expires)?,
        expired: now() >= stored.expires,
        created_by: stored.created_by.clone(),
        creator_instance: stored.creator_instance.clone(),
    })
}

/// The agents file. Every call reads it again, so a revoked token is refused on the next call.
#[derive(Debug, Clone)]
pub struct AgentStore {
    dir: PathBuf,
    /// For the message about a file that cannot be read: anybody can cause it.
    unreadable: Throttle,
}

impl AgentStore {
    /// The store in the state directory. A missing file is an empty store.
    #[must_use]
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
            unreadable: Throttle::default(),
        }
    }

    fn load(&self) -> Result<Agents, AgentError> {
        let path = self.dir.join(FILE);
        let text = match std::fs::read(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Agents::default()),
            Err(e) => return Err(io_error(&path)(e)),
        };
        let damaged = |reason: String| AgentError::Damaged {
            path: path.clone(),
            reason,
        };
        // The parser's message can quote the file, so only the position is reported.
        let agents: Agents = serde_json::from_slice(&text)
            .map_err(|e| damaged(format!("line {}, column {}", e.line(), e.column())))?;
        let valid = |(name, a): (&String, &Stored)| {
            valid_name(name)
                && a.hash.len() == HEX_LEN
                && rfc3339(a.created).is_some()
                && rfc3339(a.expires).is_some()
        };
        if !agents.agents.iter().all(valid) {
            return Err(damaged("an agent is not valid".into()));
        }
        Ok(agents)
    }

    /// Reads, changes and writes the file under the lock.
    fn change<T>(
        &self,
        change: impl FnOnce(&mut Agents) -> Result<T, AgentError>,
    ) -> Result<T, AgentError> {
        let lock_path = self.dir.join(LOCK_FILE);
        // Dropping the file releases the lock.
        let _lock = files::lock(&lock_path).map_err(io_error(&lock_path))?;
        let mut agents = self.load()?;
        let done = change(&mut agents)?;
        let path = self.dir.join(FILE);
        serde_json::to_vec_pretty(&agents)
            .map_err(io::Error::from)
            .and_then(|bytes| files::replace(&path, &bytes))
            .map_err(io_error(&path))?;
        Ok(done)
    }

    /// Makes an agent and its token. `instance` says which account `created_by` is; a token is
    /// refused when no user matches both. This is the only time the token can be seen.
    ///
    /// # Errors
    /// The name or the number of days is not allowed, the agent exists, there are too many, or
    /// the file cannot be written.
    pub fn create(
        &self,
        name: &str,
        scope: Scope,
        days: u32,
        created_by: &str,
        instance: &str,
    ) -> Result<(Agent, String), AgentError> {
        if !valid_name(name) {
            return Err(AgentError::Name);
        }
        if !(1..=MAX_DAYS).contains(&days) {
            return Err(AgentError::Days);
        }
        let token = heptgon_api::generate_token().map_err(io_error(&self.dir.join(FILE)))?;
        let created = now();
        let stored = Stored {
            scope,
            created,
            expires: created + i64::from(days) * 86_400,
            created_by: created_by.to_owned(),
            creator_instance: instance.to_owned(),
            hash: hex_sha256(&token),
        };
        let agent = shown(name.to_owned(), &stored).ok_or(AgentError::Days)?;
        self.change(|all| {
            if all.agents.contains_key(name) {
                return Err(AgentError::Exists);
            }
            if all.agents.len() >= MAX_AGENTS {
                return Err(AgentError::Full);
            }
            all.agents.insert(name.to_owned(), stored);
            Ok(())
        })?;
        Ok((agent, token))
    }

    /// All agents, sorted by name, the expired ones too.
    ///
    /// # Errors
    /// The file is damaged or unreadable.
    pub fn list(&self) -> Result<Vec<Agent>, AgentError> {
        let agents = self.load()?.agents.into_iter();
        Ok(agents.filter_map(|(name, a)| shown(name, &a)).collect())
    }

    /// Removes an agent, so that its token is refused from now on.
    ///
    /// # Errors
    /// There is no such agent, or the file cannot be written.
    pub fn revoke(&self, name: &str) -> Result<(), AgentError> {
        self.change(|all| match all.agents.remove(name) {
            Some(_) => Ok(()),
            None => Err(AgentError::Unknown),
        })
    }

    /// The agent that the token belongs to, unless it has expired. Nobody while the file cannot
    /// be read.
    #[must_use]
    pub fn find(&self, token: &str) -> Option<Agent> {
        if token.len() != HEX_LEN {
            return None;
        }
        let agents = self
            .load()
            .inspect_err(|e| {
                if self.unreadable.ready() {
                    tracing::error!("no agent is let in: {e}");
                }
            })
            .ok()?;
        let wanted = hex_sha256(token);
        let mut found = None;
        // All of them, so that the time does not tell which one it was.
        for (name, stored) in agents.agents {
            if same(&stored.hash, &wanted) {
                found = shown(name, &stored);
            }
        }
        found.filter(|agent| !agent.expired)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_is_equality() {
        assert!(same("ab", "ab"));
        for other in ["aa", "bb", "a", "abc", ""] {
            assert!(!same("ab", other), "{other}");
        }
    }
}
