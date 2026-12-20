//! The few file operations the durable queue needs, behind a trait so tests can put a fault
//! injecting layer underneath (ADR-0009, ADR-0010).

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

/// File operations on one flat directory.
pub trait Storage {
    /// Names of the files in the directory.
    ///
    /// # Errors
    /// I/O errors from the directory read.
    fn list(&self) -> io::Result<Vec<String>>;
    /// Size of a file in bytes.
    ///
    /// # Errors
    /// I/O errors, including a missing file.
    fn len(&self, name: &str) -> io::Result<u64>;
    /// Read up to `buf.len()` bytes at `offset`; returns how many were read (0 at the end).
    ///
    /// # Errors
    /// I/O errors, including a missing file.
    fn read_at(&self, name: &str, offset: u64, buf: &mut [u8]) -> io::Result<usize>;
    /// Append to a file, creating it if needed. The data reaches the operating system before
    /// this returns, so it survives a process kill.
    ///
    /// # Errors
    /// I/O errors, for example a full disk. A failed append may leave a partial write.
    fn append(&mut self, name: &str, data: &[u8]) -> io::Result<()>;
    /// Flush a file's data to stable storage.
    ///
    /// # Errors
    /// I/O errors.
    fn sync(&mut self, name: &str) -> io::Result<()>;
    /// Flush the directory entries (creates, removes, renames) to stable storage.
    ///
    /// # Errors
    /// I/O errors.
    fn sync_dir(&mut self) -> io::Result<()>;
    /// Cut a file to `len` bytes.
    ///
    /// # Errors
    /// I/O errors.
    fn truncate(&mut self, name: &str, len: u64) -> io::Result<()>;
    /// Delete a file. A missing file is not an error.
    ///
    /// # Errors
    /// I/O errors other than "not found".
    fn remove(&mut self, name: &str) -> io::Result<()>;
    /// Replace a whole file atomically (write a temporary file, then rename).
    ///
    /// # Errors
    /// I/O errors.
    fn write_atomic(&mut self, name: &str, data: &[u8]) -> io::Result<()>;
    /// Read a whole small file; `None` if it does not exist.
    ///
    /// # Errors
    /// I/O errors other than "not found".
    fn read_all(&self, name: &str) -> io::Result<Option<Vec<u8>>>;
}

/// [`Storage`] on a real directory.
#[derive(Debug)]
pub struct FsStorage {
    dir: PathBuf,
    open: HashMap<String, File>,
    /// Holds an exclusive lock on the directory for as long as the storage lives, so a second
    /// process cannot open the same queue and corrupt it.
    _lock: File,
}

impl FsStorage {
    /// Use `dir`, creating it if needed.
    ///
    /// # Errors
    /// I/O errors from creating the directory, and `WouldBlock` when another process or another
    /// storage in this process already has the directory open.
    pub fn open(dir: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let lock = File::open(dir)?;
        lock.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => io::Error::new(
                io::ErrorKind::WouldBlock,
                format!(
                    "queue directory {} is in use by another instance",
                    dir.display()
                ),
            ),
            std::fs::TryLockError::Error(e) => e,
        })?;
        Ok(Self {
            dir: dir.to_path_buf(),
            open: HashMap::new(),
            _lock: lock,
        })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn handle(&mut self, name: &str) -> io::Result<&mut File> {
        if !self.open.contains_key(name) {
            let f = OpenOptions::new()
                .create(true)
                .append(true)
                .read(true)
                .open(self.path(name))?;
            self.open.insert(name.to_string(), f);
        }
        self.open
            .get_mut(name)
            .ok_or_else(|| io::Error::other("handle vanished"))
    }
}

impl Storage for FsStorage {
    fn list(&self) -> io::Result<Vec<String>> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(&self.dir)? {
            if let Ok(n) = e?.file_name().into_string() {
                out.push(n);
            }
        }
        Ok(out)
    }

    fn len(&self, name: &str) -> io::Result<u64> {
        Ok(std::fs::metadata(self.path(name))?.len())
    }

    fn read_at(&self, name: &str, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let f = File::open(self.path(name))?;
        let mut done = 0;
        while done < buf.len() {
            let n = f.read_at(&mut buf[done..], offset + done as u64)?;
            if n == 0 {
                break;
            }
            done += n;
        }
        Ok(done)
    }

    fn append(&mut self, name: &str, data: &[u8]) -> io::Result<()> {
        use std::io::Write;
        self.handle(name)?.write_all(data)
    }

    fn sync(&mut self, name: &str) -> io::Result<()> {
        self.handle(name)?.sync_data()
    }

    fn sync_dir(&mut self) -> io::Result<()> {
        File::open(&self.dir)?.sync_all()
    }

    fn truncate(&mut self, name: &str, len: u64) -> io::Result<()> {
        self.open.remove(name);
        OpenOptions::new()
            .write(true)
            .open(self.path(name))?
            .set_len(len)
    }

    fn remove(&mut self, name: &str) -> io::Result<()> {
        self.open.remove(name);
        match std::fs::remove_file(self.path(name)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    fn write_atomic(&mut self, name: &str, data: &[u8]) -> io::Result<()> {
        use std::io::Write;
        let tmp = self.path(&format!("{name}.tmp"));
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        std::fs::rename(&tmp, self.path(name))
    }

    fn read_all(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        match std::fs::read(self.path(name)) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
}
