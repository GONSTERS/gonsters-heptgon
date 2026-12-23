//! Files that the commands create. An administrator often runs them as root, while the service
//! runs as the owner of the state directory and must be able to read them.

use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Write as _};
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _, fchown, lchown,
};
use std::path::{Path, PathBuf};

/// Owner and group of the state directory.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Owner {
    uid: u32,
    gid: u32,
}

impl Owner {
    pub(crate) fn of(state_dir: &Path) -> io::Result<Self> {
        let m = fs::metadata(state_dir)?;
        if !m.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        Ok(Self {
            uid: m.uid(),
            gid: m.gid(),
        })
    }

    // A new file that belongs to uid 0 means this process is root.
    fn give(self, file: &File) -> io::Result<()> {
        if file.metadata()?.uid() == 0 {
            fchown(file, Some(self.uid), Some(self.gid))?;
        }
        Ok(())
    }

    /// Creates the missing directories of `dir`.
    pub(crate) fn create_dir(self, dir: &Path) -> io::Result<()> {
        if dir.is_dir() {
            return Ok(());
        }
        if let Some(parent) = dir.parent() {
            self.create_dir(parent)?;
        }
        match DirBuilder::new().mode(0o750).create(dir) {
            // `lchown`: the service user must not be able to redirect this with a link.
            Ok(()) if fs::symlink_metadata(dir)?.uid() == 0 => {
                lchown(dir, Some(self.uid), Some(self.gid))
            }
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(e),
            _ => Ok(()),
        }
    }

    /// Writes a new temporary file next to `path`, synced, with exactly `mode`.
    pub(crate) fn write_temp(self, path: &Path, mode: u32, bytes: &[u8]) -> io::Result<PathBuf> {
        let mut name = std::ffi::OsString::from(".");
        name.push(path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
        name.push(format!(".{}.tmp", std::process::id()));
        let temp = path.with_file_name(name);
        // Left over from a crash.
        let _ = fs::remove_file(&temp);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temp)?;
        let written = file
            .set_permissions(Permissions::from_mode(mode))
            .and_then(|()| self.give(&file))
            .and_then(|()| file.write_all(bytes))
            .and_then(|()| file.sync_all());
        if let Err(e) = written {
            let _ = fs::remove_file(&temp);
            return Err(e);
        }
        Ok(temp)
    }

    /// Atomically replaces `path` with a file of mode `0600`.
    pub(crate) fn replace(self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let temp = self.write_temp(path, 0o600, bytes)?;
        if let Err(e) = fs::rename(&temp, path) {
            let _ = fs::remove_file(&temp);
            return Err(e);
        }
        sync_parent(path)
    }

    /// Opens the lock file and waits for the lock. Dropping the file releases it.
    pub(crate) fn lock(self, path: &Path) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.write(true).mode(0o600);
        let file = match options.clone().create_new(true).open(path) {
            Ok(file) => {
                self.give(&file)?;
                file
            }
            // Never change the owner of a file that was already there: it may be a link.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => options.open(path)?,
            Err(e) => return Err(e),
        };
        file.lock()?;
        Ok(file)
    }
}

/// Makes a rename or a new name in the directory of `path` durable.
pub(crate) fn sync_parent(path: &Path) -> io::Result<()> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    File::open(parent)?.sync_all()
}
