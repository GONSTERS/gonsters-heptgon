//! The config file and its earlier versions (FR-U05, FR-U09, ADR-0031).
//!
//! The only places written are `managed/` beside the config path (see [`crate::setup`]) and
//! `versions/` in the state directory. No text of a config is ever logged.

use std::fs::{self, File};
use std::io::{self, BufRead as _, BufReader, Read as _};
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use heptgon_config::MAX_CONFIG_BYTES;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::files;

/// How many versions stay.
const KEEP: usize = 50;

/// One recorded text of the config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    /// Grows with every version, also across restarts.
    pub id: u64,
    /// Seconds since 1970, UTC.
    pub ts: u64,
    /// Who wrote it. Empty for a text that was found on disk.
    pub user: String,
    /// What they said about it.
    pub note: String,
    /// SHA-256 of the text, lower case hex.
    pub sha256: String,
}

/// Why the store did not do it.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The file is not the one the new text started from.
    #[error("the config file has changed since it was read")]
    Changed,
    /// The config path is not the link that `setup` made.
    #[error("the config file is not managed by heptgon-ui; run `heptgon-ui setup`")]
    NotManaged,
    /// Over [`MAX_CONFIG_BYTES`].
    #[error("the config is larger than {MAX_CONFIG_BYTES} bytes")]
    TooLarge,
    /// A file operation failed.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// The config file of the daemon and the versions of it.
#[derive(Debug)]
pub struct Store {
    config: PathBuf,
    versions: PathBuf,
    writing: Mutex<()>,
}

impl Store {
    /// `config` is the path the daemon reads, `state_dir` the directory of this service.
    #[must_use]
    pub fn new(config: PathBuf, state_dir: &Path) -> Self {
        Self {
            config,
            versions: state_dir.join("versions"),
            writing: Mutex::new(()),
        }
    }

    /// The text the daemon reads and its SHA-256, also when it is not managed.
    ///
    /// # Errors
    /// The file cannot be read, is not UTF-8 or is too large.
    pub fn current(&self) -> Result<(String, String), StoreError> {
        // Not `File::open`: that waits for ever on a FIFO.
        let bytes = heptgon_config::read_small_file(&self.config).map_err(|e| match e.kind() {
            io::ErrorKind::FileTooLarge => StoreError::TooLarge,
            _ => StoreError::Io(e),
        })?;
        let text = String::from_utf8(bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "the config is not UTF-8"))?;
        let sha = sha256(&text);
        Ok((text, sha))
    }

    /// Whether the config path is the link that `setup` made. An editor may have replaced it.
    #[must_use]
    pub fn is_managed(&self) -> bool {
        self.managed_file()
            .is_some_and(|(_, target)| fs::read_link(&self.config).is_ok_and(|to| to == target))
    }

    /// Whether the link is there and nothing is at its target: an install with no config yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.is_managed()
            && self.managed_file().is_some_and(|(file, _)| {
                // A second link counts as something: it is not followed.
                fs::symlink_metadata(file).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            })
    }

    /// Writes the first config, never over anything that is there. The file gets its name only
    /// when it is complete: a path unit starts the daemon as soon as the name exists.
    ///
    /// # Errors
    /// See [`StoreError`]; `Io` of kind `AlreadyExists` if something is there.
    pub fn create(&self, text: &str) -> Result<(), StoreError> {
        if text.len() as u64 > MAX_CONFIG_BYTES {
            return Err(StoreError::TooLarge);
        }
        let _one = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.is_managed() {
            return Err(StoreError::NotManaged);
        }
        let (file, _) = self.managed_file().ok_or(StoreError::NotManaged)?;
        let temp = files::write_temp(&file, 0o640, text.as_bytes())?;
        // Not a rename: a link fails where something is.
        let linked = fs::hard_link(&temp, &file);
        let _ = fs::remove_file(&temp);
        linked?;
        // The file is in place, so this cannot turn it into a failure.
        if let Err(e) = files::sync_parent(&file) {
            tracing::warn!("{}: not synced: {e}", file.display());
        }
        Ok(())
    }

    /// The file behind the link, and what the link says.
    fn managed_file(&self) -> Option<(PathBuf, PathBuf)> {
        let target = Path::new("managed").join(self.config.file_name()?);
        Some((self.config.parent()?.join(&target), target))
    }

    /// The text to be replaced, if the link is there and the text is still `base_sha`.
    fn unchanged(&self, base_sha: &str) -> Result<String, StoreError> {
        if !self.is_managed() {
            return Err(StoreError::NotManaged);
        }
        let (text, sha) = self.current()?;
        if sha == base_sha {
            Ok(text)
        } else {
            Err(StoreError::Changed)
        }
    }

    /// Replaces the config with `text`, if the file still has `base_sha`. The text that goes is
    /// kept as a version first.
    ///
    /// # Errors
    /// See [`StoreError`]. The file is then as it was.
    pub fn write(
        &self,
        base_sha: &str,
        text: &str,
        user: &str,
        note: &str,
    ) -> Result<Version, StoreError> {
        if text.len() as u64 > MAX_CONFIG_BYTES {
            return Err(StoreError::TooLarge);
        }
        // It guards no data, so a panic elsewhere leaves nothing half done.
        let _one = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let old = self.unchanged(base_sha)?;
        let (file, _) = self.managed_file().ok_or(StoreError::NotManaged)?;

        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700).create(&self.versions)?;
        files::sync_parent(&self.versions)?;
        let mut ids = self.ids()?;
        let newest = ids.first().copied().unwrap_or(0);
        // The first write, or a hand edit: no version holds what is about to go.
        let held = self
            .load(newest)
            .is_ok_and(|v| v.is_some_and(|(v, _)| v.sha256 == base_sha));
        let mut id = newest;
        if !held {
            id += 1;
            self.record(id, &old, "", "found on disk")?;
            ids.insert(0, id);
        }

        // The daemon reads it through the group that the setgid directory gives; the unit's
        // umask would take that away.
        let temp = files::write_temp(&file, 0o640, text.as_bytes())?;
        id += 1;
        let done = self.record(id, text, user, note).and_then(|version| {
            // shortcut: an edit by hand between this check and the rename is lost; only a lock
            // that editors take could close that, so it is just kept this short.
            self.unchanged(base_sha)?;
            fs::rename(&temp, &file)?;
            Ok(version)
        });
        let version = match done {
            Ok(version) => version,
            Err(e) => {
                let _ = fs::remove_file(&temp);
                let _ = fs::remove_file(self.path(id));
                return Err(e);
            }
        };
        ids.insert(0, id);
        // The new file is in place, so neither of these can turn the write into a failure.
        if let Err(e) = files::sync_parent(&file) {
            tracing::warn!("{}: not synced: {e}", file.display());
        }
        for old in ids.iter().skip(KEEP) {
            let _ = fs::remove_file(self.path(*old));
        }
        Ok(version)
    }

    fn path(&self, id: u64) -> PathBuf {
        self.versions.join(format!("{id}.version"))
    }

    /// The ids that have a file, newest first. The next one is above all of them.
    // shortcut: an id is used again if somebody removes the newest file by hand; keep a counter
    // if anything outside this directory ever refers to an id.
    fn ids(&self) -> io::Result<Vec<u64>> {
        let entries = match fs::read_dir(&self.versions) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut ids = Vec::new();
        for entry in entries {
            let name = entry?.file_name();
            let id = name.to_str().and_then(|n| n.strip_suffix(".version"));
            ids.extend(id.and_then(|n| n.parse::<u64>().ok()));
        }
        ids.sort_unstable_by(|a, b| b.cmp(a));
        Ok(ids)
    }

    /// One file holds both, so they cannot drift apart: a line of JSON, then the text as it was.
    fn record(&self, id: u64, text: &str, user: &str, note: &str) -> Result<Version, StoreError> {
        let version = Version {
            id,
            ts: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            user: user.to_owned(),
            note: note.to_owned(),
            sha256: sha256(text),
        };
        let mut bytes = serde_json::to_vec(&version).map_err(io::Error::from)?;
        bytes.push(b'\n');
        bytes.extend_from_slice(text.as_bytes());
        files::replace(&self.path(id), &bytes)?;
        Ok(version)
    }

    /// The first line of a version file and the rest, unread.
    fn open(&self, id: u64) -> io::Result<Option<(Version, BufReader<File>)>> {
        let file = match File::open(self.path(id)) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut reader = BufReader::new(file);
        let mut head = Vec::new();
        reader.read_until(b'\n', &mut head)?;
        let version = serde_json::from_slice::<Version>(&head).ok();
        Ok(version.filter(|v| v.id == id).map(|v| (v, reader)))
    }

    /// A version with its text, if the file is whole.
    fn load(&self, id: u64) -> io::Result<Option<(Version, String)>> {
        let Some((version, mut reader)) = self.open(id)? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        let text = String::from_utf8(bytes).ok();
        Ok(text
            .filter(|t| sha256(t) == version.sha256)
            .map(|t| (version, t)))
    }

    /// The versions, newest first. A file that cannot be read as a version is left out.
    ///
    /// # Errors
    /// The directory cannot be listed.
    pub fn versions(&self) -> Result<Vec<Version>, StoreError> {
        // A write records its version before it replaces the file.
        let _one = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let ids = self.ids()?.into_iter();
        Ok(ids
            .filter_map(|id| self.open(id).ok().flatten().map(|(v, _)| v))
            .collect())
    }

    /// The text of a version. `None` if there is none or it is damaged.
    ///
    /// # Errors
    /// The file cannot be read.
    pub fn text(&self, id: u64) -> Result<Option<String>, StoreError> {
        let _one = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(self.load(id)?.map(|(_, text)| text))
    }
}

pub(crate) fn sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::fs::Permissions;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    use tempfile::TempDir;

    use super::*;

    const OLD: &str = "node:\r\n\tid: a\r\n";

    struct Env {
        dir: TempDir,
        store: Store,
        config: PathBuf,
        file: PathBuf,
    }

    /// The layout that `setup` leaves.
    fn env() -> Env {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("managed")).unwrap();
        fs::create_dir(dir.path().join("state")).unwrap();
        let config = dir.path().join("heptgon.yaml");
        let file = dir.path().join("managed/heptgon.yaml");
        fs::write(&file, OLD).unwrap();
        symlink("managed/heptgon.yaml", &config).unwrap();
        let store = Store::new(config.clone(), &dir.path().join("state"));
        Env {
            dir,
            store,
            config,
            file,
        }
    }

    impl Env {
        fn write(&self, text: &str) -> Result<Version, StoreError> {
            let (_, sha) = self.store.current()?;
            self.store.write(&sha, text, "ann", "why")
        }
        fn version(&self, id: u64) -> PathBuf {
            self.dir.path().join(format!("state/versions/{id}.version"))
        }
        fn ids(&self) -> Vec<u64> {
            self.store
                .versions()
                .unwrap()
                .iter()
                .map(|v| v.id)
                .collect()
        }
        fn text(&self, id: u64) -> Option<String> {
            self.store.text(id).unwrap()
        }
        fn names(&self, dir: &str) -> usize {
            fs::read_dir(self.dir.path().join(dir)).unwrap().count()
        }
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn the_text_is_written_byte_for_byte_and_the_old_one_is_kept() {
        let e = env();
        let (text, sha) = e.store.current().unwrap();
        assert_eq!(text, OLD);
        assert_eq!(sha.len(), 64);
        let new = "\u{feff}node:\r\n\tid: b # é\r\n\r\n";
        let v = e.store.write(&sha, new, "ann", "line\nbreak").unwrap();
        assert_eq!(fs::read(&e.config).unwrap(), new.as_bytes());
        assert_eq!(
            e.store.current().unwrap(),
            (new.to_owned(), v.sha256.clone())
        );
        assert!(fs::symlink_metadata(&e.config).unwrap().is_symlink());
        assert_eq!(mode(&e.file), 0o640);
        assert_eq!(e.names("managed"), 1);

        let all = e.store.versions().unwrap();
        assert_eq!(all[0], v);
        assert_eq!(
            (v.id, v.user.as_str(), v.note.as_str()),
            (2, "ann", "line\nbreak")
        );
        assert!(v.ts > 1_700_000_000);
        assert_eq!(
            (all[1].id, all[1].user.as_str(), &all[1].sha256),
            (1, "", &sha)
        );
        assert_eq!(e.text(1).unwrap(), OLD);
        assert_eq!(e.text(2).unwrap(), new);
        assert_eq!(e.text(3), None);
        assert_eq!(mode(&e.version(2)), 0o600);

        // The next write finds its old text held already.
        assert_eq!(e.write("c").unwrap().id, 3);
        assert_eq!(e.ids(), [3, 2, 1]);
    }

    #[test]
    fn a_hand_edit_that_no_version_holds_is_kept() {
        let e = env();
        e.write("one").unwrap();
        fs::write(&e.file, "by hand").unwrap();
        e.write("two").unwrap();
        assert_eq!(e.ids(), [4, 3, 2, 1]);
        assert_eq!(e.text(3).unwrap(), "by hand");
    }

    #[test]
    fn the_first_file_never_replaces() {
        let e = env();
        assert!(!e.store.is_empty());
        let refused = |e: &Env| match e.store.create("new") {
            Err(StoreError::Io(cause)) => cause.kind() == io::ErrorKind::AlreadyExists,
            _ => false,
        };
        assert!(refused(&e));
        assert_eq!(fs::read(&e.file).unwrap(), OLD.as_bytes());

        fs::remove_file(&e.file).unwrap();
        symlink("nowhere", &e.file).unwrap();
        assert!(!e.store.is_empty());
        assert!(refused(&e));
        assert_eq!(fs::read_link(&e.file).unwrap(), Path::new("nowhere"));
        assert_eq!(e.names("managed"), 1);

        fs::remove_file(&e.file).unwrap();
        assert!(e.store.is_empty());
        e.store.create("new").unwrap();
        assert_eq!(fs::read(&e.config).unwrap(), b"new");
        assert_eq!((mode(&e.file), e.names("managed")), (0o640, 1));

        fs::remove_file(&e.config).unwrap();
        fs::remove_file(&e.file).unwrap();
        assert!(!e.store.is_empty());
        let result = e.store.create("new");
        assert!(matches!(result, Err(StoreError::NotManaged)), "{result:?}");
    }

    #[test]
    fn a_stale_base_writes_nothing() {
        let e = env();
        let (_, sha) = e.store.current().unwrap();
        fs::write(&e.file, "by hand").unwrap();
        let result = e.store.write(&sha, "mine", "ann", "");
        assert!(matches!(result, Err(StoreError::Changed)), "{result:?}");
        assert_eq!(fs::read(&e.config).unwrap(), b"by hand");
        assert_eq!(e.ids(), [0_u64; 0]);
    }

    #[test]
    fn a_path_that_is_not_the_link_of_setup_is_not_written() {
        for plain in [true, false] {
            let e = env();
            let (_, sha) = e.store.current().unwrap();
            fs::remove_file(&e.config).unwrap();
            if plain {
                fs::write(&e.config, OLD).unwrap();
            } else {
                fs::write(e.dir.path().join("other"), OLD).unwrap();
                symlink("other", &e.config).unwrap();
            }
            // Still shown.
            assert_eq!(e.store.current().unwrap().0, OLD);
            let result = e.store.write(&sha, "mine", "ann", "");
            assert!(matches!(result, Err(StoreError::NotManaged)), "{result:?}");
            assert_eq!(fs::read(&e.config).unwrap(), OLD.as_bytes());
            assert_eq!(fs::read(&e.file).unwrap(), OLD.as_bytes());
            assert_eq!(e.ids(), [0_u64; 0]);
        }
    }

    #[test]
    fn a_text_over_the_limit_is_refused() {
        let e = env();
        let max = usize::try_from(MAX_CONFIG_BYTES).unwrap();
        let result = e.write(&"a".repeat(max + 1));
        assert!(matches!(result, Err(StoreError::TooLarge)), "{result:?}");
        assert_eq!(fs::read(&e.config).unwrap(), OLD.as_bytes());
        e.write(&"a".repeat(max)).unwrap();
        fs::write(&e.file, "a".repeat(max + 1)).unwrap();
        assert!(matches!(e.store.current(), Err(StoreError::TooLarge)));
    }

    #[test]
    fn a_failed_write_leaves_the_old_file_and_no_version_of_the_new_text() {
        // No new file can be made in `managed/`, as on a full disk; also when run as root.
        let e = env();
        let temp = format!("managed/.heptgon.yaml.{}.tmp", std::process::id());
        fs::create_dir(e.dir.path().join(temp)).unwrap();
        assert!(matches!(e.write("new"), Err(StoreError::Io(_))));
        assert_eq!(fs::read(&e.config).unwrap(), OLD.as_bytes());
        // Only the text that was to be replaced.
        assert_eq!(e.ids(), [1]);
        assert_eq!(e.text(1).unwrap(), OLD);

        // The old text cannot be kept, so it is not replaced.
        let e = env();
        fs::write(e.dir.path().join("state/versions"), "").unwrap();
        assert!(matches!(e.write("new"), Err(StoreError::Io(_))));
        assert_eq!(fs::read(&e.config).unwrap(), OLD.as_bytes());
        assert_eq!(e.names("managed"), 1);
    }

    #[test]
    fn the_newest_fifty_stay_and_ids_go_on_after_a_restart() {
        let e = env();
        for n in 1..50 {
            e.write(&format!("{n}")).unwrap();
        }
        assert_eq!(e.ids(), (1..=50).rev().collect::<Vec<_>>());
        e.write("50").unwrap();
        assert_eq!(e.ids(), (2..=51).rev().collect::<Vec<_>>());
        assert_eq!(e.text(1), None);
        assert_eq!(e.names("state/versions"), 50);

        let again = Store::new(e.config.clone(), &e.dir.path().join("state"));
        let (_, sha) = again.current().unwrap();
        assert_eq!(again.write(&sha, "51", "bo", "").unwrap().id, 52);
    }

    #[test]
    fn a_damaged_or_missing_version_stops_nothing() {
        let e = env();
        e.write("one").unwrap();
        e.write("two").unwrap();
        // Newest: the body no longer matches. Older: no header at all.
        let mut bytes = fs::read(e.version(3)).unwrap();
        bytes.pop();
        fs::write(e.version(3), bytes).unwrap();
        fs::write(e.version(2), b"\xff junk").unwrap();
        fs::set_permissions(e.version(1), Permissions::from_mode(0o600)).unwrap();
        assert_eq!(e.text(3), None);
        assert_eq!(e.text(2), None);
        assert_eq!(e.ids(), [3, 1]);
        // "two" is not held intact any more, so it is recorded again; no id is used twice.
        assert_eq!(e.write("three").unwrap().id, 5);
        assert_eq!(e.text(4).unwrap(), "two");

        fs::remove_file(e.version(5)).unwrap();
        e.write("four").unwrap();
        assert_eq!(e.ids(), [6, 5, 4, 3, 1]);
        assert_eq!(e.text(5).unwrap(), "three");
    }
}
