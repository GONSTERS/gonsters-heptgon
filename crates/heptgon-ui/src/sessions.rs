//! Who is signed in. Kept in memory only, so a restart signs everybody out (ADR-0032).

use std::collections::HashMap;
use std::io;
use std::time::Duration;

use sha2::{Digest as _, Sha256};
use tokio::time::Instant;

use crate::users::Role;

const IDLE: Duration = Duration::from_secs(30 * 60);
const LONGEST: Duration = Duration::from_secs(12 * 60 * 60);
const MAX_PER_USER: usize = 20;

/// What a session rests on.
#[derive(Clone)]
pub(crate) enum Proof {
    /// The user's stored password hash at sign-in. Another one means another user or password.
    Local(String),
    /// The role the directory gave at sign-in, until the session ends (ADR-0051).
    Directory(Role),
}

#[derive(Clone)]
pub(crate) struct Session {
    pub(crate) user: String,
    pub(crate) proof: Proof,
    started: Instant,
    active: Instant,
}

/// The open sessions by the SHA-256 of their id. Looking up a digest tells an attacker nothing
/// about how much of a guessed id was right.
#[derive(Default)]
pub(crate) struct Sessions {
    by_id: HashMap<[u8; 32], Session>,
}

fn key(id: &[u8]) -> [u8; 32] {
    Sha256::digest(id).into()
}

impl Sessions {
    fn remove_ended(&mut self, now: Instant) {
        self.by_id
            .retain(|_, s| now < s.active + IDLE && now < s.started + LONGEST);
    }

    /// Starts a session and returns its id. The oldest one of the user goes if there are too many.
    pub(crate) fn start(&mut self, user: &str, proof: Proof, now: Instant) -> io::Result<String> {
        self.remove_ended(now);
        let id = heptgon_api::generate_token()?;
        let of_user = || self.by_id.iter().filter(|(_, s)| s.user == user);
        if of_user().count() >= MAX_PER_USER
            && let Some((&oldest, _)) = of_user().min_by_key(|(_, s)| s.started)
        {
            self.by_id.remove(&oldest);
        }
        let session = Session {
            user: user.to_owned(),
            proof,
            started: now,
            active: now,
        };
        self.by_id.insert(key(id.as_bytes()), session);
        Ok(id)
    }

    /// The open session with this id.
    pub(crate) fn find(&mut self, id: &[u8], now: Instant) -> Option<Session> {
        self.remove_ended(now);
        self.by_id.get(&key(id)).cloned()
    }

    /// The person did something, so the idle time starts again.
    pub(crate) fn touch(&mut self, id: &[u8], now: Instant) {
        if let Some(session) = self.by_id.get_mut(&key(id)) {
            session.active = now;
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.by_id.len()
    }

    /// The user of this session has a new password, and this session goes on with it.
    pub(crate) fn rehash(&mut self, id: &[u8], hash: &str) {
        if let Some(session) = self.by_id.get_mut(&key(id)) {
            session.proof = Proof::Local(hash.to_owned());
        }
    }

    pub(crate) fn end(&mut self, id: &[u8]) {
        self.by_id.remove(&key(id));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn proof() -> Proof {
        Proof::Local("h".into())
    }

    #[test]
    fn a_user_has_at_most_20_sessions_and_the_oldest_goes_first() {
        let mut sessions = Sessions::default();
        let start = Instant::now();
        let other = sessions.start("bo", proof(), start).unwrap();
        let mut ids = Vec::new();
        let mut now = start;
        for _ in 0..21 {
            now += Duration::from_secs(1);
            ids.push(sessions.start("ana", proof(), now).unwrap());
        }
        assert!(sessions.find(ids[0].as_bytes(), now).is_none());
        for id in ids[1..].iter().chain([&other]) {
            assert!(sessions.find(id.as_bytes(), now).is_some());
        }
        assert_eq!(sessions.by_id.len(), 21);
    }

    #[test]
    fn ended_sessions_are_removed_from_memory() {
        let mut sessions = Sessions::default();
        let now = Instant::now();
        for user in ["ana", "bo"] {
            sessions.start(user, proof(), now).unwrap();
        }
        assert!(sessions.find(b"another", now + IDLE).is_none());
        assert_eq!(sessions.by_id.len(), 0);
    }
}
