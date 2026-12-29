//! The host and the sample plugin together: conformance, faults and the program checks
//! (FR-C05, FR-C07).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

use heptgon_connector_sdk::push::Update;
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec, conformance};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::Quality;
use heptgon_core::value::DataType;
use heptgon_plugin_host::{PluginConnector, PluginOptions};

fn program() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_heptgon-plugin-sample"))
}

fn points() -> Vec<PointSpec> {
    let h = Hierarchy::new(&[Level::Asset]).unwrap();
    [("a", DataType::Float64), ("b", DataType::Float64)]
        .into_iter()
        .map(|(name, data_type)| PointSpec {
            id: PointId::new(
                AssetPath::parse(&h, "m").unwrap(),
                PointPath::parse(name).unwrap(),
            ),
            address: "ramp".into(),
            data_type,
            interval: Duration::from_millis(50),
        })
        .collect()
}

fn options(fault: Option<&str>) -> PluginOptions {
    let settings: BTreeMap<String, String> = fault
        .map(|f| ("fault".to_owned(), f.to_owned()))
        .into_iter()
        .collect();
    PluginOptions {
        path: program(),
        plugin_dir: program().parent().unwrap().to_owned(),
        sha256: None,
        settings,
        secrets: BTreeMap::new(),
        timeout: Duration::from_secs(3),
    }
}

#[tokio::test]
async fn conformance_over_grpc() {
    let points = points();
    let connector = PluginConnector::new(options(None), &points);
    conformance::check_basic(connector, points).await.unwrap();
}

#[tokio::test]
async fn a_plugin_that_dies_hangs_or_answers_wrongly_is_an_error_and_restarts() {
    let points = points();
    for fault in ["exit", "hang", "short"] {
        let mut c = PluginConnector::new(options(Some(fault)), &points);
        c.connect().await.unwrap();
        let e = c.read(&points).await.unwrap_err();
        assert!(!e.is_permanent(), "{fault}: {e}");
        // A new process each time.
        c.connect().await.unwrap();
        c.disconnect().await;
    }
    let mut good = PluginConnector::new(options(None), &points);
    good.connect().await.unwrap();
    assert!(
        good.read(&points)
            .await
            .unwrap()
            .iter()
            .all(|r| r.quality == Quality::Good)
    );
}

#[tokio::test]
async fn a_subscription_of_a_plugin_that_stops_answering_ends() {
    let points = points();
    let mut c = PluginConnector::new(options(Some("mute")), &points);
    c.connect().await.unwrap();
    let mut subscription = c.subscribe(&points).await.unwrap();
    let end = tokio::time::timeout(Duration::from_secs(15), subscription.recv())
        .await
        .expect("the values of a plugin that answers nothing must not stay good");
    assert!(
        matches!(end, Update::Closed(ConnectorError::Timeout(_))),
        "{end:?}"
    );
    c.disconnect().await;
}

#[tokio::test]
async fn a_program_that_others_can_change_or_that_is_elsewhere_is_not_run() {
    let points = points();
    let dir = std::env::temp_dir().join(format!("hp-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let copy = dir.join("plugin");
    std::fs::copy(program(), &copy).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();

    let refused = async |o: PluginOptions, why: &str| {
        let e = PluginConnector::new(o, &points)
            .connect()
            .await
            .unwrap_err();
        assert!(
            matches!(&e, ConnectorError::Config(m) if m.contains(why)),
            "{e}"
        );
    };
    let mut o = options(None);
    o.path = copy.clone();
    refused(o.clone(), "not inside").await;
    o.plugin_dir = dir.clone();
    std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o777)).unwrap();
    refused(o.clone(), "writable").await;
    std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o755)).unwrap();
    o.sha256 = Some("0".repeat(64));
    refused(o.clone(), "SHA-256").await;
    let _ = std::fs::remove_dir_all(dir);
}
