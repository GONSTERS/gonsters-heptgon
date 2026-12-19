//! Tests every [`Queue`] engine must pass. The durable engine reuses [`run_all`].

use std::time::Duration;

use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};

use crate::{
    AppendOutcome, DropReason, MemQueue, Overflow, Queue, QueueConfig, QueueError, record_cost,
};

pub(crate) fn cfg(max_bytes: u64, overflow: Overflow) -> QueueConfig {
    QueueConfig {
        max_bytes,
        max_age: Duration::from_secs(60),
        overflow,
    }
}

fn payload(n: u64, len: usize) -> Vec<u8> {
    let mut v = n.to_be_bytes().to_vec();
    v.resize(len.max(8), (n % 251) as u8);
    v
}

fn stored(o: AppendOutcome) -> u64 {
    match o {
        AppendOutcome::Stored(id) => id,
        AppendOutcome::Rejected(r) => unreachable!("rejected: {r:?}"),
    }
}

/// Run every conformance test against an engine built by `make`.
pub(crate) fn run_all<Q: Queue>(make: &dyn Fn(QueueConfig) -> Q) {
    fifo_order_and_dense_ids(make);
    read_from_middle_and_clamp(make);
    ack_removes_and_is_idempotent(make);
    ack_beyond_tail_is_an_error(make);
    drop_oldest_keeps_newest(make);
    drop_newest_keeps_oldest(make);
    record_larger_than_queue_is_rejected(make);
    expire_drops_old_records(make);
    stats_bytes_match_contents(make);
    random_operations_keep_the_invariants(make);
}

fn fifo_order_and_dense_ids<Q: Queue>(make: &dyn Fn(QueueConfig) -> Q) {
    let mut q = make(cfg(1 << 20, Overflow::DropOldest));
    for n in 1..=50u64 {
        assert_eq!(stored(q.append(n as i64, &payload(n, 20)).unwrap()), n);
    }
    let got = q.read(1, 100).unwrap();
    assert_eq!(got.len(), 50);
    for (i, r) in got.iter().enumerate() {
        assert_eq!(r.id, i as u64 + 1);
        assert_eq!(r.data, payload(r.id, 20));
        assert_eq!(r.ts_ms, r.id as i64);
    }
    let s = q.stats();
    assert_eq!((s.depth, s.head_id, s.next_id), (50, 1, 51));
}

fn read_from_middle_and_clamp<Q: Queue>(make: &dyn Fn(QueueConfig) -> Q) {
    let mut q = make(cfg(1 << 20, Overflow::DropOldest));
    for n in 1..=10u64 {
        q.append(0, &payload(n, 8)).unwrap();
    }
    let ids = |v: Vec<crate::Record>| v.into_iter().map(|r| r.id).collect::<Vec<_>>();
    assert_eq!(ids(q.read(6, 3).unwrap()), vec![6, 7, 8]);
    assert_eq!(ids(q.read(9, 10).unwrap()), vec![9, 10]);
    assert!(q.read(11, 10).unwrap().is_empty());
    q.ack(4).unwrap();
    // below the head: clamped up to the head
    assert_eq!(ids(q.read(1, 2).unwrap()), vec![5, 6]);
    // reading does not remove
    assert_eq!(q.stats().depth, 6);
}

fn ack_removes_and_is_idempotent<Q: Queue>(make: &dyn Fn(QueueConfig) -> Q) {
    let mut q = make(cfg(1 << 20, Overflow::DropOldest));
    for n in 1..=10u64 {
        q.append(0, &payload(n, 8)).unwrap();
    }
    q.ack(3).unwrap();
    assert_eq!(q.stats().head_id, 4);
    q.ack(3).unwrap();
    q.ack(1).unwrap();
    assert_eq!(q.stats().depth, 7);
    q.ack(10).unwrap();
    let s = q.stats();
    assert_eq!((s.depth, s.bytes, s.head_id, s.next_id), (0, 0, 11, 11));
    // ids keep counting after the queue empties
    assert_eq!(stored(q.append(0, &payload(11, 8)).unwrap()), 11);
}

fn ack_beyond_tail_is_an_error<Q: Queue>(make: &dyn Fn(QueueConfig) -> Q) {
    let mut q = make(cfg(1 << 20, Overflow::DropOldest));
    q.append(0, b"12345678").unwrap();
    assert!(matches!(
        q.ack(2),
        Err(QueueError::AckBeyondTail { upto: 2, next: 2 })
    ));
}

fn drop_oldest_keeps_newest<Q: Queue>(make: &dyn Fn(QueueConfig) -> Q) {
    let limit = QueueConfig::MIN_BYTES;
    let each = record_cost(1000);
    let fits = limit / each;
    let mut q = make(cfg(limit, Overflow::DropOldest));
    let total = fits + 20;
    for n in 1..=total {
        assert_eq!(stored(q.append(0, &payload(n, 1000)).unwrap()), n);
    }
    let s = q.stats();
    assert!(s.bytes <= limit, "{} > {limit}", s.bytes);
    assert_eq!(s.next_id, total + 1);
    assert_eq!(s.head_id, total - s.depth + 1, "survivors are the newest");
    assert_eq!(s.dropped_for(DropReason::Size), total - s.depth);
    let got = q.read(1, usize::MAX >> 1).unwrap();
    assert_eq!(got.first().unwrap().id, s.head_id);
    assert_eq!(got.last().unwrap().id, total);
}

fn drop_newest_keeps_oldest<Q: Queue>(make: &dyn Fn(QueueConfig) -> Q) {
    let limit = QueueConfig::MIN_BYTES;
    let fits = limit / record_cost(1000);
    let mut q = make(cfg(limit, Overflow::DropNewest));
    for n in 1..=fits + 5 {
        let out = q.append(0, &payload(n, 1000)).unwrap();
        if n <= fits {
            assert_eq!(out, AppendOutcome::Stored(n));
        } else {
            assert_eq!(out, AppendOutcome::Rejected(DropReason::Full));
        }
    }
    let s = q.stats();
    assert_eq!((s.depth, s.head_id, s.next_id), (fits, 1, fits + 1));
    assert_eq!(s.dropped_for(DropReason::Full), 5);
    // acking frees room again
    q.ack(2).unwrap();
    assert!(matches!(
        q.append(0, &payload(99, 1000)).unwrap(),
        AppendOutcome::Stored(_)
    ));
}

fn record_larger_than_queue_is_rejected<Q: Queue>(make: &dyn Fn(QueueConfig) -> Q) {
    for overflow in [Overflow::DropOldest, Overflow::DropNewest] {
        let mut q = make(cfg(QueueConfig::MIN_BYTES, overflow));
        q.append(0, b"12345678").unwrap();
        let big = vec![0u8; QueueConfig::MIN_BYTES as usize];
        assert_eq!(
            q.append(0, &big).unwrap(),
            AppendOutcome::Rejected(DropReason::Full)
        );
        assert_eq!(q.stats().depth, 1, "existing data is untouched");
    }
}

fn expire_drops_old_records<Q: Queue>(make: &dyn Fn(QueueConfig) -> Q) {
    let mut q = make(cfg(1 << 20, Overflow::DropOldest)); // max_age 60 s
    q.append(1_000, b"aaaaaaaa").unwrap();
    q.append(30_000, b"bbbbbbbb").unwrap();
    q.append(90_000, b"cccccccc").unwrap();
    q.expire(61_000).unwrap(); // first is exactly 60 s old: kept
    assert_eq!(q.stats().depth, 3);
    q.expire(61_001).unwrap();
    assert_eq!(q.stats().depth, 2);
    q.expire(100_000).unwrap(); // second is 70 s old
    let s = q.stats();
    assert_eq!((s.depth, s.head_id), (1, 3));
    assert_eq!(s.dropped_for(DropReason::Age), 2);
    assert_eq!(s.oldest_ts_ms, Some(90_000));
}

fn stats_bytes_match_contents<Q: Queue>(make: &dyn Fn(QueueConfig) -> Q) {
    let mut q = make(cfg(1 << 20, Overflow::DropOldest));
    let mut expect = 0;
    for n in 1..=20u64 {
        let len = (n as usize * 7) % 90 + 8;
        q.append(0, &payload(n, len)).unwrap();
        expect += record_cost(len);
    }
    assert_eq!(q.stats().bytes, expect);
    q.ack(20).unwrap();
    assert_eq!(q.stats().bytes, 0);
}

#[derive(Debug, Clone)]
enum Op {
    Append(usize),
    Ack(u8),
    Read(u8, u8),
    Expire(u16),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        6 => (8usize..2000).prop_map(Op::Append),
        2 => any::<u8>().prop_map(Op::Ack),
        2 => (any::<u8>(), 1u8..40).prop_map(|(a, b)| Op::Read(a, b)),
        1 => any::<u16>().prop_map(Op::Expire),
    ]
}

/// Random operations against a bounded queue. Invariants that hold for every engine:
/// ids ascend and are dense among survivors, survivors are the newest appended minus the acked
/// prefix, payloads are intact, bytes stay within the limit and match the contents.
fn random_operations_keep_the_invariants<Q: Queue>(make: &dyn Fn(QueueConfig) -> Q) {
    let mut runner = TestRunner::new(Config {
        cases: 64,
        ..Config::default()
    });
    let strat = (
        proptest::collection::vec(op(), 1..120),
        prop_oneof![Just(Overflow::DropOldest), Just(Overflow::DropNewest)],
    );
    runner
        .run(&strat, |(ops, overflow)| {
            let limit = QueueConfig::MIN_BYTES;
            let mut q = make(cfg(limit, overflow));
            let mut now = 0i64;
            let mut stored_lens: std::collections::BTreeMap<u64, usize> = Default::default();
            let mut acked = 0u64;
            for o in ops {
                match o {
                    Op::Append(len) => {
                        now += 10;
                        let id = q.stats().next_id;
                        if let AppendOutcome::Stored(got) =
                            q.append(now, &payload(id, len)).unwrap()
                        {
                            prop_assert_eq!(got, id);
                            stored_lens.insert(id, len.max(8));
                        }
                    }
                    Op::Ack(k) => {
                        let s = q.stats();
                        let upto = s.head_id + u64::from(k) % (s.depth + 1);
                        if upto < s.next_id {
                            q.ack(upto).unwrap();
                            acked = acked.max(upto);
                        }
                    }
                    Op::Read(from, max) => {
                        let s = q.stats();
                        let got = q
                            .read(s.head_id + u64::from(from) % 50, max as usize)
                            .unwrap();
                        for w in got.windows(2) {
                            prop_assert_eq!(w[1].id, w[0].id + 1);
                        }
                    }
                    Op::Expire(back) => {
                        q.expire(now + i64::from(back) * 10).unwrap();
                    }
                }
                let s = q.stats();
                prop_assert!(s.bytes <= limit);
                let all = q.read(0, usize::MAX >> 1).unwrap();
                prop_assert_eq!(all.len() as u64, s.depth);
                let mut bytes = 0;
                for (i, r) in all.iter().enumerate() {
                    prop_assert_eq!(r.id, s.head_id + i as u64);
                    prop_assert!(r.id > acked);
                    prop_assert_eq!(&r.data, &payload(r.id, stored_lens[&r.id]));
                    bytes += record_cost(r.data.len());
                }
                prop_assert_eq!(bytes, s.bytes);
                prop_assert!(s.head_id <= s.next_id);
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn mem_queue_conforms() {
    run_all(&MemQueue::new);
}

#[test]
fn config_limits_are_checked() {
    let ok = cfg(QueueConfig::MIN_BYTES, Overflow::DropOldest);
    assert!(ok.validate().is_ok());
    let small = QueueConfig {
        max_bytes: 10,
        ..ok.clone()
    };
    assert!(small.validate().is_err());
    let young = QueueConfig {
        max_age: Duration::from_millis(5),
        ..ok
    };
    assert!(young.validate().is_err());
}

struct DiskTest {
    q: crate::DiskQueue<crate::FsStorage>,
    _dir: tempfile::TempDir,
}

macro_rules! delegate {
    () => {
        fn append(&mut self, ts: i64, d: &[u8]) -> Result<AppendOutcome, QueueError> {
            self.q.append(ts, d)
        }
        fn read(&mut self, f: u64, m: usize) -> Result<Vec<crate::Record>, QueueError> {
            self.q.read(f, m)
        }
        fn ack(&mut self, u: u64) -> Result<(), QueueError> {
            self.q.ack(u)
        }
        fn expire(&mut self, n: i64) -> Result<(), QueueError> {
            self.q.expire(n)
        }
        fn sync(&mut self) -> Result<(), QueueError> {
            self.q.sync()
        }
        fn stats(&self) -> crate::Stats {
            self.q.stats()
        }
    };
}

impl Queue for DiskTest {
    delegate!();
}

fn disk(segment_bytes: u64) -> impl Fn(QueueConfig) -> DiskTest {
    move |config| {
        let dir = tempfile::tempdir().unwrap();
        let q = crate::DiskQueue::open_dir(
            dir.path(),
            config,
            crate::DiskOptions {
                segment_bytes,
                fsync: crate::Fsync::Never,
            },
        )
        .unwrap();
        DiskTest { q, _dir: dir }
    }
}

#[test]
fn disk_queue_conforms_with_small_segments() {
    run_all(&disk(4096));
}

#[test]
fn disk_queue_conforms_with_large_segments() {
    run_all(&disk(16 * 1024 * 1024));
}
