//! Golden tests for config parsing and validation (FR-M01, FR-M02).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use heptgon_config::{Config, MAX_CONFIG_BYTES};

const GOOD: &str = "\
node:
  id: edge-01
  enterprise: example
  site: duisburg
  hierarchy: [area, line, asset]
sinks:
  - id: json-uns
    type: mqtt-json
    url: mqtts://broker.local:8883
    mqtt_version: '5'
    qos: 1
    username: heptgon
    password: ${env:BROKER_PASSWORD}
connections:
  - id: sim01
    connector: sim
    asset: mech/line1/cnc01
    interval_ms: 500
    points:
      - { path: spindle/speed, address: 'sine:period=10', type: float64, unit: rpm }
      - { path: counter, address: 'ramp', type: int32, interval_ms: 2000 }
";

fn err(yaml: &str) -> String {
    Config::parse(yaml)
        .expect_err("config should be rejected")
        .to_string()
}

fn with(replace: &str, by: &str) -> String {
    assert!(GOOD.contains(replace), "fixture has no '{replace}'");
    GOOD.replacen(replace, by, 1)
}

#[test]
fn error_text_is_stable() {
    assert_eq!(
        err(&with("address: 'ramp'", "adress: 'ramp'")),
        "configuration: 1 problem\n  - connections[0].points[1].adress (line 21, column 26): \
         unknown field `adress`, expected one of `path`, `address`, `type`, `unit`, `interval_ms`, `description`, `range`"
    );
    assert_eq!(
        err(&with("type: int32", "type: int33").replace("qos: 1", "qos: 9")),
        "configuration: 2 problems\n  \
         - sinks[0].qos (line 11, column 10): qos 9 is not valid; expected 0 or 1 (ADR-0005)\n  \
         - connections[0].points[1].type (line 21, column 49): unknown type 'int33'"
    );
}

#[test]
fn good_config_loads() {
    let c = Config::parse(GOOD).unwrap();
    assert_eq!(c.node.id.as_str(), "edge-01");
    assert_eq!(c.sinks[0].url.port, 8883);
    assert!(c.sinks[0].url.tls);
    assert_eq!(c.sinks[0].qos, 1);
    assert_eq!(c.connections[0].points.len(), 2);
    assert_eq!(c.connections[0].points[0].interval.as_millis(), 500);
    assert_eq!(c.connections[0].points[1].interval.as_millis(), 2000);
    assert_eq!(c.connections[0].asset.to_string(), "mech/line1/cnc01");
    assert_eq!(c.node.api.bind.to_string(), "127.0.0.1:8080");
    let topic = c
        .namespace()
        .point_topic(
            heptgon_core::topic::Branch::Data,
            &c.connections[0].point_id(&c.connections[0].points[0]),
        )
        .unwrap();
    assert_eq!(
        topic,
        "example/duisburg/mech/line1/cnc01/data/spindle/speed"
    );
}

#[test]
fn typo_reports_path_line_column_and_cause() {
    let e = err(&with("address: 'ramp'", "adress: 'ramp'"));
    assert!(e.contains("connections[0].points[1].adress"), "{e}");
    assert!(
        e.contains("unknown field `adress`") || e.contains("unknown field 'adress'"),
        "{e}"
    );
    assert!(e.contains("line 21"), "{e}");
}

#[test]
fn missing_required_field_names_it() {
    let e = err(&with("    type: mqtt-json\n", ""));
    assert!(e.contains("sinks[0]"), "{e}");
    assert!(e.contains("type"), "{e}");
}

#[test]
fn write_capability_is_rejected() {
    for key in ["writable: true", "write: true", "access: rw"] {
        let e = err(&with("unit: rpm", &format!("unit: rpm, {key}")));
        assert!(e.contains("unknown field"), "{key}: {e}");
    }
}

#[test]
fn secret_must_be_a_reference() {
    let e = err(&with("${env:BROKER_PASSWORD}", "hunter2"));
    assert!(e.contains("sinks[0].password"), "{e}");
    assert!(e.contains("${env:NAME}"), "{e}");
    assert!(!e.contains("hunter2"), "secret literal leaked: {e}");
}

#[test]
fn password_without_username_is_rejected() {
    let e = err(&with("    username: heptgon\n", ""));
    assert!(e.contains("password is set but username is missing"), "{e}");
}

#[test]
fn url_rules() {
    for (url, needle) in [
        ("http://x", "expected a URL like"),
        ("mqtt://user:pw@host", "must not be part of the URL"),
        ("mqtt://host/path", "path, query or fragment"),
        ("mqtt://host:0", "not a valid port"),
        ("mqtt://host:99999", "not a valid port"),
        ("mqtt://", "no host"),
        ("mqtt://ho st", "not a valid host"),
    ] {
        let e = err(&with("mqtts://broker.local:8883", url));
        assert!(e.contains("sinks[0].url"), "{url}: {e}");
        assert!(e.contains(needle), "{url}: {e}");
    }
    let c = Config::parse(&with("mqtts://broker.local:8883", "mqtt://[::1]")).unwrap();
    assert_eq!(
        (c.sinks[0].url.host.as_str(), c.sinks[0].url.port),
        ("::1", 1883)
    );
}

#[test]
fn qos_and_version_are_checked() {
    assert!(err(&with("qos: 1", "qos: 3")).contains("qos 3 is not valid; expected 0 or 1"));
    assert!(err(&with("'5'", "'4'")).contains("unsupported MQTT version '4'"));
    let c = Config::parse(&with("    mqtt_version: '5'\n", "")).unwrap();
    assert_eq!(
        c.sinks[0].mqtt_version,
        heptgon_config::model::MqttVersion::V311
    );
}

#[test]
fn asset_segment_count_must_match_hierarchy() {
    let e = err(&with("mech/line1/cnc01", "mech/cnc01"));
    assert!(e.contains("connections[0].asset"), "{e}");
}

#[test]
fn duplicate_ids_are_reported_together() {
    let doubled = format!(
        "{GOOD}  - id: sim01\n    connector: sim\n    asset: mech/line1/cnc02\n    points: [{{ path: a, address: x, type: bool }}]\n"
    );
    let e = err(&doubled);
    assert!(e.contains("duplicate connection id 'sim01'"), "{e}");

    let two_sinks = with(
        "connections:",
        "  - id: json-uns\n    type: mqtt-json\n    url: mqtt://b\nconnections:",
    );
    assert!(err(&two_sinks).contains("duplicate sink id 'json-uns'"));
}

#[test]
fn duplicate_point_across_connections_is_rejected() {
    let doubled = format!(
        "{GOOD}  - id: sim02\n    connector: sim\n    asset: mech/line1/cnc01\n    points: [{{ path: counter, address: x, type: bool }}]\n"
    );
    let e = err(&doubled);
    assert!(e.contains("duplicate point"), "{e}");
    assert!(e.contains("connections[0].points[1].path"), "{e}");
}

#[test]
fn all_value_problems_are_reported_not_just_the_first() {
    let bad = with("type: int32", "type: int33")
        .replace("qos: 1", "qos: 9")
        .replace("interval_ms: 500", "interval_ms: 5");
    let e = Config::parse(&bad).unwrap_err();
    assert!(e.diagnostics.len() >= 3, "{e}");
    assert!(e.to_string().starts_with("configuration: "));
}

#[test]
fn bad_types_and_hierarchy() {
    assert!(err(&with("type: float64", "type: float65")).contains("unknown type"));
    assert!(err(&with("[area, line, asset]", "[line, area, asset]")).contains("node.hierarchy"));
    assert!(err(&with("[area, line, asset]", "[site, asset]")).contains("node.hierarchy"));
    assert!(err(&with("[area, line, asset]", "[zone, asset]")).contains("unknown level 'zone'"));
}

#[test]
fn api_must_be_loopback() {
    let ok = with(
        "  hierarchy:",
        "  api: { bind: '127.0.0.1:9090', token_file: /run/heptgon/token }\n  hierarchy:",
    );
    let c = Config::parse(&ok).unwrap();
    assert_eq!(c.node.api.bind.port(), 9090);
    assert_eq!(
        c.node.api.token_file.as_deref().unwrap().to_str(),
        Some("/run/heptgon/token")
    );
    let bad = with(
        "  hierarchy:",
        "  api: { bind: '0.0.0.0:9090' }\n  hierarchy:",
    );
    assert!(err(&bad).contains("not a loopback address"));
    let junk = with("  hierarchy:", "  api: { bind: nonsense }\n  hierarchy:");
    assert!(err(&junk).contains("not a socket address"));
}

#[test]
fn needs_a_sink_a_connection_and_points() {
    let none = "node: { id: a, enterprise: e, site: s }\n";
    let e = err(none);
    assert!(
        e.contains("at least one sink") && e.contains("at least one connection"),
        "{e}"
    );
    let empty = with(
        "    points:\n      - { path: spindle/speed, address: 'sine:period=10', type: float64, unit: rpm }\n      - { path: counter, address: 'ramp', type: int32, interval_ms: 2000 }\n",
        "    points: []\n",
    );
    assert!(err(&empty).contains("at least one point"));
}

#[test]
fn yaml_hazards_are_rejected() {
    assert!(err(&format!("{GOOD}---\n{GOOD}")).contains("multiple YAML documents"));
    assert!(
        err("node: { id: a, id: b }\n")
            .to_lowercase()
            .contains("duplicate")
    );
    assert!(Config::parse("connections: !include other.yaml\n").is_err());
    assert!(Config::parse("").is_err());
    assert!(Config::parse("- just\n- a list\n").is_err());
}

#[test]
fn yaml_12_typing_keeps_no_as_a_string() {
    // 'NO' is a valid segment; YAML 1.1 parsers would turn it into a bool.
    let c = Config::parse(&with("site: duisburg", "site: NO")).unwrap();
    assert_eq!(c.node.site.as_str(), "NO");
}

#[test]
fn size_limit_applies_to_text_and_files() {
    let big = format!(
        "{GOOD}# {}\n",
        "x".repeat(usize::try_from(MAX_CONFIG_BYTES).unwrap())
    );
    assert!(err(&big).contains("larger than"));

    let dir = std::env::temp_dir().join(format!("heptgon-config-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("big.yaml");
    std::fs::write(&path, big).unwrap();
    let e = Config::load(&path).unwrap_err().to_string();
    assert!(
        e.starts_with(&format!("{}: 1 problem", path.display())),
        "{e}"
    );
    assert!(e.contains("larger than"), "{e}");

    let bin = dir.join("bin.yaml");
    std::fs::write(&bin, [0xff, 0xfe, 0x00]).unwrap();
    assert!(
        Config::load(&bin)
            .unwrap_err()
            .to_string()
            .contains("not valid UTF-8")
    );
    assert!(
        Config::load(&dir.join("missing.yaml"))
            .unwrap_err()
            .to_string()
            .contains("cannot open")
    );

    let ok = dir.join("ok.yaml");
    std::fs::write(&ok, GOOD).unwrap();
    assert!(Config::load(&ok).is_ok());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn password_reference_is_kept_and_not_resolved_at_parse_time() {
    let c = Config::parse(GOOD).unwrap();
    let dbg = format!("{:?}", c.sinks[0]);
    assert!(dbg.contains("${env:BROKER_PASSWORD}"), "{dbg}");
}

#[test]
fn sim_options_and_fault_windows() {
    let c = Config::parse(&with(
        "    interval_ms: 500\n",
        "    interval_ms: 500\n    sim: { seed: 9, source_timestamps: false, disconnect_every_s: 30, disconnect_for_s: 5 }\n",
    ))
    .unwrap();
    let sim = c.connections[0].sim;
    assert_eq!((sim.seed, sim.source_timestamps), (9, false));
    assert_eq!(sim.disconnect.unwrap().every.as_secs(), 30);
    assert!(sim.read_timeout.is_none());
    assert_eq!(
        Config::parse(GOOD).unwrap().connections[0].sim,
        Default::default()
    );

    for (sim, needle) in [
        ("{ disconnect_every_s: 30 }", "must be set together"),
        ("{ read_timeout_for_s: 5 }", "must be set together"),
        (
            "{ disconnect_every_s: 5, disconnect_for_s: 5 }",
            "less than disconnect_every_s",
        ),
        (
            "{ disconnect_every_s: 5, disconnect_for_s: 0 }",
            "at least 1",
        ),
        ("{ wobble: 1 }", "unknown field"),
    ] {
        let e = err(&with(
            "    interval_ms: 500\n",
            &format!("    interval_ms: 500\n    sim: {sim}\n"),
        ));
        assert!(e.contains(needle), "{sim}: {e}");
    }
}

#[test]
fn sink_and_point_options_for_the_contract() {
    let c = Config::parse(GOOD).unwrap();
    assert!(c.sinks[0].retain);
    assert_eq!(c.sinks[0].heartbeat_s, 30);
    assert!(!c.sinks[0].include_source_mapping);

    let c = Config::parse(&with(
        "    qos: 1\n",
        "    qos: 1\n    retain: false\n    heartbeat_s: 10\n    include_source_mapping: true\n",
    ))
    .unwrap();
    assert!(!c.sinks[0].retain);
    assert_eq!(c.sinks[0].heartbeat_s, 10);
    assert!(c.sinks[0].include_source_mapping);
    for bad in ["0", "3601"] {
        let e = err(&with(
            "    qos: 1\n",
            &format!("    qos: 1\n    heartbeat_s: {bad}\n"),
        ));
        assert!(
            e.contains("heartbeat_s") && e.contains("out of range"),
            "{e}"
        );
    }

    let c = Config::parse(&with(
        "unit: rpm",
        "unit: rpm, description: Spindle speed, range: { min: 0, max: 24000 }",
    ))
    .unwrap();
    let p = &c.connections[0].points[0];
    assert_eq!(p.description.as_deref(), Some("Spindle speed"));
    assert_eq!(p.range.unwrap().max, Some(24000.0));
    let e = err(&with("unit: rpm", "unit: rpm, range: { min: 5, max: 1 }"));
    assert!(e.contains("greater than max"), "{e}");
}

#[test]
fn ca_file_needs_tls() {
    let e = err(&with(
        "mqtts://broker.local:8883",
        "mqtt://broker.local:1883\n    ca_file: /etc/ca.pem",
    ));
    assert!(e.contains("ca_file needs an mqtts:// URL"), "{e}");
    let c = Config::parse(&with(
        "    qos: 1\n",
        "    qos: 1\n    ca_file: /etc/ca.pem\n",
    ))
    .unwrap();
    assert_eq!(
        c.sinks[0].ca_file.as_deref().unwrap().to_str(),
        Some("/etc/ca.pem")
    );
}
