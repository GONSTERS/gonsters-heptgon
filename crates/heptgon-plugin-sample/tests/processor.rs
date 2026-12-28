//! The host and the sample processor together (ADR-0046, FR-D14): values, quality and faults.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use heptgon_connector_sdk::{PointSpec, Reading};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::quality::{Quality, QualityReason};
use heptgon_core::time::UtcTime;
use heptgon_core::value::{DataType, Value};
use heptgon_plugin_host::{PluginOptions, Processor};

fn outputs(types: [DataType; 2]) -> Vec<PointSpec> {
    let h = Hierarchy::new(&[Level::Asset]).unwrap();
    ["score", "alert"]
        .into_iter()
        .zip(types)
        .map(|(name, data_type)| PointSpec {
            id: PointId::new(
                AssetPath::parse(&h, "m").unwrap(),
                PointPath::parse(name).unwrap(),
            ),
            address: name.into(),
            data_type,
            interval: Duration::from_secs(1),
        })
        .collect()
}

fn processor(program: &str, fault: Option<&str>, types: [DataType; 2]) -> Processor {
    let path = PathBuf::from(program);
    let mut settings = BTreeMap::from([("threshold".to_owned(), "10".to_owned())]);
    if let Some(fault) = fault {
        settings.insert("fault".into(), fault.into());
    }
    let options = PluginOptions {
        plugin_dir: path.parent().unwrap().to_owned(),
        path,
        sha256: None,
        settings,
        secrets: BTreeMap::new(),
        timeout: Duration::from_secs(3),
    };
    let inputs = vec!["temp".into(), "meter:power".into()];
    Processor::new(options, inputs, &outputs(types), Duration::from_millis(500))
}

fn sample(fault: Option<&str>) -> Processor {
    let program = env!("CARGO_BIN_EXE_heptgon-plugin-sample-processor");
    processor(program, fault, [DataType::Float64, DataType::Bool])
}

fn good(x: i64) -> Reading {
    Reading::good(Value::I64(x), None)
}

fn now() -> UtcTime {
    UtcTime::now()
}

#[tokio::test]
async fn outputs_follow_the_inputs_and_their_quality() {
    let mut p = sample(None);
    let step = p.step(&[good(4), good(8)], now()).await;
    assert_eq!(step.error, None);
    assert_eq!(
        step.readings,
        [good_f64(12.0), Reading::good(Value::Bool(true), None)]
    );

    let mut doubt = good(1);
    doubt.quality = Quality::Uncertain;
    doubt.reason = Some(QualityReason::Stale);
    let step = p.step(&[doubt, good(2)], now()).await;
    assert!(
        step.readings
            .iter()
            .all(|r| r.quality == Quality::Uncertain)
    );

    let bad = Reading::bad(QualityReason::Timeout);
    let step = p.step(&[good(1), bad.clone()], now()).await;
    assert_eq!(step.readings, [bad.clone(), bad]);
    assert_eq!(step.error, None, "a bad input is not the program's fault");
    p.stop().await;
}

fn good_f64(x: f64) -> Reading {
    Reading::good(Value::F64(x), None)
}

#[tokio::test]
async fn a_program_that_fails_makes_only_its_outputs_bad_and_is_started_again() {
    for (fault, why) in [
        ("exit", QualityReason::CommFailure),
        ("hang", QualityReason::Timeout),
        ("short", QualityReason::TypeMismatch),
    ] {
        let mut p = sample(Some(fault));
        let step = p.step(&[good(1), good(2)], now()).await;
        assert!(step.error.is_some(), "{fault}");
        for r in &step.readings {
            assert_eq!((r.quality, r.reason), (Quality::Bad, Some(why)), "{fault}");
        }
        // It waits before the next start.
        let step = p.step(&[good(1), good(2)], now()).await;
        assert_eq!(step.error, None, "{fault}");
        assert_eq!(step.readings[0].reason, Some(QualityReason::CommFailure));
        tokio::time::sleep(Duration::from_millis(1100)).await;
        let step = p.step(&[good(1), good(2)], now()).await;
        assert!(step.error.is_some(), "{fault}: started again");
    }
}

#[tokio::test]
async fn a_value_that_is_not_finite_or_does_not_fit_is_bad() {
    let mut p = sample(Some("nan"));
    let step = p.step(&[good(1), good(2)], now()).await;
    assert_eq!(step.readings[0], Reading::bad(QualityReason::NonFinite));

    let program = env!("CARGO_BIN_EXE_heptgon-plugin-sample-processor");
    let mut p = processor(program, None, [DataType::String, DataType::Bool]);
    let step = p.step(&[good(1), good(2)], now()).await;
    assert_eq!(step.readings[0], Reading::bad(QualityReason::TypeMismatch));
}

#[tokio::test]
async fn a_source_plugin_is_not_taken_for_a_processor() {
    let program = env!("CARGO_BIN_EXE_heptgon-plugin-sample");
    let mut p = processor(program, None, [DataType::Float64, DataType::Bool]);
    let step = p.step(&[good(1), good(2)], now()).await;
    assert!(step.error.is_some(), "{step:?}");
    assert_eq!(step.readings[0].reason, Some(QualityReason::ConfigError));
}
