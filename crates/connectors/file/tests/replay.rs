//! Playing back a recording: the CSV that the file output writes (FR-C08).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use heptgon_connector_file::{FileConnector, FileOptions};
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec, Reading};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::Quality;
use heptgon_core::value::{DataType, Value};

const HEADER: &str = "time,asset,point,value,value_bool,value_text,quality,seq,epoch\n";

fn spec(address: &str, ty: DataType) -> PointSpec {
    let h = Hierarchy::new(&[Level::Asset]).unwrap();
    PointSpec {
        id: PointId::new(
            AssetPath::parse(&h, "a").unwrap(),
            PointPath::parse("p").unwrap(),
        ),
        address: address.into(),
        data_type: ty,
        interval: Duration::from_millis(100),
    }
}

fn row(second: &str, asset: &str, point: &str, cells: &str, quality: &str) -> String {
    format!("2026-01-01T00:00:{second}Z,{asset},{point},{cells},{quality},1,e\n")
}

fn options(root: &std::path::Path, name: &str) -> FileOptions {
    FileOptions {
        root: root.into(),
        name: name.into(),
        timeout: Duration::from_secs(2),
        replay: true,
    }
}

fn dir(name: &str, text: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("heptgon-replay-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("rec.csv"), text).unwrap();
    dir
}

fn values(readings: &[Reading]) -> Vec<(Option<Value>, Quality)> {
    readings
        .iter()
        .map(|r| (r.value.clone(), r.quality))
        .collect()
}

#[tokio::test(start_paused = true)]
async fn rows_are_played_as_far_apart_as_they_were_recorded_and_again() {
    // Not in the order of time, and with two assets that have a point of the same name.
    let text = [
        HEADER.to_owned(),
        row("02.000", "a/x", "temp", "22,,", "uncertain"),
        row("00.000", "a/x", "temp", "20,,", "good"),
        row("00.000", "a/y", "temp", "90,,", "good"),
        row("01.000", "a/x", "run", ",true,", "good"),
        row("01.000", "a/x", "state", ",,'=busy", "good"),
        row("02.000", "a/x", "run", ",,", "bad"),
    ]
    .concat();
    let root = dir("play", &text);
    let points = [
        spec("a/x:temp", DataType::Float64),
        spec("a/y:temp", DataType::Int16),
        spec("run", DataType::Bool),
        spec("state", DataType::String),
        spec("a/y:run", DataType::Bool),
    ];
    let mut file = FileConnector::new(options(&root, "rec.csv"), &points).unwrap();
    file.connect().await.unwrap();
    let good = |v| (Some(v), Quality::Good);
    let none = (None, Quality::Bad);

    let at_start = values(&file.read(&points).await.unwrap());
    assert_eq!(
        at_start,
        [
            good(Value::F64(20.0)),
            good(Value::I16(90)),
            none.clone(),
            none.clone(),
            none.clone()
        ]
    );
    tokio::time::advance(Duration::from_secs(1)).await;
    let after_one = values(&file.read(&points).await.unwrap());
    assert_eq!(
        after_one[2..4],
        [good(Value::Bool(true)), good(Value::String("=busy".into()))]
    );
    tokio::time::advance(Duration::from_secs(1)).await;
    let after_two = values(&file.read(&points).await.unwrap());
    assert_eq!(after_two[0], (Some(Value::F64(22.0)), Quality::Uncertain));
    assert_eq!(after_two[2], none);
    // One second after the last row it starts again.
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(values(&file.read(&points).await.unwrap()), at_start);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn what_is_not_a_recording_is_said() {
    for (name, text) in [
        ("header", "time,point,value\n".to_owned()),
        ("empty", HEADER.to_owned()),
        ("time", format!("{HEADER}yesterday,a,p,1,,,good,1,e\n")),
        ("columns", format!("{HEADER}2026-01-01T00:00:00Z,a\n")),
    ] {
        let root = dir(name, &text);
        let mut file = FileConnector::new(options(&root, "rec.csv"), &[]).unwrap();
        let said = file.connect().await;
        assert!(
            matches!(said, Err(ConnectorError::Protocol(_))),
            "{name}: {said:?}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    let json = options(&std::env::temp_dir(), "rec.json");
    assert!(matches!(
        FileConnector::new(json, &[]),
        Err(ConnectorError::Config(_))
    ));
}
