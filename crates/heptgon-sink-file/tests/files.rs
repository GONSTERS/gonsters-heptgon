//! The output into a folder, and into S3 when `HEPTGON_TEST_S3_HOST` names a server (port 9000,
//! no TLS, keys `minioadmin`, bucket `plant`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use heptgon_mqtt::client::{Events, LinkEvent, Password, Publisher};
use heptgon_mqtt::message::Message;
use heptgon_sink_file::{Destination, FileEvents, Format, Options, S3, connect};

async fn next(events: &mut FileEvents) -> LinkEvent {
    tokio::time::timeout(Duration::from_secs(20), events.next())
        .await
        .expect("an event")
}

fn data(seq: u64) -> Message {
    Message {
        topic: "e/s/l/a/data/p".into(),
        payload: format!(
            r#"{{"v":{seq},"q":"good","ts":"2025-12-12T08:00:00.250Z","seq":{seq},"ep":"ab"}}"#
        )
        .into_bytes(),
        retain: false,
        qos: 1,
    }
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hg-file-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn files(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|entries| entries.map(|e| e.unwrap().path()).collect())
        .unwrap_or_default()
}

fn options(spool: PathBuf, destination: Destination) -> Options {
    Options {
        spool,
        name: "hist".into(),
        destination,
        format: Format::Csv,
        rotate: Duration::from_millis(300),
    }
}

/// Sends three samples and waits until each is acknowledged.
async fn send(publisher: &impl Publisher, events: &mut FileEvents) {
    assert!(matches!(next(events).await, LinkEvent::Connected { .. }));
    for seq in 0..3 {
        publisher.publish_tracked(&data(seq), seq).await.unwrap();
    }
    for _ in 0..3 {
        assert!(matches!(next(events).await, LinkEvent::Delivered { .. }));
    }
}

/// Polls the output, as the sink does, until `done`.
async fn run_until(events: &mut FileEvents, mut done: impl FnMut() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        let _ = tokio::time::timeout(Duration::from_millis(50), events.next()).await;
    }
    panic!("not done in time");
}

#[tokio::test]
async fn a_file_appears_after_the_rotation_time() {
    let (spool, out) = (folder("spool"), folder("out"));
    let (publisher, mut events) =
        connect(options(spool.clone(), Destination::Folder(out.clone()))).unwrap();
    send(&publisher, &mut events).await;
    assert!(files(&out).is_empty());
    run_until(&mut events, || {
        files(&out).len() == 1 && files(&spool).is_empty()
    })
    .await;
    let text = std::fs::read_to_string(&files(&out)[0]).unwrap();
    assert_eq!(text.lines().count(), 4, "{text}");
}

#[tokio::test]
async fn samples_wait_in_the_spool_while_the_folder_cannot_be_written() {
    let (spool, out) = (folder("kept"), folder("blocked"));
    // A file where the folder should be.
    std::fs::write(&out, b"").unwrap();
    let (publisher, mut events) =
        connect(options(spool.clone(), Destination::Folder(out.clone()))).unwrap();
    send(&publisher, &mut events).await;
    assert!(matches!(
        next(&mut events).await,
        LinkEvent::Disconnected { .. }
    ));
    assert_eq!(files(&spool).len(), 1);
    std::fs::remove_file(&out).unwrap();
    run_until(&mut events, || {
        files(&out).len() == 1 && files(&spool).is_empty()
    })
    .await;
}

#[tokio::test]
async fn a_file_reaches_s3() {
    let Ok(host) = std::env::var("HEPTGON_TEST_S3_HOST") else {
        return;
    };
    let spool = folder("s3");
    let s3 = S3 {
        host,
        port: 9000,
        tls: None,
        region: "us-east-1".into(),
        bucket: "plant".into(),
        prefix: "site a/raw".into(),
        key_id: "minioadmin".into(),
        secret: Password::new("minioadmin".into()),
    };
    let mut o = options(spool.clone(), Destination::S3(s3));
    o.format = Format::Parquet;
    let (publisher, mut events) = connect(o).unwrap();
    send(&publisher, &mut events).await;
    run_until(&mut events, || files(&spool).is_empty()).await;
}
