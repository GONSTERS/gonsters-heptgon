//! Recovery, corruption, disk-full and fsync behaviour of the durable queue
//! (FR-R02, FR-R04, FR-R05, ADR-0010).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use heptgon_buffer::{
    AppendOutcome, DiskOptions, DiskQueue, DropReason, FsStorage, Fsync, MemQueue, Overflow, Queue,
    QueueConfig, Storage,
};

fn cfg(overflow: Overflow) -> QueueConfig {
    QueueConfig {
        max_bytes: 8 * 1024 * 1024,
        max_age: Duration::from_secs(3600),
        overflow,
    }
}

fn opts(segment_bytes: u64, fsync: Fsync) -> DiskOptions {
    DiskOptions {
        segment_bytes,
        fsync,
    }
}

fn open(dir: &Path, segment_bytes: u64) -> DiskQueue<FsStorage> {
    DiskQueue::open_dir(
        dir,
        cfg(Overflow::DropOldest),
        opts(segment_bytes, Fsync::Never),
    )
    .unwrap()
}

fn data(n: u64) -> Vec<u8> {
    let mut v = n.to_be_bytes().to_vec();
    v.extend(std::iter::repeat_n((n % 251) as u8, 40));
    v
}

fn fill(q: &mut impl Queue, from: u64, to: u64) {
    for n in from..=to {
        assert_eq!(
            q.append(n as i64, &data(n)).unwrap(),
            AppendOutcome::Stored(n)
        );
    }
}

fn ids(q: &mut impl Queue) -> Vec<u64> {
    q.read(0, usize::MAX >> 1)
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect()
}

fn files(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    v.sort();
    v
}

fn last_segment(dir: &Path) -> std::path::PathBuf {
    let name = files(dir)
        .into_iter()
        .rfind(|n| n.starts_with("seg-"))
        .unwrap();
    dir.join(name)
}

#[test]
fn reopen_keeps_unacked_records_and_continues_the_ids() {
    let d = tempfile::tempdir().unwrap();
    {
        let mut q = open(d.path(), 4096);
        fill(&mut q, 1, 100);
        q.ack(40).unwrap();
    }
    let mut q = open(d.path(), 4096);
    let s = q.stats();
    assert_eq!((s.head_id, s.next_id, s.depth), (41, 101, 60));
    let got = q.read(0, 1000).unwrap();
    assert_eq!(got.len(), 60);
    for r in &got {
        assert_eq!(r.data, data(r.id));
        assert_eq!(r.ts_ms, r.id as i64);
    }
    assert_eq!(
        q.append(101, &data(101)).unwrap(),
        AppendOutcome::Stored(101)
    );
}

#[test]
fn a_missing_cursor_redelivers_but_loses_nothing() {
    let d = tempfile::tempdir().unwrap();
    {
        let mut q = open(d.path(), 4096);
        fill(&mut q, 1, 100);
        q.ack(90).unwrap();
    }
    std::fs::remove_file(d.path().join("cursor")).unwrap();
    let mut q = open(d.path(), 4096);
    let got = ids(&mut q);
    assert!(got.len() >= 10, "{got:?}");
    assert_eq!(*got.last().unwrap(), 100);
    assert!(got.contains(&91), "unacked records must still be there");
    assert_eq!(q.stats().next_id, 101);
}

#[test]
fn a_damaged_cursor_is_ignored() {
    let d = tempfile::tempdir().unwrap();
    {
        let mut q = open(d.path(), 4096);
        fill(&mut q, 1, 30);
        q.ack(20).unwrap();
    }
    std::fs::write(d.path().join("cursor"), b"garbage-bytes").unwrap();
    let mut q = open(d.path(), 4096);
    assert!(ids(&mut q).contains(&21));
}

#[test]
fn a_cursor_ahead_of_the_data_continues_the_ids_and_clears_the_files() {
    let d = tempfile::tempdir().unwrap();
    {
        let mut q = open(d.path(), 4096);
        fill(&mut q, 1, 20);
    }
    let mut b = 500u64.to_be_bytes().to_vec();
    b.extend_from_slice(&crc32fast::hash(&b).to_be_bytes());
    std::fs::write(d.path().join("cursor"), b).unwrap();
    let mut q = open(d.path(), 4096);
    let s = q.stats();
    assert_eq!((s.head_id, s.next_id, s.depth), (500, 500, 0));
    assert!(files(d.path()).iter().all(|n| !n.starts_with("seg-")));
    assert_eq!(q.append(0, &data(500)).unwrap(), AppendOutcome::Stored(500));
}

#[test]
fn a_torn_tail_is_cut_and_the_rest_survives() {
    let d = tempfile::tempdir().unwrap();
    {
        let mut q = open(d.path(), 1 << 20);
        fill(&mut q, 1, 10);
    }
    let seg = last_segment(d.path());
    let len = std::fs::metadata(&seg).unwrap().len();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&seg)
        .unwrap()
        .set_len(len - 7)
        .unwrap();
    let mut q = open(d.path(), 1 << 20);
    assert_eq!(ids(&mut q), (1..=9).collect::<Vec<_>>());
    assert_eq!(q.stats().next_id, 10);
    // The file was cut to the last good frame, so new records do not follow garbage.
    assert_eq!(q.append(10, &data(10)).unwrap(), AppendOutcome::Stored(10));
    drop(q);
    let mut q = open(d.path(), 1 << 20);
    assert_eq!(ids(&mut q), (1..=10).collect::<Vec<_>>());
}

#[test]
fn garbage_after_the_last_record_is_cut() {
    let d = tempfile::tempdir().unwrap();
    {
        let mut q = open(d.path(), 1 << 20);
        fill(&mut q, 1, 5);
    }
    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(last_segment(d.path()))
        .unwrap()
        .write_all(&[0xFF; 50])
        .unwrap();
    let mut q = open(d.path(), 1 << 20);
    assert_eq!(ids(&mut q), (1..=5).collect::<Vec<_>>());
    assert_eq!(q.stats().next_id, 6);
}

#[test]
fn a_corrupt_record_in_a_closed_segment_is_skipped_and_counted_once() {
    let d = tempfile::tempdir().unwrap();
    {
        let mut q = open(d.path(), 1024); // about 15 records per segment
        fill(&mut q, 1, 120);
    }
    let segs: Vec<String> = files(d.path())
        .into_iter()
        .filter(|n| n.starts_with("seg-"))
        .collect();
    assert!(segs.len() > 4);
    let victim = d.path().join(&segs[2]);
    let mut bytes = std::fs::read(&victim).unwrap();
    bytes[40] ^= 0xFF; // inside the first frame's body
    std::fs::write(&victim, bytes).unwrap();

    let mut q = open(d.path(), 1024);
    let first = ids(&mut q);
    let second = ids(&mut q);
    assert_eq!(first, second, "reading again gives the same records");
    assert!(first.windows(2).all(|w| w[0] < w[1]));
    assert!(first.len() < 120 && first.len() > 80, "{}", first.len());
    assert_eq!(*first.last().unwrap(), 120);
    assert_eq!(q.stats().corrupt_records, 1);
    for r in q.read(0, 1000).unwrap() {
        assert_eq!(r.data, data(r.id), "surviving records are intact");
    }
}

#[test]
fn acked_segments_are_deleted_and_an_empty_queue_keeps_only_the_cursor() {
    let d = tempfile::tempdir().unwrap();
    let mut q = open(d.path(), 1024);
    fill(&mut q, 1, 100);
    let before = files(d.path())
        .iter()
        .filter(|n| n.starts_with("seg-"))
        .count();
    assert!(before > 5);
    q.ack(60).unwrap();
    let mid = files(d.path())
        .iter()
        .filter(|n| n.starts_with("seg-"))
        .count();
    assert!(mid < before);
    q.ack(100).unwrap();
    q.sync().unwrap();
    assert_eq!(files(d.path()), vec!["cursor".to_string()]);
    assert_eq!(q.append(0, &data(101)).unwrap(), AppendOutcome::Stored(101));
}

#[test]
fn bytes_on_disk_stay_near_the_limit_under_drop_oldest() {
    let d = tempfile::tempdir().unwrap();
    let limit = 64 * 1024;
    let mut q = DiskQueue::open_dir(
        d.path(),
        QueueConfig {
            max_bytes: limit,
            max_age: Duration::from_secs(3600),
            overflow: Overflow::DropOldest,
        },
        opts(8 * 1024, Fsync::Never),
    )
    .unwrap();
    fill(&mut q, 1, 5000);
    q.sync().unwrap();
    let on_disk: u64 = files(d.path())
        .iter()
        .map(|n| std::fs::metadata(d.path().join(n)).unwrap().len())
        .sum();
    // The limit is on live records. Disk adds at most the dead head of one segment.
    assert!(q.stats().bytes <= limit);
    assert!(on_disk <= limit + 8 * 1024 + 16, "{on_disk}");
    assert!(q.stats().dropped_for(DropReason::Size) > 4000);
}

#[test]
fn age_expiry_survives_a_reopen() {
    let d = tempfile::tempdir().unwrap();
    {
        let mut q = DiskQueue::open_dir(
            d.path(),
            QueueConfig {
                max_bytes: 1 << 20,
                max_age: Duration::from_secs(10),
                overflow: Overflow::DropOldest,
            },
            opts(1024, Fsync::Never),
        )
        .unwrap();
        for n in 1..=50u64 {
            q.append(n as i64 * 1000, &data(n)).unwrap();
        }
        q.expire(30_500).unwrap(); // keeps ts >= 20_500, so ids 21..=50
        assert_eq!(q.stats().head_id, 21);
    }
    let q = open(d.path(), 1024);
    assert_eq!(q.stats().head_id, 21);
}

// ---- storage wrappers --------------------------------------------------------------------

/// Counts syncs and models a disk with a total capacity. A write that does not fit writes
/// half of its bytes and then fails, like a real full disk.
struct Probe {
    inner: FsStorage,
    syncs: Arc<AtomicU64>,
    dir_syncs: Arc<AtomicU64>,
    capacity: Arc<AtomicU64>,
    /// When set, syncs, cursor writes and file removals fail, like on a full disk.
    broken: Arc<AtomicBool>,
    /// When set, only cursor writes fail (a disk with no room for a new file).
    cursor_broken: Arc<AtomicBool>,
}

impl Probe {
    fn fail_if_broken(&self) -> io::Result<()> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(io::Error::other("no space left on device"));
        }
        Ok(())
    }

    fn used(&self) -> u64 {
        self.inner
            .list()
            .unwrap()
            .iter()
            .map(|n| self.inner.len(n).unwrap())
            .sum()
    }
}

impl Storage for Probe {
    fn list(&self) -> io::Result<Vec<String>> {
        self.inner.list()
    }
    fn len(&self, name: &str) -> io::Result<u64> {
        self.inner.len(name)
    }
    fn read_at(&self, name: &str, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read_at(name, offset, buf)
    }
    fn append(&mut self, name: &str, data: &[u8]) -> io::Result<()> {
        let free = self
            .capacity
            .load(Ordering::SeqCst)
            .saturating_sub(self.used());
        if (data.len() as u64) > free {
            let part = usize::try_from(free).unwrap().min(data.len() / 2);
            self.inner.append(name, &data[..part])?;
            return Err(io::Error::other("no space left on device"));
        }
        self.inner.append(name, data)
    }
    fn sync(&mut self, name: &str) -> io::Result<()> {
        self.syncs.fetch_add(1, Ordering::SeqCst);
        self.fail_if_broken()?;
        self.inner.sync(name)
    }
    fn sync_dir(&mut self) -> io::Result<()> {
        self.dir_syncs.fetch_add(1, Ordering::SeqCst);
        self.fail_if_broken()?;
        self.inner.sync_dir()
    }
    fn truncate(&mut self, name: &str, len: u64) -> io::Result<()> {
        self.inner.truncate(name, len)
    }
    fn remove(&mut self, name: &str) -> io::Result<()> {
        self.fail_if_broken()?;
        self.inner.remove(name)
    }
    fn write_atomic(&mut self, name: &str, data: &[u8]) -> io::Result<()> {
        self.fail_if_broken()?;
        if self.cursor_broken.load(Ordering::SeqCst) {
            return Err(io::Error::other("no space left on device"));
        }
        self.inner.write_atomic(name, data)
    }
    fn read_all(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        self.inner.read_all(name)
    }
}

struct Handles {
    syncs: Arc<AtomicU64>,
    dir_syncs: Arc<AtomicU64>,
    capacity: Arc<AtomicU64>,
    broken: Arc<AtomicBool>,
    cursor_broken: Arc<AtomicBool>,
}

fn probe(dir: &Path) -> (Probe, Handles) {
    let h = Handles {
        syncs: Arc::default(),
        dir_syncs: Arc::default(),
        capacity: Arc::new(AtomicU64::new(u64::MAX)),
        broken: Arc::default(),
        cursor_broken: Arc::default(),
    };
    (
        Probe {
            inner: FsStorage::open(dir).unwrap(),
            syncs: h.syncs.clone(),
            dir_syncs: h.dir_syncs.clone(),
            capacity: h.capacity.clone(),
            broken: h.broken.clone(),
            cursor_broken: h.cursor_broken.clone(),
        },
        h,
    )
}

#[test]
fn fsync_always_syncs_every_append() {
    let d = tempfile::tempdir().unwrap();
    let (st, h) = probe(d.path());
    let mut q =
        DiskQueue::open(st, cfg(Overflow::DropOldest), opts(1 << 20, Fsync::Always)).unwrap();
    fill(&mut q, 1, 25);
    assert_eq!(h.syncs.load(Ordering::SeqCst), 25);
}

#[test]
fn fsync_never_does_not_sync_on_its_own_but_an_explicit_sync_does() {
    let d = tempfile::tempdir().unwrap();
    let (st, h) = probe(d.path());
    let mut q =
        DiskQueue::open(st, cfg(Overflow::DropOldest), opts(1 << 20, Fsync::Never)).unwrap();
    fill(&mut q, 1, 25);
    assert_eq!(h.syncs.load(Ordering::SeqCst), 0);
    q.sync().unwrap();
    assert_eq!(h.syncs.load(Ordering::SeqCst), 1);
    q.sync().unwrap(); // nothing new written
    assert_eq!(h.syncs.load(Ordering::SeqCst), 1);
}

#[test]
fn fsync_interval_syncs_when_the_interval_has_passed() {
    let d = tempfile::tempdir().unwrap();
    let (st, h) = probe(d.path());
    let mut q = DiskQueue::open(
        st,
        cfg(Overflow::DropOldest),
        opts(1 << 20, Fsync::Interval(Duration::from_millis(60))),
    )
    .unwrap();
    fill(&mut q, 1, 10);
    assert_eq!(h.syncs.load(Ordering::SeqCst), 0, "within the interval");
    std::thread::sleep(Duration::from_millis(90));
    fill(&mut q, 11, 11);
    assert_eq!(h.syncs.load(Ordering::SeqCst), 1);
}

#[test]
fn rolling_a_segment_syncs_the_old_one_and_the_directory() {
    let d = tempfile::tempdir().unwrap();
    let (st, h) = probe(d.path());
    let mut q = DiskQueue::open(
        st,
        cfg(Overflow::DropOldest),
        opts(1024, Fsync::Interval(Duration::from_secs(3600))),
    )
    .unwrap();
    fill(&mut q, 1, 60);
    let segs = files(d.path())
        .iter()
        .filter(|n| n.starts_with("seg-"))
        .count() as u64;
    assert!(segs > 3);
    assert_eq!(
        h.syncs.load(Ordering::SeqCst),
        segs - 1,
        "every closed segment"
    );
    assert!(h.dir_syncs.load(Ordering::SeqCst) >= segs);
}

#[test]
fn a_full_disk_drops_new_records_with_a_counter_and_recovers_when_space_returns() {
    let d = tempfile::tempdir().unwrap();
    let (st, h) = probe(d.path());
    let mut q =
        DiskQueue::open(st, cfg(Overflow::DropNewest), opts(1 << 20, Fsync::Never)).unwrap();
    fill(&mut q, 1, 10);
    let used = std::fs::metadata(last_segment(d.path())).unwrap().len();
    h.capacity.store(used + 30, Ordering::SeqCst); // less than one record of room
    assert_eq!(
        q.append(11, &data(11)).unwrap(),
        AppendOutcome::Rejected(DropReason::IoError)
    );
    assert_eq!(q.stats().dropped_for(DropReason::IoError), 1);
    // The partial write was cut off.
    assert_eq!(
        std::fs::metadata(last_segment(d.path())).unwrap().len(),
        used
    );
    assert_eq!(ids(&mut q), (1..=10).collect::<Vec<_>>());
    // Space returns.
    h.capacity.store(u64::MAX, Ordering::SeqCst);
    assert_eq!(q.append(11, &data(11)).unwrap(), AppendOutcome::Stored(11));
    drop(q);
    let mut q = open(d.path(), 1 << 20);
    assert_eq!(ids(&mut q), (1..=11).collect::<Vec<_>>());
}

#[test]
fn a_full_disk_under_drop_oldest_frees_the_oldest_segment_and_retries() {
    let d = tempfile::tempdir().unwrap();
    let (st, h) = probe(d.path());
    let mut q = DiskQueue::open(st, cfg(Overflow::DropOldest), opts(1024, Fsync::Never)).unwrap();
    fill(&mut q, 1, 60);
    let used: u64 = files(d.path())
        .iter()
        .map(|n| std::fs::metadata(d.path().join(n)).unwrap().len())
        .sum();
    h.capacity.store(used + 10, Ordering::SeqCst);
    let out = q.append(61, &data(61)).unwrap();
    assert_eq!(out, AppendOutcome::Stored(61));
    let s = q.stats();
    assert!(s.head_id > 1, "the oldest segment was dropped");
    assert!(s.dropped_for(DropReason::Size) > 0);
    assert_eq!(
        s.dropped_for(DropReason::IoError),
        1,
        "the failed write is counted"
    );
    assert_eq!(*ids(&mut q).last().unwrap(), 61);
    let segs = files(d.path())
        .into_iter()
        .filter(|n| n.starts_with("seg-"))
        .count();
    assert_eq!(segs, 4, "the freed segment's file is gone");
}

#[test]
fn a_disk_that_cannot_sync_or_delete_degrades_the_queue_and_never_returns_an_error() {
    let d = tempfile::tempdir().unwrap();
    let (st, h) = probe(d.path());
    let mut q = DiskQueue::open(st, cfg(Overflow::DropOldest), opts(1024, Fsync::Always)).unwrap();
    fill(&mut q, 1, 20);
    h.broken.store(true, Ordering::SeqCst);

    // Appends are stored although every sync fails.
    assert_eq!(q.append(21, &data(21)).unwrap(), AppendOutcome::Stored(21));
    assert!(q.stats().degraded);
    // Acknowledging everything cannot delete files or write the cursor, and still succeeds.
    q.ack(21).unwrap();
    assert_eq!(q.stats().depth, 0);
    assert!(q.stats().degraded);
    // An explicit sync reports the problem to its caller and keeps what is left to do.
    assert!(q.sync().is_err());

    // The disk works again: the next sync finishes the work and the state clears.
    h.broken.store(false, Ordering::SeqCst);
    q.sync().unwrap();
    assert!(!q.stats().degraded);
    assert_eq!(q.append(22, &data(22)).unwrap(), AppendOutcome::Stored(22));
    drop(q);
    let mut q = open(d.path(), 1 << 20);
    assert_eq!(
        ids(&mut q),
        vec![22],
        "nothing acknowledged comes back, ids are not reused"
    );
}

#[test]
fn a_consumed_queue_gives_its_space_back_even_when_the_cursor_cannot_be_written() {
    let d = tempfile::tempdir().unwrap();
    let (st, h) = probe(d.path());
    let mut q =
        DiskQueue::open(st, cfg(Overflow::DropOldest), opts(1 << 20, Fsync::Never)).unwrap();
    fill(&mut q, 1, 20);
    h.cursor_broken.store(true, Ordering::SeqCst);
    q.ack(20).unwrap();
    assert!(
        files(d.path()).iter().all(|n| !n.starts_with("seg-")),
        "the consumed segment is deleted: {:?}",
        files(d.path())
    );
    assert!(q.stats().degraded);
    // New records still fit, with ids that continue.
    assert_eq!(q.append(21, &data(21)).unwrap(), AppendOutcome::Stored(21));
    // Space for the cursor returns.
    h.cursor_broken.store(false, Ordering::SeqCst);
    q.sync().unwrap();
    assert!(!q.stats().degraded);
}

#[test]
fn a_second_open_of_the_same_directory_is_refused_until_the_first_is_dropped() {
    let d = tempfile::tempdir().unwrap();
    let first = open(d.path(), 1 << 20);
    let err = DiskQueue::open_dir(d.path(), cfg(Overflow::DropOldest), DiskOptions::default())
        .err()
        .expect("the directory is locked");
    assert!(
        err.to_string().contains("in use by another instance"),
        "{err}"
    );
    drop(first);
    let _again = open(d.path(), 1 << 20);
}

// ---- model comparison across reopen ----------------------------------------------------

#[test]
fn random_operations_with_reopens_match_the_in_memory_model() {
    let d = tempfile::tempdir().unwrap();
    let big = QueueConfig {
        max_bytes: 1 << 30,
        max_age: Duration::from_secs(1 << 30),
        overflow: Overflow::DropOldest,
    };
    let mut model = MemQueue::new(big.clone());
    let mut q = DiskQueue::open_dir(d.path(), big.clone(), opts(2048, Fsync::Never)).unwrap();
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let mut rnd = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for step in 0..2000u64 {
        match rnd() % 10 {
            0..=5 => {
                let len = (rnd() % 300) as usize;
                let payload: Vec<u8> = (0..len).map(|i| (i as u64 + step) as u8).collect();
                let a = model.append(step as i64, &payload).unwrap();
                let b = q.append(step as i64, &payload).unwrap();
                assert_eq!(a, b);
            }
            6 | 7 => {
                let s = model.stats();
                if s.depth > 0 {
                    let upto = s.head_id + rnd() % s.depth;
                    model.ack(upto).unwrap();
                    q.ack(upto).unwrap();
                }
            }
            8 => {
                drop(q);
                q = DiskQueue::open_dir(d.path(), big.clone(), opts(2048, Fsync::Never)).unwrap();
            }
            _ => {
                let from = model.stats().head_id + rnd() % 20;
                assert_eq!(model.read(from, 17).unwrap(), q.read(from, 17).unwrap());
            }
        }
        let (a, b) = (model.stats(), q.stats());
        assert_eq!(
            (a.depth, a.bytes, a.head_id, a.next_id),
            (b.depth, b.bytes, b.head_id, b.next_id),
            "step {step}"
        );
    }
    assert_eq!(
        model.read(0, usize::MAX >> 1).unwrap(),
        q.read(0, usize::MAX >> 1).unwrap()
    );
}
