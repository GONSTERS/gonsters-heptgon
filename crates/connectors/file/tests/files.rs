//! The connector against real files in a temporary directory.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use heptgon_connector_file::{FileConnector, FileOptions};
use heptgon_connector_sdk::conformance::{check_basic, check_outage_cycle};
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec, Settings};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("heptgon-file-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("root")).unwrap();
        Self(dir)
    }

    fn root(&self) -> PathBuf {
        self.0.join("root")
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.root().join(name), text).unwrap();
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn spec(path: &str, address: &str, ty: DataType) -> PointSpec {
    let h = Hierarchy::new(&[Level::Asset]).unwrap();
    PointSpec {
        id: PointId::new(
            AssetPath::parse(&h, "a").unwrap(),
            PointPath::parse(path).unwrap(),
        ),
        address: address.into(),
        data_type: ty,
        interval: Duration::from_millis(100),
    }
}

fn connector(root: &Path, name: &str, points: &[PointSpec]) -> FileConnector {
    let options = FileOptions {
        root: root.into(),
        name: name.into(),
        timeout: Duration::from_secs(2),
    };
    FileConnector::new(options, points).unwrap()
}

#[tokio::test]
async fn the_last_complete_csv_line_is_read() {
    let dir = Dir::new("csv");
    let points = [
        spec("temp", "temp", DataType::Float64),
        spec("state", "state, text", DataType::String),
        spec("empty", "empty", DataType::Int16),
        spec("other", "other", DataType::Int16),
    ];
    // A long history, and a last line that is still being written.
    let history = "1,old,\r\n".repeat(20_000);
    dir.write(
        "v.csv",
        &format!("temp,\"state, text\",empty\r\n{history}12.5,auto,\r\n99,hal"),
    );
    let mut c = connector(&dir.root(), "v.csv", &points);
    c.connect().await.unwrap();
    let r = c.read(&points).await.unwrap();
    assert_eq!(r[0].value, Some(Value::F64(12.5)));
    assert!(r[0].source_ts.is_some());
    assert_eq!(r[1].value, Some(Value::String("auto".into())));
    for reading in &r[2..] {
        assert_eq!(
            (reading.quality, reading.reason),
            (Quality::Bad, Some(QualityReason::SourceReported))
        );
    }
}

#[tokio::test]
async fn a_json_file_is_read_and_the_suites_pass() {
    let dir = Dir::new("json");
    dir.write("v.json", r#"{"a":{"n":3,"b":true}}"#);
    let points = vec![
        spec("n", "/a/n", DataType::UInt16),
        spec("b", "/a/b", DataType::Bool),
    ];
    let mut c = connector(&dir.root(), "v.json", &points);
    c.connect().await.unwrap();
    let r = c.read(&points).await.unwrap();
    assert_eq!(r[0].value, Some(Value::U16(3)));
    assert_eq!(r[1].value, Some(Value::Bool(true)));
    assert!(!c.capabilities().write());

    check_basic(connector(&dir.root(), "v.json", &points), points.clone())
        .await
        .unwrap();
    let settings = Settings {
        connect_timeout: Duration::from_secs(2),
        read_timeout: Duration::from_secs(2),
        initial_backoff: Duration::from_millis(100),
        max_backoff: Duration::from_millis(400),
        degraded_after: 1,
        ..Settings::default()
    };
    let (away, back) = (dir.root().join("v.json"), dir.0.join("away"));
    let (away2, back2) = (away.clone(), back.clone());
    check_outage_cycle(
        connector(&dir.root(), "v.json", &points),
        points,
        settings,
        move || std::fs::rename(&away, &back).unwrap(),
        move || std::fs::rename(&back2, &away2).unwrap(),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn nothing_outside_the_directory_is_read() {
    let dir = Dir::new("escape");
    std::fs::write(dir.0.join("secret.json"), r#"{"a":1}"#).unwrap();
    std::os::unix::fs::symlink(dir.0.join("secret.json"), dir.root().join("link.json")).unwrap();
    std::fs::create_dir(dir.root().join("folder.json")).unwrap();
    dir.write("big.json", &" ".repeat(2 * 1024 * 1024));
    dir.write("header.csv", "a,b\n");
    let points = [spec("a", "/a", DataType::Int16)];
    for name in [
        "link.json",
        "folder.json",
        "big.json",
        "header.csv",
        "none.json",
    ] {
        let points = [spec(
            "a",
            if name.ends_with("csv") { "a" } else { "/a" },
            DataType::Int16,
        )];
        let mut c = connector(&dir.root(), name, &points);
        assert!(c.connect().await.is_err(), "{name}");
    }
    for name in [
        "../secret.json",
        "/etc/passwd",
        "a/../../secret.json",
        "x.txt",
        "",
    ] {
        let options = FileOptions {
            root: dir.root(),
            name: name.into(),
            timeout: Duration::from_secs(1),
        };
        assert!(
            matches!(
                FileConnector::new(options, &points),
                Err(ConnectorError::Config(_))
            ),
            "{name}"
        );
    }
}
