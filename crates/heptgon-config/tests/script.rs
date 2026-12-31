//! Points computed by a script (FR-D07, ADR-0058).

use heptgon_config::Config;
use heptgon_config::model::Derived;

fn yaml(node: &str, point: &str) -> String {
    format!(
        "node: {{ id: e, enterprise: x, site: y, hierarchy: [asset]{node} }}\n\
         sinks: [{{ id: j, type: mqtt-json, url: 'mqtt://127.0.0.1:1883', queue: {{ overflow: drop_oldest }} }}]\n\
         connections:\n\
         \x20 - id: c\n\
         \x20   connector: sim\n\
         \x20   asset: a\n\
         \x20   points:\n\
         \x20     - {{ path: load, address: counter, type: int16 }}\n\
         \x20     - {{ path: name, address: counter, type: string }}\n\
         \x20     - {point}\n"
    )
}

const ON: &str = ", allow_scripts: true";

fn problems(node: &str, point: &str) -> String {
    match Config::parse(&yaml(node, point)) {
        Ok(_) => String::new(),
        Err(e) => e.to_string(),
    }
}

#[test]
fn a_script_point_is_derived_from_its_named_inputs() {
    let config = Config::parse(&yaml(
        ON,
        "{ path: total, type: float64, script: { inputs: { b: load, a: 'c:load' }, code: 'a + b' } }",
    ))
    .unwrap_or_else(|e| unreachable!("{e}"));
    let point = &config.connections[0].points[2];
    assert_eq!(point.address, "a + b");
    let Some(Derived::Script { inputs, script }) = &point.derived else {
        unreachable!("{:?}", point.derived);
    };
    // By the names of the inputs: that is the order the script reads them in.
    let refs: Vec<String> = inputs.iter().map(ToString::to_string).collect();
    assert_eq!(refs, ["c:load", "load"]);
    let mut state = script.initial_state();
    assert_eq!(script.run(&[1.0, 2.0], 0.0, &mut state), Ok(3.0));
}

#[test]
fn scripts_run_only_when_the_node_allows_them() {
    let point = "{ path: total, type: float64, script: { inputs: { a: load }, code: 'a' } }";
    for node in ["", ", allow_scripts: false"] {
        assert!(
            problems(node, point).contains("node.allow_scripts"),
            "{node}"
        );
    }
    assert_eq!(problems(ON, point), "");
}

#[test]
fn what_is_wrong_with_a_script_point_is_said() {
    let script = |s: &str| format!("{{ path: t, type: float64, script: {s} }}");
    for (point, says) in [
        (script("{ inputs: { a: load }, code: 'b' }"), "'b' is not known"),
        (script("{ inputs: { dt: load }, code: '1' }"), "'dt'"),
        (script("{ inputs: {}, code: '1' }"), "at least one input"),
        (script("{ inputs: { a: nothing }, code: 'a' }"), "nothing"),
        (script("{ inputs: { a: name }, code: 'a' }"), "number or bool"),
        (script("{ inputs: { a: t }, code: 'a' }"), "cycle"),
        (
            "{ path: t, type: string, script: { inputs: { a: load }, code: 'a' } }".into(),
            "number or a bool",
        ),
        (
            "{ path: t, type: float64, address: counter, script: { inputs: { a: load }, code: 'a' } }"
                .into(),
            "one of",
        ),
        (
            "{ path: t, type: float64, scale: { factor: 2 }, script: { inputs: { a: load }, code: 'a' } }"
                .into(),
            "scale",
        ),
    ] {
        let said = problems(ON, &point);
        assert!(said.contains(says), "{point}: {said}");
    }
    let many: Vec<String> = (0..17).map(|i| format!("i{i}: load")).collect();
    let point = script(&format!(
        "{{ inputs: {{ {} }}, code: '1' }}",
        many.join(", ")
    ));
    assert!(problems(ON, &point).contains("16"));
}

#[test]
fn a_template_fills_the_inputs_and_leaves_the_code() {
    let config = Config::parse(
        "node: { id: e, enterprise: x, site: y, hierarchy: [asset], allow_scripts: true }\n\
         sinks: [{ id: j, type: mqtt-json, url: 'mqtt://127.0.0.1:1883', queue: { overflow: drop_oldest } }]\n\
         templates:\n\
         \x20 meter:\n\
         \x20   points:\n\
         \x20     - { path: '{kind}/raw', address: counter, type: float64 }\n\
         \x20     - { path: double, type: float64, script: { inputs: { a: '{kind}/raw' }, code: 'if a > 0 { a * 2 } else { 0 }' } }\n\
         connections:\n\
         \x20 - { id: c, connector: sim, asset: a, template: meter, params: { kind: power } }\n",
    )
    .unwrap_or_else(|e| unreachable!("{e}"));
    let Some(Derived::Script { inputs, .. }) = &config.connections[0].points[1].derived else {
        unreachable!();
    };
    assert_eq!(inputs[0].to_string(), "power/raw");
}
