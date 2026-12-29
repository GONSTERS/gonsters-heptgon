//! Local accounts (ADR-0032): `<state_dir>/users.json`, Argon2id hashes only.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use argon2::{
    ARGON2ID_IDENT, Argon2, Params, PasswordHash, PasswordHasher as _, PasswordVerifier as _,
    Version,
};
use serde::{Deserialize, Serialize};

use crate::files;

const FILE: &str = "users.json";
const LOCK_FILE: &str = "users.lock";
/// Stands in the audit trail for every name that is not a user's.
pub(crate) const UNKNOWN: &str = "unknown";
const MIN_PASSWORD_CHARS: usize = 12;
const MAX_PASSWORD_BYTES: usize = 1024;

/// Verified when there is no such user, so that the answer takes as long as for a wrong password.
const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$AAAAAAAAAAAAAAAAAAAAAA$\
                          AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

/// What a user may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Reads.
    Viewer,
    /// Also changes the gateway.
    Engineer,
}

impl Role {
    /// The name used in the users file and on the command line.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Engineer => "engineer",
        }
    }
}

/// Why a user operation failed. Never contains a password or a hash.
#[derive(Debug, thiserror::Error)]
pub enum UserError {
    /// The name does not match the allowed pattern.
    #[error("a user name has 1 to 32 characters of a-z, 0-9, `.`, `_` and `-`")]
    Name,
    /// The audit trail uses the name for attempts with a name that nobody has.
    #[error("the name `{UNKNOWN}` is reserved")]
    Reserved,
    /// The password is too short.
    #[error("a password has at least {MIN_PASSWORD_CHARS} characters")]
    TooShort,
    /// The password is too long.
    #[error("a password has at most {MAX_PASSWORD_BYTES} bytes")]
    TooLong,
    /// A user of this name is there already.
    #[error("user `{0}` already exists")]
    Exists(String),
    /// The current password is not right, or no longer the current one.
    #[error("the current password is not right")]
    WrongPassword,
    /// There is no user of this name.
    #[error("there is no user `{0}`")]
    Unknown(String),
    /// The users file cannot be understood. It is left as it is.
    #[error("{} is damaged: {reason}", path.display())]
    Damaged {
        /// The users file.
        path: PathBuf,
        /// What is wrong, without content of the file.
        reason: String,
    },
    /// A file operation failed.
    #[error("{}: {source}", path.display())]
    Io {
        /// The file or directory.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The change would leave nobody who can manage the gateway.
    #[error("the last engineer cannot be removed or made a viewer")]
    LastEngineer,
    /// A password could not be hashed.
    #[error("cannot hash the password: {0}")]
    Hash(String),
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Users {
    users: BTreeMap<String, User>,
}

impl Users {
    fn is_last_engineer(&self, name: &str) -> bool {
        let mut engineers = self.users.iter().filter(|(_, u)| u.role == Role::Engineer);
        engineers.next().is_some_and(|(first, _)| first == name) && engineers.next().is_none()
    }
}

/// The Argon2id hash of a password that is allowed, with a random salt.
fn hash(password: &str) -> Result<String, UserError> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(UserError::TooShort);
    }
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(UserError::TooLong);
    }
    let mut salt = [0; 16];
    getrandom::fill(&mut salt).map_err(|e| UserError::Hash(e.to_string()))?;
    Argon2::default()
        .hash_password_with_salt(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| UserError::Hash(e.to_string()))
}

/// A user as stored.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct User {
    /// What the user may do.
    pub role: Role,
    /// Has a random salt, so a user who is removed and added again has another one.
    pub(crate) hash: String,
}

impl User {
    /// Tells this account apart from a later one of the same name: a digest of the random salt,
    /// so nothing of the password is in it. A new password has a new salt, so it gives another
    /// one, as removing the user and adding them again does.
    #[must_use]
    pub fn instance(&self) -> String {
        // `load` has seen that the salt is there: the field before the hash.
        let salt = self.hash.rsplit('$').nth(1).unwrap_or_default();
        crate::agents::hex_sha256(salt)
    }
}

/// The users file. Every call reads it again, so changes by another process are seen.
#[derive(Debug, Clone)]
pub struct UserStore {
    dir: PathBuf,
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> UserError {
    |source| UserError::Io {
        path: path.to_owned(),
        source,
    }
}

fn valid_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'))
}

/// Checks that a name is allowed for a user.
///
/// # Errors
/// [`UserError::Name`] or [`UserError::Reserved`] if it is not.
pub fn check_name(name: &str) -> Result<(), UserError> {
    if name == UNKNOWN {
        Err(UserError::Reserved)
    } else if valid_name(name) {
        Ok(())
    } else {
        Err(UserError::Name)
    }
}

// Anything less would refuse every password without saying why.
fn complete_argon2id(hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|h| {
        h.algorithm == ARGON2ID_IDENT
            && h.version.is_none_or(|v| Version::try_from(v).is_ok())
            && Params::try_from(&h).is_ok()
            && h.salt.is_some()
            && h.hash.is_some()
    })
}

#[cfg(test)]
thread_local!(static HASH_RUNS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });

fn matches(password: &str, hash: &PasswordHash) -> bool {
    #[cfg(test)]
    HASH_RUNS.with(|n| n.set(n.get() + 1));
    Argon2::default()
        .verify_password(password.as_bytes(), hash)
        .is_ok()
}

impl UserStore {
    /// Opens the store in the state directory. A missing users file is an empty store.
    ///
    /// # Errors
    /// The directory does not exist, or the users file is damaged or unreadable.
    pub fn open(dir: &Path) -> Result<Self, UserError> {
        let meta = std::fs::metadata(dir).map_err(io_error(dir))?;
        if !meta.is_dir() {
            return Err(io_error(dir)(io::ErrorKind::NotADirectory.into()));
        }
        let store = Self {
            dir: dir.to_owned(),
        };
        store.load()?;
        Ok(store)
    }

    fn load(&self) -> Result<Users, UserError> {
        let path = self.dir.join(FILE);
        let text = match std::fs::read(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Users::default()),
            Err(e) => return Err(io_error(&path)(e)),
        };
        let damaged = |reason: String| UserError::Damaged {
            path: path.clone(),
            reason,
        };
        // The parser's message can quote the file, so only the position is reported.
        let users: Users = serde_json::from_slice(&text)
            .map_err(|e| damaged(format!("line {}, column {}", e.line(), e.column())))?;
        if users
            .users
            .iter()
            .any(|(name, u)| !valid_name(name) || !complete_argon2id(&u.hash))
        {
            return Err(damaged("a name or a password hash is not valid".into()));
        }
        Ok(users)
    }

    /// Reads, changes and writes the file under the lock.
    fn change(
        &self,
        change: impl FnOnce(&mut Users) -> Result<(), UserError>,
    ) -> Result<(), UserError> {
        let lock_path = self.dir.join(LOCK_FILE);
        // Dropping the file releases the lock.
        let _lock = files::lock(&lock_path).map_err(io_error(&lock_path))?;
        let mut users = self.load()?;
        change(&mut users)?;
        let path = self.dir.join(FILE);
        serde_json::to_vec_pretty(&users)
            .map_err(io::Error::from)
            .and_then(|bytes| files::replace(&path, &bytes))
            .map_err(io_error(&path))
    }

    /// Adds a user.
    ///
    /// # Errors
    /// The name or password is not allowed, the user exists, or the file cannot be written.
    pub fn add(&self, name: &str, role: Role, password: &str) -> Result<(), UserError> {
        check_name(name)?;
        let hash = hash(password)?;
        self.change(|users| {
            if users.users.contains_key(name) {
                return Err(UserError::Exists(name.to_owned()));
            }
            users.users.insert(name.to_owned(), User { role, hash });
            Ok(())
        })
    }

    /// Gives a user another password and returns the stored hash. Their sessions and the agent
    /// tokens they made end, because the salt changes.
    ///
    /// # Errors
    /// The password is not allowed, there is no such user, or the file cannot be written.
    pub fn set_password(&self, name: &str, password: &str) -> Result<String, UserError> {
        let hash = hash(password)?;
        self.change(|users| {
            let user = users.users.get_mut(name);
            let user = user.ok_or_else(|| UserError::Unknown(name.to_owned()))?;
            user.hash.clone_from(&hash);
            Ok(())
        })?;
        Ok(hash)
    }

    /// Changes a user's own password, which needs the current one. A password that was set by
    /// someone else after `current` was checked stays: the old one no longer changes anything.
    ///
    /// # Errors
    /// [`UserError::WrongPassword`], and as [`UserStore::set_password`].
    pub fn change_password(
        &self,
        name: &str,
        current: &str,
        new: &str,
    ) -> Result<String, UserError> {
        let checked = self
            .verify(name, current)?
            .ok_or(UserError::WrongPassword)?;
        let hash = hash(new)?;
        self.change(|users| {
            let user = users.users.get_mut(name);
            let user = user.ok_or_else(|| UserError::Unknown(name.to_owned()))?;
            if user.hash != checked.hash {
                return Err(UserError::WrongPassword);
            }
            user.hash.clone_from(&hash);
            Ok(())
        })?;
        Ok(hash)
    }

    /// Changes the role, the password or both of a user, or nothing at all.
    ///
    /// # Errors
    /// As [`UserStore::set_role`] and [`UserStore::set_password`].
    pub fn update(
        &self,
        name: &str,
        role: Option<Role>,
        password: Option<&str>,
    ) -> Result<(), UserError> {
        let hash = password.map(hash).transpose()?;
        self.change(|users| {
            if role.is_some_and(|r| r != Role::Engineer) && users.is_last_engineer(name) {
                return Err(UserError::LastEngineer);
            }
            let user = users.users.get_mut(name);
            let user = user.ok_or_else(|| UserError::Unknown(name.to_owned()))?;
            user.role = role.unwrap_or(user.role);
            if let Some(hash) = hash {
                user.hash = hash;
            }
            Ok(())
        })
    }

    /// Changes what a user may do.
    ///
    /// # Errors
    /// There is no such user, they are the last engineer, or the file cannot be written.
    pub fn set_role(&self, name: &str, role: Role) -> Result<(), UserError> {
        self.change(|users| {
            if role != Role::Engineer && users.is_last_engineer(name) {
                return Err(UserError::LastEngineer);
            }
            let user = users.users.get_mut(name);
            let user = user.ok_or_else(|| UserError::Unknown(name.to_owned()))?;
            user.role = role;
            Ok(())
        })
    }

    /// Removes a user.
    ///
    /// # Errors
    /// There is no such user, or the file cannot be written.
    pub fn remove(&self, name: &str) -> Result<(), UserError> {
        self.change(|users| match users.users.remove(name) {
            Some(_) => Ok(()),
            None => Err(UserError::Unknown(name.to_owned())),
        })
    }

    /// Removes a user, but not the last engineer: for the web pages, which cannot add one back.
    ///
    /// # Errors
    /// There is no such user, they are the last engineer, or the file cannot be written.
    pub fn remove_but_keep_an_engineer(&self, name: &str) -> Result<(), UserError> {
        self.change(|users| {
            if users.is_last_engineer(name) {
                return Err(UserError::LastEngineer);
            }
            let found = users.users.remove(name).map(|_| ());
            found.ok_or_else(|| UserError::Unknown(name.to_owned()))
        })
    }

    /// All users, sorted by name.
    ///
    /// # Errors
    /// The users file is damaged or unreadable.
    pub fn list(&self) -> Result<Vec<(String, Role)>, UserError> {
        let users = self.load()?.users;
        Ok(users.into_iter().map(|(n, u)| (n, u.role)).collect())
    }

    /// The Engineers, each with [`User::instance`].
    pub(crate) fn engineers(&self) -> Result<Vec<(String, String)>, UserError> {
        let users = self.load()?.users.into_iter();
        let engineers = users.filter(|(_, u)| u.role == Role::Engineer);
        Ok(engineers.map(|(n, u)| (n, u.instance())).collect())
    }

    /// The user if the password is right. Costs one hash run whether or not the user
    /// exists. It takes memory and time, so the caller limits how many run at once.
    ///
    /// # Errors
    /// The users file is damaged or unreadable.
    pub fn verify(&self, name: &str, password: &str) -> Result<Option<User>, UserError> {
        let mut users = self.load()?.users;
        if password.len() > MAX_PASSWORD_BYTES {
            return Ok(None);
        }
        let user = users.remove(name);
        let hash = PasswordHash::new(user.as_ref().map_or(DUMMY_HASH, |u| &u.hash))
            .map_err(|e| UserError::Hash(e.to_string()))?;
        let right = matches(password, &hash);
        Ok(user.filter(|_| right))
    }

    /// The user of this name as stored now.
    ///
    /// # Errors
    /// The users file is damaged or unreadable.
    pub fn get(&self, name: &str) -> Result<Option<User>, UserError> {
        Ok(self.load()?.users.remove(name))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn runs(f: impl FnOnce()) -> u32 {
        let before = HASH_RUNS.with(std::cell::Cell::get);
        f();
        HASH_RUNS.with(std::cell::Cell::get) - before
    }

    #[test]
    fn an_unknown_user_costs_one_hash_too() {
        let dir = tempfile::tempdir().unwrap();
        let store = UserStore::open(dir.path()).unwrap();
        store
            .add("ana", Role::Engineer, "correct horse battery")
            .unwrap();
        for (name, password, role) in [
            ("ana", "correct horse battery", Some(Role::Engineer)),
            ("ana", "wrong horse battery", None),
            ("bo", "correct horse battery", None),
            ("Not A Name", "correct horse battery", None),
            ("", "", None),
        ] {
            let n = runs(|| {
                let user = store.verify(name, password).unwrap();
                assert_eq!(user.map(|u| u.role), role);
            });
            assert_eq!(n, 1, "{name}");
        }
        // The dummy costs what a real hash costs.
        let dummy = PasswordHash::new(DUMMY_HASH).unwrap().to_string();
        assert!(dummy.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        assert_eq!(
            runs(|| assert!(store.verify("ana", &"x".repeat(1025)).unwrap().is_none())),
            0
        );
    }

    #[test]
    fn a_password_and_a_role_change_but_one_engineer_stays() {
        let dir = tempfile::tempdir().unwrap();
        let store = UserStore::open(dir.path()).unwrap();
        store
            .add("ana", Role::Engineer, "correct horse battery")
            .unwrap();
        let before = store.get("ana").unwrap().unwrap().instance();
        store.set_password("ana", "another long password").unwrap();
        assert!(
            store
                .verify("ana", "correct horse battery")
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .verify("ana", "another long password")
                .unwrap()
                .is_some()
        );
        assert_ne!(store.get("ana").unwrap().unwrap().instance(), before);
        assert!(matches!(
            store.set_password("ana", "short"),
            Err(UserError::TooShort)
        ));
        assert!(matches!(
            store.set_role("ana", Role::Viewer),
            Err(UserError::LastEngineer)
        ));
        assert!(matches!(
            store.remove_but_keep_an_engineer("ana"),
            Err(UserError::LastEngineer)
        ));
        store
            .add("bo", Role::Engineer, "correct horse battery")
            .unwrap();
        store.set_role("ana", Role::Viewer).unwrap();
        store.remove_but_keep_an_engineer("ana").unwrap();
        assert!(matches!(
            store.set_role("ana", Role::Viewer),
            Err(UserError::Unknown(_))
        ));
    }

    #[test]
    fn a_running_store_sees_changes_by_another_process() {
        let dir = tempfile::tempdir().unwrap();
        let service = UserStore::open(dir.path()).unwrap();
        let command = UserStore::open(dir.path()).unwrap();
        command
            .add("ana", Role::Viewer, "correct horse battery")
            .unwrap();
        let role = |name| service.get(name).unwrap().map(|u| u.role);
        assert_eq!(role("ana"), Some(Role::Viewer));
        command.remove("ana").unwrap();
        assert_eq!(role("ana"), None);
        let user = service.verify("ana", "correct horse battery").unwrap();
        assert!(user.is_none());
    }
}
