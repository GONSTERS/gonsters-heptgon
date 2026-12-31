//! OEE and downtime points (ADR-0059).

use heptgon_config::Config;
use heptgon_config::model::{Derived, OeeValue};

fn yaml(point: &str) -> String {
    format!(
        "node: {{ id: e, enterprise: x, site: y, hierarchy: [asset] }}\n\
         sinks: [{{ id: j, type: mqtt-json, url: 'mqtt://127.0.0.1:1883', queue: {{ overflow: drop_oldest }} }}]\n\
         connections:\n\
         \x20 - id: c\n\
         \x20   connector: sim\n\
         \x20   asset: a\n\
         \x20   points:\n\
         \x20     - {{ path: run, address: counter, type: bool }}\n\
         \x20     - {{ path: total, address: counter, type: uint32 }}\n\
         \x20     - {{ path: good, address: counter, type: uint32 }}\n\
         \x20     - {point}\n"
    )
}

#[test]
fn an_oee_point_names_its_signals() {
    let config = Config::parse(&yaml(
        "{ path: oee, type: float64, oee: { running: run, total: total, good: good, ideal_cycle_s: 2.5, value: oee } }",
    ))
    .unwrap_or_else(|e| unreachable!("{e}"));
    let Some(Derived::Oee {
        inputs,
        good,
        reset,
        ideal_cycle_s,
        value,
    }) = &config.connections[0].points[3].derived
    else {
        unreachable!();
    };
    let refs: Vec<String> = inputs.iter().map(ToString::to_string).collect();
    assert_eq!(refs, ["run", "total", "good"]);
    assert_eq!((*good, *reset, *ideal_cycle_s), (true, false, 2.5));
    assert_eq!(*value, OeeValue::Oee);
}

#[test]
fn what_is_wrong_with_an_oee_point_is_said() {
    let point = |oee: &str| format!("{{ path: oee, type: float64, oee: {oee} }}");
    let all = "running: run, total: total, ideal_cycle_s: 1";
    for (oee, says) in [
        (format!("{{ {all}, value: speed }}"), "availability"),
        (
            "{ running: run, total: total, value: oee }".into(),
            "ideal_cycle_s",
        ),
        (
            "{ running: run, total: total, ideal_cycle_s: 0, value: oee }".into(),
            "greater than 0",
        ),
        (
            "{ running: run, total: nothing, ideal_cycle_s: 1, value: oee }".into(),
            "nothing",
        ),
    ] {
        let said = match Config::parse(&yaml(&point(&oee))) {
            Ok(_) => String::new(),
            Err(e) => e.to_string(),
        };
        assert!(said.contains(says), "{oee}: {said}");
    }
}
