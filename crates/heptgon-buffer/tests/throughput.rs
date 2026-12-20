//! Throughput sanity check of the disk queue on the machine it runs on. NOT evidence for NFR-01:
//! that benchmark runs on reference hardware in Phase 4. Run by hand:
//!
//! `cargo test -p heptgon-buffer --release --test throughput -- --ignored --nocapture`
#![allow(clippy::unwrap_used, clippy::print_stdout)]

use std::time::{Duration, Instant};

use heptgon_buffer::{DiskOptions, DiskQueue, Fsync, Overflow, Queue, QueueConfig};

fn run(label: &str, fsync: Fsync, records: u64) {
    let dir = tempfile::tempdir().unwrap();
    let mut q = DiskQueue::open_dir(
        dir.path(),
        QueueConfig {
            max_bytes: 1 << 30,
            max_age: Duration::from_secs(3600),
            overflow: Overflow::DropOldest,
        },
        DiskOptions {
            fsync,
            ..DiskOptions::default()
        },
    )
    .unwrap();
    let payload = vec![b'x'; 230];
    let start = Instant::now();
    for i in 0..records {
        q.append(i64::try_from(i).unwrap(), &payload).unwrap();
    }
    let appended = start.elapsed();
    let start = Instant::now();
    let mut next = 0;
    let mut last = 0;
    while next < records {
        let batch = q.read(next, 256).unwrap();
        last = batch.last().unwrap().id;
        next = last + 1;
        q.ack(last).unwrap();
    }
    let drained = start.elapsed();
    assert_eq!(last + 1, records + 1);
    #[allow(clippy::cast_precision_loss)]
    let rate = |d: Duration| records as f64 / d.as_secs_f64();
    println!(
        "{label:<22} append {:>9.0} rec/s   read+ack {:>9.0} rec/s   ({records} records of 230 B)",
        rate(appended),
        rate(drained)
    );
}

#[test]
#[ignore = "manual throughput check"]
fn disk_queue_throughput() {
    run("fsync never", Fsync::Never, 300_000);
    run(
        "fsync interval 1000ms",
        Fsync::Interval(Duration::from_secs(1)),
        300_000,
    );
    run("fsync always", Fsync::Always, 3_000);
}
