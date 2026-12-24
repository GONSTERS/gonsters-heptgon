//! The connector against the net-snmp test agent (`testenv/simulators/snmp`): every security
//! level, types, refusals, and the conformance suite.
//!
//! Runs only when `HEPTGON_TEST_SNMP` is `host:port`. With `HEPTGON_REQUIRE_SIMS=1` a missing
//! agent is a failure, not a skip.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use heptgon_connector_sdk::conformance::check_basic;
use heptgon_connector_sdk::{Connector, ConnectorError, PointSpec};
use heptgon_connector_snmp::{AuthProtocol, Security, SnmpConnector, SnmpOptions};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::QualityReason;
use heptgon_core::value::{DataType, Value};

fn spec(path: &str, address: &str, ty: DataType) -> PointSpec {
    let h = Hierarchy::new(&[Level::Asset]).unwrap();
    PointSpec {
        id: PointId::new(
            AssetPath::parse(&h, "ups1").unwrap(),
            PointPath::parse(path).unwrap(),
        ),
        address: address.into(),
        data_type: ty,
        interval: Duration::from_millis(100),
    }
}

fn standard() -> Vec<PointSpec> {
    let base = "1.3.6.1.4.1.99999";
    vec![
        spec("int", &format!("{base}.1.0"), DataType::Int32),
        spec("gauge", &format!("{base}.2.0"), DataType::UInt32),
        spec("text", &format!("{base}.3.0"), DataType::String),
        spec("flag", &format!("{base}.4.0"), DataType::Bool),
        spec("big", &format!("{base}.5.0"), DataType::UInt64),
    ]
}

fn options(security: Security) -> Option<SnmpOptions> {
    let Ok(v) = std::env::var("HEPTGON_TEST_SNMP") else {
        assert!(
            std::env::var("HEPTGON_REQUIRE_SIMS").is_err(),
            "HEPTGON_REQUIRE_SIMS is set but HEPTGON_TEST_SNMP is not"
        );
        return None;
    };
    let (h, p) = v.rsplit_once(':').expect("host:port");
    Some(SnmpOptions {
        host: h.to_owned(),
        port: p.parse().unwrap(),
        security,
        timeout: Duration::from_secs(3),
    })
}

fn v3(user: &str, auth_protocol: AuthProtocol, auth: &str, privacy: Option<&str>) -> Security {
    Security::V3 {
        user: user.into(),
        auth_protocol,
        auth: auth.into(),
        privacy: privacy.map(Into::into),
    }
}

fn private() -> Security {
    v3(
        "heptgon",
        AuthProtocol::Sha256,
        "auth-password",
        Some("priv-password"),
    )
}

#[tokio::test]
async fn reads_every_type_at_every_security_level() {
    let levels = [
        Security::V2c {
            community: b"public".to_vec(),
        },
        v3("authonly", AuthProtocol::Sha1, "auth-password", None),
        private(),
    ];
    for security in levels {
        let Some(o) = options(security.clone()) else {
            return;
        };
        let mut pts = standard();
        pts.push(spec("gone", "1.3.6.1.4.1.99999.9.0", DataType::Int32));
        pts.push(spec("wrong", "1.3.6.1.4.1.99999.3.0", DataType::Int32));
        let mut c = SnmpConnector::new(o, &pts).unwrap();
        c.connect()
            .await
            .unwrap_or_else(|e| panic!("{security:?}: {e}"));
        let r = c.read(&pts).await.unwrap();
        assert!(
            r[..5].iter().all(|x| x.value.is_some()),
            "{security:?}: {r:?}"
        );
        let values: Vec<_> = r[..5].iter().filter_map(|x| x.value.clone()).collect();
        assert_eq!(
            values,
            [
                Value::I32(-1234),
                Value::U32(4_000_000_000),
                Value::String("hello".into()),
                Value::Bool(true),
                Value::U64(3_000_000_000),
            ],
            "{security:?}"
        );
        assert_eq!(r[5].reason, Some(QualityReason::SourceReported));
        assert_eq!(r[6].reason, Some(QualityReason::TypeMismatch));
    }
}

#[tokio::test]
async fn wrong_credentials_do_not_connect() {
    for security in [
        v3(
            "heptgon",
            AuthProtocol::Sha256,
            "wrong-password",
            Some("priv-password"),
        ),
        v3(
            "heptgon",
            AuthProtocol::Sha256,
            "auth-password",
            Some("wrong-password"),
        ),
        v3("nobody", AuthProtocol::Sha256, "auth-password", None),
        // The user needs privacy: authentication alone must not be enough.
        v3("heptgon", AuthProtocol::Sha256, "auth-password", None),
        Security::V2c {
            community: b"private".to_vec(),
        },
    ] {
        let Some(mut o) = options(security.clone()) else {
            return;
        };
        o.timeout = Duration::from_millis(800);
        let mut c = SnmpConnector::new(o, &standard()).unwrap();
        let result = c.connect().await;
        // Either refused at connect, or connected and every point refused.
        match result {
            Err(ConnectorError::Timeout(_) | ConnectorError::Protocol(_)) => {}
            Err(e) => panic!("{security:?}: {e:?}"),
            Ok(()) => {
                let r = c.read(&standard()).await.unwrap();
                assert!(r.iter().all(|x| x.value.is_none()), "{security:?}");
            }
        }
    }
}

#[tokio::test]
async fn bad_settings_are_refused() {
    let o = SnmpOptions {
        host: "127.0.0.1".into(),
        port: 161,
        security: v3("u", AuthProtocol::Sha256, "short", None),
        timeout: Duration::from_secs(1),
    };
    assert!(SnmpConnector::new(o.clone(), &[]).is_err());
    let o = SnmpOptions {
        security: private(),
        ..o
    };
    assert!(SnmpConnector::new(o, &[spec("a", "sysUpTime", DataType::UInt32)]).is_err());
}

#[tokio::test]
async fn conformance_basic() {
    let Some(o) = options(private()) else { return };
    let pts = standard();
    check_basic(SnmpConnector::new(o, &pts).unwrap(), pts)
        .await
        .unwrap();
}
