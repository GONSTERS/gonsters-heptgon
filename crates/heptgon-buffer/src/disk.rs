//! Durable queue: segmented append-only log (ADR-0009, ADR-0010).
//!
//! Layout of the directory:
//! - `seg-{first_id:020}.log`: frames `len u32 | crc32 u32 | id u64 | ts i64 | data`, all
//!   big-endian, `len` counting everything after the checksum, `crc32` over those bytes.
//! - `cursor`: `head_id u64 | crc32 u32`, the first unacked id. Replaced atomically. A missing
//!   or older cursor only causes duplicates, never loss.

use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::storage::{FsStorage, Storage};
use crate::{
    AppendOutcome, DropReason, Overflow, Queue, QueueConfig, QueueError, Record, Stats, record_cost,
};

const CURSOR: &str = "cursor";
const FRAME_FIXED: u64 = 24; // 4 len + 4 crc + 8 id + 8 ts
const MAX_BODY: u32 = 1 << 26;
const CHUNK: usize = 64 * 1024;
const CURSOR_DEBOUNCE: Duration = Duration::from_millis(100);

/// When the queue forces data to stable storage (FR-R05, ADR-0010 section 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fsync {
    /// After every append.
    Always,
    /// At most this long after an append (checked on append and by `sync`).
    Interval(Duration),
    /// Never by itself. The operating system decides. An explicit `sync` still flushes.
    Never,
}

/// Engine settings that are not limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskOptions {
    /// A segment is closed when the next record would take it past this size.
    pub segment_bytes: u64,
    /// Durability policy.
    pub fsync: Fsync,
}

impl Default for DiskOptions {
    fn default() -> Self {
        Self {
            segment_bytes: 16 * 1024 * 1024,
            fsync: Fsync::Interval(Duration::from_secs(1)),
        }
    }
}

#[derive(Debug, Clone)]
struct Seg {
    first_id: u64,
    name: String,
    bytes: u64,
}

#[derive(Debug, Clone, Copy)]
struct Pos {
    seg: usize,
    off: u64,
}

struct Frame {
    id: u64,
    ts_ms: i64,
    data: Vec<u8>,
    size: u64,
}

struct Found {
    frame: Frame,
    start: Pos,
    after: Pos,
}

enum Read {
    Ok(Frame),
    Bad,
}

struct Cache {
    name: String,
    base: u64,
    buf: Vec<u8>,
}

/// Where the last `read` stopped, so the next one does not rescan.
#[derive(Clone)]
struct Hint {
    id: u64,
    seg_first_id: u64,
    off: u64,
}

fn seg_name(first_id: u64) -> String {
    format!("seg-{first_id:020}.log")
}

fn parse_seg(name: &str) -> Option<u64> {
    name.strip_prefix("seg-")?
        .strip_suffix(".log")?
        .parse()
        .ok()
}

fn encode(id: u64, ts_ms: i64, data: &[u8]) -> Vec<u8> {
    let len = 16 + data.len();
    let mut body = Vec::with_capacity(len);
    body.extend_from_slice(&id.to_be_bytes());
    body.extend_from_slice(&ts_ms.to_be_bytes());
    body.extend_from_slice(data);
    let mut out = Vec::with_capacity(8 + len);
    out.extend_from_slice(&u32::try_from(len).unwrap_or(u32::MAX).to_be_bytes());
    out.extend_from_slice(&crc32fast::hash(&body).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

fn be64(b: &[u8]) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[..8]);
    u64::from_be_bytes(a)
}

fn be32(b: &[u8]) -> u32 {
    let mut a = [0u8; 4];
    a.copy_from_slice(&b[..4]);
    u32::from_be_bytes(a)
}

/// The durable queue.
pub struct DiskQueue<S: Storage> {
    st: S,
    config: QueueConfig,
    opts: DiskOptions,
    segs: Vec<Seg>,
    head_id: u64,
    /// Byte offset of the head inside `segs[0]`.
    head_off: u64,
    next_id: u64,
    oldest_ts: Option<i64>,
    dropped: [u64; 5],
    corrupt: u64,
    degraded: bool,
    /// A sync or a cursor write failed (disk full, I/O error). Cleared by the next success.
    sync_degraded: bool,
    /// Segments written since they were last synced.
    dirty_segs: std::collections::BTreeSet<String>,
    /// Directory entries changed since the directory was last synced.
    dir_dirty: bool,
    last_sync: Instant,
    cursor_dirty: bool,
    cursor_at: Instant,
    cache: Option<Cache>,
    hint: Option<Hint>,
    /// Segment files that are out of the queue and still to be deleted.
    pending_rm: Vec<String>,
    /// Segments (by first id) whose damage was already counted.
    damaged: std::collections::BTreeSet<u64>,
}

impl DiskQueue<FsStorage> {
    /// Open or create the queue in `dir`.
    ///
    /// # Errors
    /// I/O errors from the directory or from recovery.
    pub fn open_dir(
        dir: &Path,
        config: QueueConfig,
        opts: DiskOptions,
    ) -> Result<Self, QueueError> {
        Self::open(FsStorage::open(dir)?, config, opts)
    }
}

impl<S: Storage> DiskQueue<S> {
    /// Open or recover the queue on `storage`: drop a torn tail of the last segment, read the
    /// cursor, find the head.
    ///
    /// # Errors
    /// I/O errors from the storage. Damaged data is not an error: it is skipped and counted.
    pub fn open(mut st: S, config: QueueConfig, opts: DiskOptions) -> Result<Self, QueueError> {
        let mut firsts: Vec<u64> = Vec::new();
        for name in st.list()? {
            if let Some(id) = parse_seg(&name) {
                firsts.push(id);
            } else if name.ends_with(".tmp") {
                st.remove(&name)?;
            }
        }
        firsts.sort_unstable();
        let mut segs = Vec::new();
        for first_id in firsts {
            let name = seg_name(first_id);
            let bytes = st.len(&name)?;
            segs.push(Seg {
                first_id,
                name,
                bytes,
            });
        }
        let cursor = st.read_all(CURSOR)?.and_then(|b| {
            (b.len() == 12 && crc32fast::hash(&b[..8]) == be32(&b[8..])).then(|| be64(&b))
        });
        let now = Instant::now();
        let mut q = Self {
            st,
            config,
            opts,
            segs,
            head_id: 0,
            head_off: 0,
            next_id: 1,
            oldest_ts: None,
            dropped: [0; 5],
            corrupt: 0,
            degraded: false,
            sync_degraded: false,
            dirty_segs: std::collections::BTreeSet::new(),
            dir_dirty: false,
            last_sync: now,
            cursor_dirty: false,
            cursor_at: now,
            cache: None,
            hint: None,
            pending_rm: Vec::new(),
            damaged: std::collections::BTreeSet::new(),
        };
        q.recover_tail()?;
        if q.segs.is_empty() {
            q.next_id = cursor.unwrap_or(1).max(1);
            q.head_id = q.next_id;
        } else {
            let first = q.segs[0].first_id;
            q.head_id = cursor.unwrap_or(first).max(first);
            if q.head_id > q.next_id {
                // The cursor is ahead of the data (unsynced tail lost): those records were
                // delivered. Continue the ids from the cursor.
                q.next_id = q.head_id;
            }
            q.locate_head()?;
        }
        q.gc()?;
        q.refresh_oldest()?;
        Ok(q)
    }

    /// Validate the open (last) segment, cut a torn tail and set `next_id`.
    fn recover_tail(&mut self) -> Result<(), QueueError> {
        let Some(last) = self.segs.last().cloned() else {
            return Ok(());
        };
        let idx = self.segs.len() - 1;
        let mut off = 0;
        let mut next = last.first_id;
        while off < last.bytes {
            match self.read_frame(idx, off)? {
                Read::Ok(f) => {
                    off += f.size;
                    next = f.id + 1;
                }
                Read::Bad => break,
            }
        }
        if off < last.bytes {
            self.st.truncate(&last.name, off)?;
            self.cache = None;
            self.segs[idx].bytes = off;
        }
        self.next_id = next;
        Ok(())
    }

    /// Put the head position at the first frame with `id >= head_id`.
    fn locate_head(&mut self) -> Result<(), QueueError> {
        // Start in the last segment that begins at or before head_id.
        let start = self
            .segs
            .iter()
            .rposition(|s| s.first_id <= self.head_id)
            .unwrap_or(0);
        let gone: Vec<Seg> = self.segs.drain(..start).collect();
        self.pending_rm.extend(gone.into_iter().map(|s| s.name));
        self.head_off = 0;
        self.advance_head_to(self.head_id)
    }

    fn fetch(&mut self, name: &str, off: u64, n: usize) -> io::Result<Option<Vec<u8>>> {
        if let Some(c) = &self.cache
            && c.name == name
            && off >= c.base
            && off + n as u64 <= c.base + c.buf.len() as u64
        {
            let s = usize::try_from(off - c.base).unwrap_or(0);
            return Ok(Some(c.buf[s..s + n].to_vec()));
        }
        let mut buf = vec![0u8; n.max(CHUNK)];
        let got = self.st.read_at(name, off, &mut buf)?;
        buf.truncate(got);
        let out = (got >= n).then(|| buf[..n].to_vec());
        self.cache = Some(Cache {
            name: name.to_string(),
            base: off,
            buf,
        });
        Ok(out)
    }

    fn read_frame(&mut self, seg: usize, off: u64) -> io::Result<Read> {
        let (name, bytes) = {
            let s = &self.segs[seg];
            (s.name.clone(), s.bytes)
        };
        let remaining = bytes - off;
        if remaining < FRAME_FIXED {
            return Ok(Read::Bad);
        }
        let Some(h) = self.fetch(&name, off, 8)? else {
            return Ok(Read::Bad);
        };
        let len = be32(&h);
        if !(16..=MAX_BODY).contains(&len) || 8 + u64::from(len) > remaining {
            return Ok(Read::Bad);
        }
        let size = 8 + u64::from(len);
        let Some(all) = self.fetch(&name, off, usize::try_from(size).unwrap_or(usize::MAX))? else {
            return Ok(Read::Bad);
        };
        let body = &all[8..];
        if crc32fast::hash(body) != be32(&h[4..]) {
            return Ok(Read::Bad);
        }
        Ok(Read::Ok(Frame {
            id: be64(body),
            ts_ms: i64::from_be_bytes(body[8..16].try_into().unwrap_or([0; 8])),
            data: body[16..].to_vec(),
            size,
        }))
    }

    /// The next readable frame at or after `pos`. A damaged frame costs the rest of its segment.
    fn next_frame(&mut self, mut pos: Pos) -> io::Result<Option<Found>> {
        loop {
            if pos.seg >= self.segs.len() {
                return Ok(None);
            }
            if pos.off >= self.segs[pos.seg].bytes {
                pos = Pos {
                    seg: pos.seg + 1,
                    off: 0,
                };
                continue;
            }
            match self.read_frame(pos.seg, pos.off)? {
                Read::Ok(frame) => {
                    let after = Pos {
                        seg: pos.seg,
                        off: pos.off + frame.size,
                    };
                    return Ok(Some(Found {
                        frame,
                        start: pos,
                        after,
                    }));
                }
                Read::Bad => {
                    if self.damaged.insert(self.segs[pos.seg].first_id) {
                        self.corrupt += 1;
                    }
                    pos = Pos {
                        seg: pos.seg + 1,
                        off: 0,
                    };
                }
            }
        }
    }

    fn head_pos(&self) -> Pos {
        Pos {
            seg: 0,
            off: self.head_off,
        }
    }

    /// Move the head to the first frame with `id >= target` (or the end of the data).
    fn advance_head_to(&mut self, target: u64) -> Result<(), QueueError> {
        let mut pos = self.head_pos();
        loop {
            match self.next_frame(pos)? {
                Some(f) if f.frame.id < target => pos = f.after,
                Some(f) => {
                    pos = f.start;
                    break;
                }
                None => {
                    pos = self.end_pos();
                    break;
                }
            }
        }
        self.set_head(pos);
        self.head_id = self.head_id.max(target);
        Ok(())
    }

    fn end_pos(&self) -> Pos {
        match self.segs.last() {
            Some(s) => Pos {
                seg: self.segs.len() - 1,
                off: s.bytes,
            },
            None => Pos { seg: 0, off: 0 },
        }
    }

    /// Store a head position. Segments before it are removed by `gc`.
    fn set_head(&mut self, mut pos: Pos) {
        // A head at the end of a segment belongs to the start of the next one.
        while pos.seg + 1 < self.segs.len() && pos.off >= self.segs[pos.seg].bytes {
            pos = Pos {
                seg: pos.seg + 1,
                off: 0,
            };
        }
        if pos.seg > 0 {
            let n = pos.seg.min(self.segs.len());
            let gone: Vec<Seg> = self.segs.drain(..n).collect();
            self.pending_rm.extend(gone.into_iter().map(|s| s.name));
            self.cache = None;
        }
        self.head_off = pos.off;
    }

    /// Delete segments that lie entirely before the head. Files are removed here.
    fn gc(&mut self) -> Result<(), QueueError> {
        let mut removed = false;
        let mut names = std::mem::take(&mut self.pending_rm).into_iter();
        while let Some(name) = names.next() {
            if let Err(e) = self.st.remove(&name) {
                // Keep what is left: the files are removed on a later attempt, none leaks.
                self.pending_rm.push(name);
                self.pending_rm.extend(names);
                return Err(e.into());
            }
            removed = true;
        }
        // The whole queue is consumed: drop the last segment too. After that the next id lives
        // only in the cursor, so write the cursor first (ids must not be reused after a crash).
        if self.head_id >= self.next_id {
            if !self.segs.is_empty() && self.persist_cursor().is_err() {
                // A full disk has no room for the cursor, yet the space of the consumed
                // segment must come back or the queue could never recover. The queue is empty,
                // so a crash before the cursor is written can only reuse ids that no record
                // carries. The cursor stays dirty; the next sync writes it.
                self.cursor_dirty = true;
                self.sync_degraded = true;
            }
            if let Some(s) = self.segs.pop() {
                self.st.remove(&s.name)?;
                self.cache = None;
                removed = true;
            }
            self.head_off = 0;
        }
        if removed {
            self.hint = None;
            if self.opts.fsync == Fsync::Never {
                self.dir_dirty = true;
            } else {
                self.st.sync_dir()?;
                self.dir_dirty = false;
            }
        }
        Ok(())
    }

    fn refresh_oldest(&mut self) -> Result<(), QueueError> {
        let pos = self.head_pos();
        self.oldest_ts = self.next_frame(pos)?.map(|f| f.frame.ts_ms);
        Ok(())
    }

    fn bytes(&self) -> u64 {
        self.segs.iter().map(|s| s.bytes).sum::<u64>() - self.head_off
    }

    fn mark_cursor(&mut self) {
        self.cursor_dirty = true;
    }

    /// Makes everything appended so far, and the directory entries that name it, durable. What
    /// could not be synced stays marked dirty for the next attempt.
    fn sync_inner(&mut self) -> Result<(), QueueError> {
        let live: Vec<String> = self.segs.iter().map(|s| s.name.clone()).collect();
        let mut names = std::mem::take(&mut self.dirty_segs).into_iter();
        while let Some(name) = names.next() {
            if live.contains(&name)
                && let Err(e) = self.st.sync(&name)
            {
                self.dirty_segs.insert(name);
                self.dirty_segs.extend(names);
                return Err(e.into());
            }
        }
        if self.dir_dirty {
            self.st.sync_dir()?;
            self.dir_dirty = false;
        }
        self.last_sync = Instant::now();
        if self.cursor_dirty {
            self.persist_cursor()?;
        }
        Ok(())
    }

    fn persist_cursor(&mut self) -> Result<(), QueueError> {
        let mut b = self.head_id.to_be_bytes().to_vec();
        b.extend_from_slice(&crc32fast::hash(&b).to_be_bytes());
        self.st.write_atomic(CURSOR, &b)?;
        self.cursor_dirty = false;
        self.cursor_at = Instant::now();
        Ok(())
    }

    fn count(&mut self, r: DropReason) {
        self.dropped[r.index()] += 1;
    }

    /// Drop the oldest record. Returns false when the queue is empty.
    fn drop_front(&mut self, reason: DropReason) -> Result<bool, QueueError> {
        let pos = self.head_pos();
        let Some(f) = self.next_frame(pos)? else {
            return Ok(false);
        };
        self.head_id = f.frame.id + 1;
        self.set_head(f.after);
        self.count(reason);
        self.mark_cursor();
        Ok(true)
    }

    fn write_frame(&mut self, ts_ms: i64, data: &[u8]) -> io::Result<u64> {
        let cost = record_cost(data.len());
        let roll = match self.segs.last() {
            None => true,
            Some(s) => s.bytes > 0 && s.bytes + cost > self.opts.segment_bytes,
        };
        if roll {
            if let Some(prev) = self.segs.last()
                && self.opts.fsync != Fsync::Never
            {
                let name = prev.name.clone();
                self.st.sync(&name)?;
                self.dirty_segs.remove(&name);
            }
            if self.segs.is_empty() {
                self.head_off = 0;
            }
            self.segs.push(Seg {
                first_id: self.next_id,
                name: seg_name(self.next_id),
                bytes: 0,
            });
        }
        let idx = self.segs.len() - 1;
        let name = self.segs[idx].name.clone();
        let old = self.segs[idx].bytes;
        let frame = encode(self.next_id, ts_ms, data);
        if let Err(e) = self.st.append(&name, &frame) {
            // Cut a partial write so later frames do not follow garbage.
            let _ = self.st.truncate(&name, old);
            self.cache = None;
            if old == 0 {
                let _ = self.st.remove(&name);
                self.segs.pop();
            }
            return Err(e);
        }
        self.segs[idx].bytes += cost;
        self.dirty_segs.insert(name);
        if roll {
            if self.opts.fsync == Fsync::Never {
                self.dir_dirty = true;
            } else {
                self.st.sync_dir()?;
                self.dir_dirty = false;
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        Ok(id)
    }
}

impl<S: Storage> Queue for DiskQueue<S> {
    fn append(&mut self, ts_ms: i64, data: &[u8]) -> Result<AppendOutcome, QueueError> {
        let cost = record_cost(data.len());
        if cost > self.config.max_bytes || cost > self.opts.segment_bytes {
            self.count(DropReason::Full);
            return Ok(AppendOutcome::Rejected(DropReason::Full));
        }
        if self.bytes() + cost > self.config.max_bytes {
            match self.config.overflow {
                Overflow::DropNewest => {
                    self.count(DropReason::Full);
                    return Ok(AppendOutcome::Rejected(DropReason::Full));
                }
                Overflow::DropOldest => {
                    while self.bytes() + cost > self.config.max_bytes
                        && self.drop_front(DropReason::Size)?
                    {}
                    self.gc()?;
                }
            }
        }
        let was_empty = self.head_id >= self.next_id;
        let id = match self.write_frame(ts_ms, data) {
            Ok(id) => id,
            Err(_) => {
                self.degraded = true;
                self.count(DropReason::IoError);
                // Under drop_oldest free the oldest segment and try once more.
                if self.config.overflow == Overflow::DropOldest && self.segs.len() > 1 {
                    let first = self.segs[1].first_id;
                    while self.head_id < first && self.drop_front(DropReason::Size)? {}
                    self.gc()?;
                    match self.write_frame(ts_ms, data) {
                        Ok(id) => id,
                        Err(_) => return Ok(AppendOutcome::Rejected(DropReason::IoError)),
                    }
                } else {
                    return Ok(AppendOutcome::Rejected(DropReason::IoError));
                }
            }
        };
        self.degraded = false;
        if was_empty {
            self.oldest_ts = Some(ts_ms);
        }
        // The record is stored. A failing sync (disk full) is reported as `degraded`, not as an
        // error: the data is in the operating system's hands and the daemon keeps running.
        match self.opts.fsync {
            Fsync::Always => {
                let _ = self.sync();
            }
            Fsync::Interval(d) if self.last_sync.elapsed() >= d => {
                let _ = self.sync();
            }
            _ => {}
        }
        Ok(AppendOutcome::Stored(id))
    }

    fn read(&mut self, from: u64, max: usize) -> Result<Vec<Record>, QueueError> {
        let from = from.max(self.head_id);
        let mut pos = self.head_pos();
        if let Some(h) = self.hint.clone()
            && h.id <= from
            && let Some(i) = self.segs.iter().position(|s| s.first_id == h.seg_first_id)
        {
            pos = Pos { seg: i, off: h.off };
        }
        let mut out = Vec::new();
        let mut next_pos = None;
        while out.len() < max {
            let Some(f) = self.next_frame(pos)? else {
                break;
            };
            pos = f.after;
            if f.frame.id < from {
                continue;
            }
            next_pos = Some((f.frame.id + 1, f.after));
            out.push(Record {
                id: f.frame.id,
                ts_ms: f.frame.ts_ms,
                data: f.frame.data,
            });
        }
        if let Some((id, p)) = next_pos
            && let Some(s) = self.segs.get(p.seg)
        {
            self.hint = Some(Hint {
                id,
                seg_first_id: s.first_id,
                off: p.off,
            });
        }
        Ok(out)
    }

    fn ack(&mut self, upto: u64) -> Result<(), QueueError> {
        if upto >= self.next_id {
            return Err(QueueError::AckBeyondTail {
                upto,
                next: self.next_id,
            });
        }
        if upto < self.head_id {
            return Ok(());
        }
        self.advance_head_to(upto + 1)?;
        self.head_id = upto + 1;
        // The records are acknowledged whatever happens next. Housekeeping that fails (a full
        // disk cannot delete a file or write the cursor) is retried later and shows as
        // `degraded`; the worst outcome is a duplicate after a crash, never a lost record.
        self.sync_degraded = false;
        if self.gc().is_err() {
            self.sync_degraded = true;
        }
        self.refresh_oldest()?;
        self.mark_cursor();
        if self.cursor_at.elapsed() >= CURSOR_DEBOUNCE && self.persist_cursor().is_err() {
            self.sync_degraded = true;
        }
        Ok(())
    }

    fn expire(&mut self, now_ms: i64) -> Result<(), QueueError> {
        let max_age = i64::try_from(self.config.max_age.as_millis()).unwrap_or(i64::MAX);
        let mut any = false;
        loop {
            let pos = self.head_pos();
            let Some(f) = self.next_frame(pos)? else {
                break;
            };
            if now_ms.saturating_sub(f.frame.ts_ms) <= max_age {
                break;
            }
            self.head_id = f.frame.id + 1;
            self.set_head(f.after);
            self.count(DropReason::Age);
            any = true;
        }
        if any {
            if self.gc().is_err() {
                self.sync_degraded = true;
            }
            self.refresh_oldest()?;
            self.mark_cursor();
        }
        Ok(())
    }

    fn sync(&mut self) -> Result<(), QueueError> {
        let r = self.sync_inner();
        self.sync_degraded = r.is_err();
        r
    }

    fn stats(&self) -> Stats {
        Stats {
            depth: self.next_id - self.head_id,
            bytes: self.bytes(),
            head_id: self.head_id,
            next_id: self.next_id,
            oldest_ts_ms: self.oldest_ts,
            dropped: self.dropped,
            corrupt_records: self.corrupt,
            degraded: self.degraded || self.sync_degraded,
        }
    }
}

impl<S: Storage> Drop for DiskQueue<S> {
    fn drop(&mut self) {
        if self.cursor_dirty {
            let _ = self.persist_cursor();
        }
    }
}
