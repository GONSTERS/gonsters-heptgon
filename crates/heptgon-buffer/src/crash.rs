//! Crash tests (NFR-04, ADR-0010 section 6).
//!
//! A scripted workload runs on [`SimStorage`], which logs every storage operation. For **every
//! prefix** of that log, and for every byte offset inside every append, the files a restarted
//! process would find are rebuilt for a process kill and for three kinds of power loss, the
//! queue is reopened, and the result is checked against what the run had promised by then.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::sim::{Crash, Entry, Mark, Model, Op, SimStorage};
use crate::{AppendOutcome, DiskOptions, DiskQueue, Fsync, Overflow, Queue, QueueConfig};

fn config() -> QueueConfig {
    QueueConfig {
        max_bytes: 1 << 30,
        max_age: Duration::from_secs(1 << 30),
        overflow: Overflow::DropOldest,
    }
}

fn opts(fsync: Fsync) -> DiskOptions {
    DiskOptions {
        segment_bytes: 512, // a few frames per segment, so rolls and removals happen often
        fsync,
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// Run a workload and return its log.
fn run(seed: u64, steps: usize, fsync: Fsync) -> Vec<Entry> {
    let st = SimStorage::new();
    let log = st.log.clone();
    let mut q = DiskQueue::open(st, config(), opts(fsync)).unwrap();
    let mut rng = Rng(seed | 1);
    let mut completed = 0u64;
    let mut acked = 0u64;
    for _ in 0..steps {
        match rng.next() % 10 {
            0..=5 => {
                let id = q.stats().next_id;
                let len = (rng.next() % 90) as usize;
                let data: Vec<u8> = (0..len).map(|i| (id as usize + i) as u8).collect();
                log.borrow_mut().push(Entry::Mark(Mark::AppendStart {
                    id,
                    data: data.clone(),
                }));
                assert_eq!(
                    q.append(id as i64, &data).unwrap(),
                    AppendOutcome::Stored(id)
                );
                log.borrow_mut().push(Entry::Mark(Mark::AppendDone { id }));
                completed = id;
                if fsync == Fsync::Always {
                    log.borrow_mut()
                        .push(Entry::Mark(Mark::Durable { upto: id }));
                }
            }
            6 | 7 => {
                if completed > acked {
                    let upto = acked + 1 + rng.next() % (completed - acked);
                    log.borrow_mut().push(Entry::Mark(Mark::AckStart { upto }));
                    q.ack(upto).unwrap();
                    log.borrow_mut().push(Entry::Mark(Mark::AckDone { upto }));
                    acked = upto;
                }
            }
            _ => {
                q.sync().unwrap();
                log.borrow_mut()
                    .push(Entry::Mark(Mark::Durable { upto: completed }));
            }
        }
    }
    log.borrow().clone()
}

/// What the run had promised when it was cut off.
#[derive(Default)]
struct Promise {
    payloads: BTreeMap<u64, Vec<u8>>,
    completed_max: u64,
    ack_issued: u64,
    durable_upto: u64,
}

impl Promise {
    fn note(&mut self, m: &Mark) {
        match m {
            Mark::AppendStart { id, data } => {
                self.payloads.insert(*id, data.clone());
            }
            Mark::AppendDone { id } => self.completed_max = self.completed_max.max(*id),
            Mark::AckStart { upto } => self.ack_issued = self.ack_issued.max(*upto),
            Mark::AckDone { .. } => {}
            Mark::Durable { upto } => self.durable_upto = self.durable_upto.max(*upto),
        }
    }
}

fn check(files: BTreeMap<String, Vec<u8>>, p: &Promise, crash: Crash, fsync: Fsync, ctx: &str) {
    let mut q = DiskQueue::open(SimStorage::from_files(files), config(), opts(fsync))
        .unwrap_or_else(|e| unreachable!("{ctx}: open failed: {e}"));
    let recs = q.read(0, usize::MAX >> 1).unwrap();
    let mut seen = BTreeSet::new();
    let mut last = 0;
    for r in &recs {
        assert!(r.id > last, "{ctx}: ids not ascending");
        last = r.id;
        let want = p.payloads.get(&r.id);
        assert_eq!(
            Some(&r.data),
            want,
            "{ctx}: record {} is not what was appended",
            r.id
        );
        seen.insert(r.id);
    }
    let must_upto = if crash == Crash::Kill {
        p.completed_max
    } else {
        p.durable_upto
    };
    for id in (p.ack_issued + 1)..=must_upto {
        assert!(
            seen.contains(&id),
            "{ctx}: record {id} was lost (acked up to {}, promised up to {must_upto})",
            p.ack_issued
        );
    }
    let s = q.stats();
    assert!(
        s.head_id <= p.ack_issued + 1,
        "{ctx}: head {} is past ack {}",
        s.head_id,
        p.ack_issued
    );
    assert!(
        s.next_id > last,
        "{ctx}: next id {} reuses {last}",
        s.next_id
    );
    if crash == Crash::Kill {
        assert!(s.next_id > p.completed_max, "{ctx}: ids would be reused");
    }
    // The queue keeps working after recovery.
    let id = s.next_id;
    assert_eq!(
        q.append(0, b"after").unwrap(),
        AppendOutcome::Stored(id),
        "{ctx}"
    );
    let tail = q.read(id, 5).unwrap();
    assert_eq!(tail.len(), 1, "{ctx}");
    assert_eq!(tail[0].data, b"after", "{ctx}");
}

/// Crash at every prefix of the log, plus every byte offset inside every append.
fn crash_everywhere(seed: u64, steps: usize, fsync: Fsync, offsets: bool) -> usize {
    let entries = run(seed, steps, fsync);
    let mut model = Model::default();
    let mut promise = Promise::default();
    let mut checked = 0;
    for (k, e) in entries.iter().enumerate() {
        // State and promise just before entry k is applied: a crash between two operations.
        for crash in Crash::ALL {
            let ctx = format!("seed {seed} {fsync:?} {crash:?} cut before entry {k}");
            check(model.after(crash), &promise, crash, fsync, &ctx);
            checked += 1;
        }
        match e {
            Entry::Mark(m) => promise.note(m),
            Entry::Op(op) => {
                if offsets && let Op::Append { name, data } = op {
                    for j in 1..data.len() {
                        let mut partial = Model::default();
                        for prev in &entries[..k] {
                            if let Entry::Op(o) = prev {
                                partial.apply(o);
                            }
                        }
                        partial.apply(&Op::Append {
                            name: name.clone(),
                            data: data[..j].to_vec(),
                        });
                        for crash in [Crash::Kill, Crash::PowerDirLost] {
                            let ctx = format!(
                                "seed {seed} {fsync:?} {crash:?} cut {j}/{} bytes into append at entry {k}",
                                data.len()
                            );
                            check(partial.after(crash), &promise, crash, fsync, &ctx);
                            checked += 1;
                        }
                    }
                }
                model.apply(op);
            }
        }
    }
    for crash in Crash::ALL {
        let ctx = format!("seed {seed} {fsync:?} {crash:?} at the end");
        check(model.after(crash), &promise, crash, fsync, &ctx);
        checked += 1;
    }
    checked
}

const POLICIES: [Fsync; 3] = [
    Fsync::Always,
    Fsync::Interval(Duration::from_secs(3600)),
    Fsync::Never,
];

#[test]
fn crash_at_every_operation_boundary() {
    let mut total = 0;
    for fsync in POLICIES {
        for seed in 1..=40u64 {
            total += crash_everywhere(seed * 7919, 80, fsync, false);
        }
    }
    eprintln!("crash points checked: {total}");
    assert!(total > 10_000);
}

#[test]
fn crash_at_every_byte_offset_of_every_append() {
    let mut total = 0;
    for fsync in POLICIES {
        for seed in 1..=4u64 {
            total += crash_everywhere(seed * 104_729, 60, fsync, true);
        }
    }
    eprintln!("crash points checked: {total}");
    assert!(total > 20_000);
}

#[test]
fn the_model_itself_distinguishes_synced_from_unsynced_data() {
    let mut m = Model::default();
    m.apply(&Op::Append {
        name: "seg-a".into(),
        data: vec![1; 10],
    });
    // Not synced, entry not durable: a power cut loses the file, a kill does not.
    assert!(m.after(Crash::PowerMin).is_empty());
    assert_eq!(m.after(Crash::Kill)["seg-a"].len(), 10);
    m.apply(&Op::Sync {
        name: "seg-a".into(),
    });
    assert!(
        m.after(Crash::PowerMin).is_empty(),
        "entry still not durable"
    );
    m.apply(&Op::SyncDir);
    assert_eq!(m.after(Crash::PowerMin)["seg-a"].len(), 10);
    m.apply(&Op::Append {
        name: "seg-a".into(),
        data: vec![2; 10],
    });
    assert_eq!(
        m.after(Crash::PowerMin)["seg-a"].len(),
        10,
        "tail not synced"
    );
    assert_eq!(
        m.after(Crash::PowerTorn)["seg-a"].len(),
        15,
        "half of the tail"
    );
    assert_eq!(m.after(Crash::Kill)["seg-a"].len(), 20);
    m.apply(&Op::Remove {
        name: "seg-a".into(),
    });
    assert!(m.after(Crash::Kill).is_empty());
    assert!(
        m.after(Crash::PowerMin).contains_key("seg-a"),
        "removal may be lost"
    );
}

#[test]
fn a_checker_that_is_wrong_would_notice() {
    // Hand the checker a state that lost an acknowledged record: it must fail.
    let entries = run(5, 60, Fsync::Always);
    let mut model = Model::default();
    let mut promise = Promise::default();
    for e in &entries {
        match e {
            Entry::Mark(m) => promise.note(m),
            Entry::Op(o) => model.apply(o),
        }
    }
    let mut files = model.after(Crash::Kill);
    // Cut the newest segment in half: records the run had completed are gone.
    let name = files
        .keys()
        .rfind(|n| n.starts_with("seg-"))
        .cloned()
        .unwrap();
    let f = files.get_mut(&name).unwrap();
    let keep = f.len() / 2;
    f.truncate(keep);
    let r =
        std::panic::catch_unwind(|| check(files, &promise, Crash::Kill, Fsync::Always, "negative"));
    assert!(r.is_err(), "the checker accepted a state that lost records");
}
