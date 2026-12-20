//! In-memory [`Storage`] that records every operation, and a model that turns a prefix of the
//! record into the files a restarted process would find after a crash (ADR-0010 section 6).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::rc::Rc;

use crate::Storage;

/// A mutating storage operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Op {
    Append { name: String, data: Vec<u8> },
    Sync { name: String },
    SyncDir,
    Truncate { name: String, len: u64 },
    Remove { name: String },
    WriteAtomic { name: String, data: Vec<u8> },
}

/// Something the test driver noted between storage operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Mark {
    AppendStart {
        id: u64,
        data: Vec<u8>,
    },
    AppendDone {
        id: u64,
    },
    AckStart {
        upto: u64,
    },
    AckDone {
        upto: u64,
    },
    /// Everything appended up to this id is durable after the call that just returned.
    Durable {
        upto: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Entry {
    Op(Op),
    Mark(Mark),
}

pub(crate) type Log = Rc<RefCell<Vec<Entry>>>;

/// The live, in-memory directory.
#[derive(Debug)]
pub(crate) struct SimStorage {
    files: BTreeMap<String, Vec<u8>>,
    pub(crate) log: Log,
}

impl SimStorage {
    pub(crate) fn new() -> Self {
        Self {
            files: BTreeMap::new(),
            log: Rc::default(),
        }
    }

    pub(crate) fn from_files(files: BTreeMap<String, Vec<u8>>) -> Self {
        Self {
            files,
            log: Rc::default(),
        }
    }

    fn rec(&self, op: Op) {
        self.log.borrow_mut().push(Entry::Op(op));
    }

    fn missing() -> io::Error {
        io::Error::new(io::ErrorKind::NotFound, "no such file")
    }
}

impl Storage for SimStorage {
    fn list(&self) -> io::Result<Vec<String>> {
        Ok(self.files.keys().cloned().collect())
    }
    fn len(&self, name: &str) -> io::Result<u64> {
        self.files
            .get(name)
            .map(|d| d.len() as u64)
            .ok_or_else(Self::missing)
    }
    fn read_at(&self, name: &str, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let d = self.files.get(name).ok_or_else(Self::missing)?;
        let off = usize::try_from(offset).unwrap_or(usize::MAX).min(d.len());
        let n = buf.len().min(d.len() - off);
        buf[..n].copy_from_slice(&d[off..off + n]);
        Ok(n)
    }
    fn append(&mut self, name: &str, data: &[u8]) -> io::Result<()> {
        self.rec(Op::Append {
            name: name.into(),
            data: data.to_vec(),
        });
        self.files
            .entry(name.into())
            .or_default()
            .extend_from_slice(data);
        Ok(())
    }
    fn sync(&mut self, name: &str) -> io::Result<()> {
        if !self.files.contains_key(name) {
            return Err(Self::missing());
        }
        self.rec(Op::Sync { name: name.into() });
        Ok(())
    }
    fn sync_dir(&mut self) -> io::Result<()> {
        self.rec(Op::SyncDir);
        Ok(())
    }
    fn truncate(&mut self, name: &str, len: u64) -> io::Result<()> {
        let d = self.files.get_mut(name).ok_or_else(Self::missing)?;
        self.log.borrow_mut().push(Entry::Op(Op::Truncate {
            name: name.into(),
            len,
        }));
        d.truncate(usize::try_from(len).unwrap_or(usize::MAX));
        Ok(())
    }
    fn remove(&mut self, name: &str) -> io::Result<()> {
        if self.files.remove(name).is_some() {
            self.rec(Op::Remove { name: name.into() });
        }
        Ok(())
    }
    fn write_atomic(&mut self, name: &str, data: &[u8]) -> io::Result<()> {
        self.rec(Op::WriteAtomic {
            name: name.into(),
            data: data.to_vec(),
        });
        self.files.insert(name.into(), data.to_vec());
        Ok(())
    }
    fn read_all(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        Ok(self.files.get(name).cloned())
    }
}

#[derive(Debug, Clone, Default)]
struct F {
    data: Vec<u8>,
    /// Prefix of `data` that has been synced.
    synced: usize,
    /// The directory entry has been synced.
    entry_durable: bool,
    /// Set while a rename-replace is not directory-synced: the content the name had before.
    atomic_old: Option<Option<Vec<u8>>>,
}

/// Which crash the files are produced for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Crash {
    /// The process was killed. The operating system keeps everything that was written.
    Kill,
    /// Power loss, pessimistic: only synced data and synced directory entries remain.
    PowerMin,
    /// Power loss: the unsynced tail of each file is cut in half, directory ops took effect.
    PowerTorn,
    /// Power loss: file data reached the disk but unsynced directory changes were lost.
    PowerDirLost,
}

impl Crash {
    pub(crate) const ALL: [Crash; 4] = [
        Crash::Kill,
        Crash::PowerMin,
        Crash::PowerTorn,
        Crash::PowerDirLost,
    ];
}

/// Replays operations and tracks what is durable.
#[derive(Debug, Default)]
pub(crate) struct Model {
    files: BTreeMap<String, F>,
    /// Removed since the last directory sync (the removal may be lost).
    removed: BTreeMap<String, F>,
}

impl Model {
    pub(crate) fn apply(&mut self, op: &Op) {
        match op {
            Op::Append { name, data } => {
                self.files
                    .entry(name.clone())
                    .or_default()
                    .data
                    .extend_from_slice(data);
            }
            Op::Sync { name } => {
                if let Some(f) = self.files.get_mut(name) {
                    f.synced = f.data.len();
                }
            }
            Op::SyncDir => {
                for f in self.files.values_mut() {
                    f.entry_durable = true;
                    f.atomic_old = None;
                }
                self.removed.clear();
            }
            Op::Truncate { name, len } => {
                if let Some(f) = self.files.get_mut(name) {
                    let l = usize::try_from(*len)
                        .unwrap_or(usize::MAX)
                        .min(f.data.len());
                    f.data.truncate(l);
                    f.synced = f.synced.min(l);
                }
            }
            Op::Remove { name } => {
                if let Some(f) = self.files.remove(name) {
                    self.removed.insert(name.clone(), f);
                }
            }
            Op::WriteAtomic { name, data } => {
                let old = self.files.get(name).map(|f| f.data[..f.synced].to_vec());
                let entry_durable = self.files.get(name).is_some_and(|f| f.entry_durable);
                self.files.insert(
                    name.clone(),
                    F {
                        data: data.clone(),
                        synced: 0,
                        entry_durable,
                        atomic_old: Some(old),
                    },
                );
            }
        }
    }

    /// The files a restarted process finds.
    pub(crate) fn after(&self, crash: Crash) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        match crash {
            Crash::Kill => {
                for (n, f) in &self.files {
                    out.insert(n.clone(), f.data.clone());
                }
            }
            Crash::PowerMin => {
                for (n, f) in &self.files {
                    if f.entry_durable {
                        out.insert(n.clone(), f.data[..f.synced].to_vec());
                    } else if let Some(Some(old)) = &f.atomic_old {
                        out.insert(n.clone(), old.clone());
                    }
                }
                for (n, f) in &self.removed {
                    out.insert(n.clone(), f.data[..f.synced].to_vec());
                }
            }
            Crash::PowerTorn => {
                for (n, f) in &self.files {
                    let keep = f.synced + (f.data.len() - f.synced) / 2;
                    out.insert(n.clone(), f.data[..keep].to_vec());
                }
            }
            Crash::PowerDirLost => {
                for (n, f) in &self.files {
                    if f.entry_durable {
                        out.insert(n.clone(), f.data.clone());
                    } else if let Some(Some(old)) = &f.atomic_old {
                        out.insert(n.clone(), old.clone());
                    }
                }
                for (n, f) in &self.removed {
                    out.insert(n.clone(), f.data.clone());
                }
            }
        }
        out
    }
}
