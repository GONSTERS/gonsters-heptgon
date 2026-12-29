//! The plugin against the test server (`testenv/simulators/postgres`), through the plugin host.
//!
//! They run only when `HEPTGON_TEST_SQL` is `host:port`. With `HEPTGON_REQUIRE_SIMS=1` a missing
//! variable is a failure.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec, conformance};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::value::{DataType, Value};
use heptgon_plugin_host::{PluginConnector, PluginOptions};

fn server() -> Option<(String, String)> {
    let found = std::env::var("HEPTGON_TEST_SQL").ok();
    assert!(
        found.is_some() || std::env::var_os("HEPTGON_REQUIRE_SIMS").is_none(),
        "HEPTGON_TEST_SQL is not set"
    );
    let (host, port) = found?
        .rsplit_once(':')
        .map(|(h, p)| (h.to_owned(), p.to_owned()))?;
    Some((host, port))
}

fn spec(column: &str, data_type: DataType) -> PointSpec {
    let h = Hierarchy::new(&[Level::Asset]).unwrap();
    PointSpec {
        id: PointId::new(
            AssetPath::parse(&h, "m").unwrap(),
            PointPath::parse(column).unwrap(),
        ),
        address: column.into(),
        data_type,
        interval: Duration::from_millis(100),
    }
}

fn options(at: &(String, String), user: &str, query: &str) -> PluginOptions {
    let program = PathBuf::from(env!("CARGO_BIN_EXE_heptgon-plugin-sql"));
    let settings = [
        ("host", at.0.as_str()),
        ("port", at.1.as_str()),
        ("database", "plant"),
        ("user", user),
        ("query", query),
        ("tls", "off"),
    ]
    .map(|(k, v)| (k.to_owned(), v.to_owned()));
    PluginOptions {
        plugin_dir: program.parent().unwrap().to_owned(),
        path: program,
        sha256: None,
        settings: settings.into(),
        secrets: BTreeMap::from([("password".to_owned(), format!("{user}-password"))]),
        timeout: Duration::from_secs(10),
    }
}

async fn connect(
    at: &(String, String),
    user: &str,
    query: &str,
    points: &[PointSpec],
) -> Result<PluginConnector, ConnectorError> {
    let mut c = PluginConnector::new(options(at, user, query), points);
    c.connect().await?;
    Ok(c)
}

#[tokio::test]
async fn columns_become_values_and_what_does_not_fit_is_bad() {
    let Some(at) = server() else { return };
    let points = vec![
        spec("b", DataType::Bool),
        spec("i2", DataType::Int16),
        spec("i4", DataType::UInt32),
        spec("i8", DataType::Int64),
        spec("f4", DataType::Float32),
        spec("f8", DataType::Float64),
        spec("t", DataType::String),
        spec("by", DataType::Bytes),
        spec("j", DataType::Json),
        spec("ts", DataType::DateTime),
        spec("n", DataType::Float64),
        spec("gone", DataType::Int32),
        spec("nan", DataType::Float64),
    ];
    let c = connect(&at, "reader", "select * from press", &points)
        .await
        .unwrap();
    let r = c.read(&points).await.unwrap();
    let values: Vec<_> = r.iter().take(8).map(|r| r.value.clone().unwrap()).collect();
    assert_eq!(
        values,
        [
            Value::Bool(true),
            Value::I16(-2),
            Value::U32(70_000),
            Value::I64(5_000_000_000),
            Value::F32(1.5),
            Value::F64(2.25),
            Value::String("auto".into()),
            Value::Bytes(vec![1, 2]),
        ]
    );
    assert_eq!(r[8].value, Some(Value::Json(serde_json::json!({"a": 1}))));
    assert_eq!(r[9].quality, Quality::Good);
    let reasons: Vec<_> = r.iter().skip(10).map(|r| r.reason).collect();
    assert_eq!(
        reasons,
        [
            Some(QualityReason::TypeMismatch),
            Some(QualityReason::SourceReported),
            Some(QualityReason::NonFinite),
        ]
    );
}

#[tokio::test]
async fn conforms() {
    let Some(at) = server() else { return };
    let points = vec![spec("i4", DataType::Int32), spec("t", DataType::String)];
    let c = PluginConnector::new(options(&at, "reader", "select i4, t from press"), &points);
    conformance::check_basic(c, points).await.unwrap();
}

#[tokio::test]
async fn no_row_is_bad_and_more_than_one_row_is_an_error() {
    let Some(at) = server() else { return };
    let points = vec![spec("i4", DataType::Int32)];
    let c = connect(&at, "reader", "select i4 from press where false", &points)
        .await
        .unwrap();
    assert_eq!(
        c.read(&points).await.unwrap()[0].reason,
        Some(QualityReason::SourceReported)
    );
    let two = "select i4 from press union all select i4 from press";
    let c = connect(&at, "reader", two, &points).await.unwrap();
    assert!(matches!(
        c.read(&points).await,
        Err(ConnectorError::Protocol(_))
    ));
}

#[tokio::test]
async fn a_row_too_large_is_refused_before_it_is_fetched() {
    let Some(at) = server() else { return };
    let points = vec![spec("i4", DataType::Int32)];
    // Two columns that no point reads count too; a query may end in a comment or a semicolon.
    for tail in ["", ";", " -- the line", ";\n"] {
        let small = format!("select 1 as i4, repeat('x', 1000) as t{tail}");
        let c = connect(&at, "reader", &small, &points).await.unwrap();
        assert_eq!(c.read(&points).await.unwrap()[0].value, Some(Value::I32(1)));
    }
    let large = "select 1 as i4, repeat('x', 2000000) as t";
    let c = connect(&at, "reader", large, &points).await.unwrap();
    let refused = c.read(&points).await.unwrap_err();
    assert!(refused.to_string().contains("larger than"), "{refused}");
}

#[tokio::test]
async fn nothing_can_be_written_even_by_a_user_that_may() {
    let Some(at) = server() else { return };
    let points = vec![spec("i4", DataType::Int32)];
    // One statement only.
    assert!(
        connect(
            &at,
            "careless",
            "select i4 from press; update press set i4 = 0",
            &points
        )
        .await
        .is_err()
    );
    // A write inside a `with` is not accepted: the query has to work as a part of another one.
    let query = "with u as (update press set i4 = 0 returning i4) select i4 from u";
    assert!(connect(&at, "careless", query, &points).await.is_err());
    // A write that a function does is stopped by the read only transaction.
    let query = "select lo_create(0)::text::int4 as i4";
    let e = match connect(&at, "careless", query, &points).await {
        Ok(c) => c.read(&points).await.unwrap_err(),
        Err(e) => e,
    };
    assert!(e.to_string().contains("25006"), "{e}");
    let c = connect(&at, "reader", "select i4 from press", &points)
        .await
        .unwrap();
    assert_eq!(
        c.read(&points).await.unwrap()[0].value,
        Some(Value::I32(70_000))
    );
}

#[tokio::test]
async fn a_superuser_a_wrong_password_and_a_missing_column_are_refused() {
    let Some(at) = server() else { return };
    let points = vec![spec("i4", DataType::Int32)];
    let mut superuser = options(&at, "postgres", "select i4 from press");
    superuser.secrets = BTreeMap::from([("password".to_owned(), "admin-password".to_owned())]);
    let e = PluginConnector::new(superuser, &points)
        .connect()
        .await
        .unwrap_err();
    assert!(e.to_string().contains("superuser"), "{e}");

    let mut wrong = options(&at, "reader", "select i4 from press");
    wrong.secrets = BTreeMap::from([("password".to_owned(), "nope".to_owned())]);
    let e = PluginConnector::new(wrong, &points)
        .connect()
        .await
        .unwrap_err();
    assert!(e.to_string().contains("28P01"), "{e}");

    let e = connect(&at, "reader", "select i2 from press", &points)
        .await
        .unwrap_err();
    assert!(e.is_permanent() && e.to_string().contains("i4"), "{e}");
}

/// The CA of `testenv/compose/gen-certs.sh`, which signed the server's certificate.
fn test_ca() -> String {
    std::env::var("HEPTGON_TEST_SQL_CA").unwrap_or_else(|_| {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testenv/compose/certs/ca.crt"
        )
        .to_owned()
    })
}

#[tokio::test]
async fn tls_is_on_by_default_and_the_certificate_is_verified() {
    let Some(at) = server() else { return };
    let points = vec![spec("i4", DataType::Int32)];
    let mut verified = options(&at, "reader", "select i4 from press");
    verified.settings.remove("tls");
    // The system's CAs do not know the test CA.
    let e = PluginConnector::new(verified.clone(), &points)
        .connect()
        .await
        .unwrap_err();
    assert!(matches!(e, ConnectorError::Connect(_)), "{e}");
    verified.settings.insert("ca_file".into(), test_ca());
    let mut c = PluginConnector::new(verified, &points);
    c.connect().await.unwrap();
    assert_eq!(
        c.read(&points).await.unwrap()[0].value,
        Some(Value::I32(70_000))
    );
}
