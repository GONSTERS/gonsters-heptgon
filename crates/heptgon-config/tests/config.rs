//! Golden tests for config parsing and validation (FR-M01, FR-M02).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use heptgon_config::model::SinkKind;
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
    queue:
      overflow: drop_oldest
      max_bytes: 128MiB
      max_age_s: 3600
      fsync: interval
      fsync_interval_ms: 500
      inflight: 16
      replay_max_msgs_per_s: 200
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
        "configuration: 1 problem\n  - connections[0].points[1].adress (line 29, column 26): \
         unknown field `adress`, expected one of `path`, `dataset`, `address`, `type`, `unit`, `interval_ms`, `description`, `range`, `scale`, `deadband`, `heartbeat_s`, `stale_after_s`, `bit`, `expression`, `aggregate`, `filter`, `sample`, `script`, `oee`, `alarm`"
    );
    assert_eq!(
        err(&with("type: int32", "type: int33").replace("qos: 1", "qos: 9")),
        "configuration: 2 problems\n  \
         - sinks[0].qos (line 11, column 10): qos 9 is not valid; expected 0 or 1 (ADR-0005)\n  \
         - connections[0].points[1].type (line 29, column 49): unknown type 'int33'"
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
    assert!(e.contains("line 29"), "{e}");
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
        "  - id: json-uns\n    type: mqtt-json\n    url: mqtt://b\n    queue: { overflow: drop_oldest }\nconnections:",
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
    assert!(c.sinks[0].retained_refresh);
    assert_eq!(c.sinks[0].heartbeat_s, 30);
    assert!(!c.sinks[0].include_source_mapping);

    let c = Config::parse(&with(
        "    qos: 1\n",
        "    qos: 1\n    retain: false\n    retained_refresh: false\n    heartbeat_s: 10\n    include_source_mapping: true\n",
    ))
    .unwrap();
    assert!(!c.sinks[0].retain);
    assert!(!c.sinks[0].retained_refresh);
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
fn a_client_certificate_needs_its_key_and_tls() {
    let both = "    qos: 1\n    client_cert_file: /etc/c.pem\n    client_key_file: /etc/k.pem\n";
    let c = Config::parse(&with("    qos: 1\n", both)).unwrap();
    assert!(c.sinks[0].client_cert_file.is_some() && c.sinks[0].client_key_file.is_some());
    for one in [
        "client_cert_file: /etc/c.pem",
        "client_key_file: /etc/k.pem",
    ] {
        let e = err(&with("    qos: 1\n", &format!("    qos: 1\n    {one}\n")));
        assert!(e.contains("go together"), "{e}");
    }
    let plain = with("    qos: 1\n", both).replace("mqtts://broker.local:8883", "mqtt://b:1883");
    let e = err(&plain);
    assert!(e.contains("needs an mqtts:// URL"), "{e}");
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

fn sink_with(queue: &str) -> String {
    with(
        "    qos: 1\n",
        &format!("    qos: 1\n    queue: {queue}\n"),
    )
    .replace(
        "    queue:\n      overflow: drop_oldest\n      max_bytes: 128MiB\n      max_age_s: 3600\n      fsync: interval\n      fsync_interval_ms: 500\n      inflight: 16\n      replay_max_msgs_per_s: 200\n",
        "",
    )
}

#[test]
fn queue_settings_are_read_with_their_units() {
    use heptgon_config::model::{FsyncPolicy, OverflowPolicy};
    let c = Config::parse(GOOD).unwrap();
    let q = &c.sinks[0].queue;
    assert_eq!(q.max_bytes, 128 * 1024 * 1024);
    assert_eq!(q.max_age.as_secs(), 3600);
    assert_eq!(q.overflow, OverflowPolicy::DropOldest);
    assert_eq!(
        q.fsync,
        FsyncPolicy::Interval(std::time::Duration::from_millis(500))
    );
    assert_eq!((q.inflight, q.replay_max_msgs_per_s), (16, 200));
}

#[test]
fn queue_defaults_follow_the_plan() {
    use heptgon_config::model::FsyncPolicy;
    let c = Config::parse(&sink_with("{ overflow: drop_newest }")).unwrap();
    let q = &c.sinks[0].queue;
    assert_eq!(q.max_bytes, 256 * 1024 * 1024);
    assert_eq!(q.max_age.as_secs(), 24 * 3600);
    assert_eq!(
        q.fsync,
        FsyncPolicy::Interval(std::time::Duration::from_millis(1000))
    );
    assert_eq!((q.inflight, q.replay_max_msgs_per_s), (32, 10_000));
}

#[test]
fn the_overflow_policy_must_be_chosen() {
    let none = with(
        "    queue:\n      overflow: drop_oldest\n      max_bytes: 128MiB\n      max_age_s: 3600\n      fsync: interval\n      fsync_interval_ms: 500\n      inflight: 16\n      replay_max_msgs_per_s: 200\n",
        "",
    );
    assert!(
        err(&none).contains("sinks[0].queue: queue is required"),
        "{}",
        err(&none)
    );
    let e = err(&sink_with("{ max_bytes: 1MiB }"));
    assert!(
        e.contains("sinks[0].queue.overflow") && e.contains("required"),
        "{e}"
    );
    let e = err(&sink_with("{ overflow: block }"));
    assert!(e.contains("unknown overflow policy 'block'"), "{e}");
}

#[test]
fn queue_limits_are_checked() {
    for (q, needle) in [
        ("{ overflow: drop_oldest, max_bytes: 1KiB }", "too small"),
        (
            "{ overflow: drop_oldest, max_bytes: lots }",
            "cannot read size",
        ),
        ("{ overflow: drop_oldest, max_age_s: 0 }", "max_age_s 0"),
        (
            "{ overflow: drop_oldest, fsync: sometimes }",
            "unknown fsync policy",
        ),
        (
            "{ overflow: drop_oldest, fsync: always, fsync_interval_ms: 50 }",
            "only applies",
        ),
        ("{ overflow: drop_oldest, inflight: 0 }", "inflight 0"),
        (
            "{ overflow: drop_oldest, replay_max_msgs_per_s: 5000000 }",
            "replay_max_msgs_per_s",
        ),
    ] {
        let e = err(&sink_with(q));
        assert!(e.contains(needle), "{q}: {e}");
    }
}

#[test]
fn scheduler_fields_are_read_and_checked() {
    let ok = with(
        "    interval_ms: 500\n",
        "    interval_ms: 500\n    timeout_ms: 750\n    max_inflight: 4\n    max_reads_per_s: 20\n    max_batch: 50\n    start_jitter_ms: 300\n",
    );
    let c = Config::parse(&ok).unwrap();
    let s = c.connections[0].schedule;
    assert_eq!(s.timeout.as_millis(), 750);
    assert_eq!(
        (s.max_inflight, s.max_reads_per_s, s.max_batch),
        (4, Some(20), 50)
    );
    assert_eq!(s.start_jitter.unwrap().as_millis(), 300);
    let d = Config::parse(GOOD).unwrap().connections[0].schedule;
    assert_eq!(
        (d.max_inflight, d.max_reads_per_s, d.start_jitter),
        (1, None, None)
    );

    let bad = with(
        "    interval_ms: 500\n",
        "    interval_ms: 500\n    timeout_ms: 1\n    max_inflight: 0\n    max_reads_per_s: 0\n    max_batch: 0\n",
    );
    let e = err(&bad);
    for f in [
        "timeout_ms 1",
        "max_inflight 0",
        "max_reads_per_s 0",
        "max_batch 0",
    ] {
        assert!(e.contains(f), "{f}: {e}");
    }
}

#[test]
fn transforms_are_read_and_checked() {
    use heptgon_config::model::Deadband;
    let ok = with(
        "{ path: spindle/speed, address: 'sine:period=10', type: float64, unit: rpm }",
        "{ path: spindle/speed, address: 'sine:period=10', type: float64, scale: { factor: 0.1, offset: -5 }, deadband: { percent: 2 }, heartbeat_s: 60, stale_after_s: 10 }",
    )
    .replace(
        "{ path: counter, address: 'ramp', type: int32, interval_ms: 2000 }",
        "{ path: counter, address: 'ramp', type: bool, bit: 3 }",
    );
    let c = Config::parse(&ok).unwrap();
    let t = c.connections[0].points[0].transform;
    assert_eq!(t.scale.unwrap().factor, 0.1);
    assert_eq!(t.deadband, Some(Deadband::Percent(2.0)));
    assert_eq!(t.heartbeat.unwrap().as_secs(), 60);
    assert_eq!(t.stale_after.unwrap().as_secs(), 10);
    assert_eq!(c.connections[0].points[1].transform.bit, Some(3));

    for (point, needle) in [
        (
            "type: string, scale: { factor: 2 }",
            "scale needs a numeric type",
        ),
        ("type: float64, scale: { factor: 0 }", "not zero"),
        (
            "type: float64, deadband: { abs: 1, percent: 1 }",
            "either abs or percent",
        ),
        ("type: float64, deadband: {}", "set abs"),
        ("type: float64, deadband: { percent: 150 }", "percent"),
        ("type: float64, heartbeat_s: 0", "heartbeat_s 0"),
        ("type: int32, bit: 3", "declare type: bool"),
        ("type: bool, bit: 99", "bit 99"),
        (
            "type: bool, bit: 1, scale: { factor: 2 }",
            "cannot be combined",
        ),
    ] {
        let yaml = with(
            "{ path: counter, address: 'ramp', type: int32, interval_ms: 2000 }",
            &format!("{{ path: counter, address: 'ramp', {point} }}"),
        );
        let e = err(&yaml);
        assert!(e.contains(needle), "{point}: {e}");
    }
}

fn sparkplug(extra: &str) -> String {
    GOOD.replace("    type: mqtt-json\n", "    type: mqtt-sparkplug\n")
        .replace("    qos: 1\n", &format!("    qos: 1\n{extra}"))
}

#[test]
fn a_sparkplug_sink_gets_defaults_from_the_node() {
    use heptgon_config::model::SinkKind;
    let c = Config::parse(&sparkplug("")).unwrap();
    let s = &c.sinks[0];
    assert_eq!(s.kind, SinkKind::MqttSparkplug);
    let sp = s.sparkplug.as_ref().unwrap();
    assert_eq!(sp.group_id, "example-duisburg");
    assert_eq!(sp.edge_node_id, "edge-01");
    assert_eq!(sp.primary_host_id, None);
    assert_eq!(sp.rebirth_min_interval.as_secs(), 5);
    assert_eq!(s.qos, 1, "QoS 1 is the default for both sinks");
    assert!(Config::parse(GOOD).unwrap().sinks[0].sparkplug.is_none());
}

#[test]
fn sparkplug_keys_are_read() {
    let c = Config::parse(&sparkplug(
        "    group_id: plant-a\n    edge_node_id: gw7\n    primary_host_id: scada\n    rebirth_min_interval_s: 30\n",
    ))
    .unwrap();
    let sp = c.sinks[0].sparkplug.as_ref().unwrap();
    assert_eq!(
        (
            sp.group_id.as_str(),
            sp.edge_node_id.as_str(),
            sp.primary_host_id.as_deref()
        ),
        ("plant-a", "gw7", Some("scada"))
    );
    assert_eq!(sp.rebirth_min_interval.as_secs(), 30);
    assert_eq!(c.sinks[0].qos, 1);
}

#[test]
fn sparkplug_ids_must_be_topic_levels() {
    for (key, bad) in [
        ("group_id", "'a/b'"),
        ("group_id", "'a+'"),
        ("edge_node_id", "'#'"),
        ("edge_node_id", "''"),
        ("primary_host_id", "'x/y'"),
    ] {
        let e = err(&sparkplug(&format!("    {key}: {bad}\n")));
        assert!(e.contains(&format!("sinks[0].{key}")), "{key}={bad}: {e}");
        assert!(e.contains("topic level"), "{e}");
    }
    let e = err(&sparkplug("    rebirth_min_interval_s: 0\n"));
    assert!(
        e.contains("rebirth_min_interval_s 0 is out of range"),
        "{e}"
    );
}

#[test]
fn keys_of_the_other_sink_type_are_rejected_not_ignored() {
    for key in [
        "retain: true",
        "retained_refresh: false",
        "heartbeat_s: 10",
        "include_source_mapping: true",
    ] {
        let e = err(&sparkplug(&format!("    {key}\n")));
        assert!(e.contains("only valid for type mqtt-json"), "{key}: {e}");
    }
    for key in [
        "group_id: g",
        "edge_node_id: n",
        "primary_host_id: h",
        "rebirth_min_interval_s: 9",
    ] {
        let e = err(&with("    qos: 1\n", &format!("    qos: 1\n    {key}\n")));
        assert!(
            e.contains("only valid for type mqtt-sparkplug"),
            "{key}: {e}"
        );
    }
}

#[test]
fn unknown_sink_types_name_the_kinds() {
    let e = err(&with("type: mqtt-json", "type: mqtt-sp"));
    assert!(
        e.contains(
            "expected mqtt-json, mqtt-sparkplug, http-push, influxdb, postgresql, mssql, kafka, file, amqp or opcua-server"
        ),
        "{e}"
    );
}

#[test]
fn colliding_device_ids_are_rejected_for_sparkplug_only() {
    // Hierarchy [area, line, asset]: "a.b/c/d" and "a/b.c/d" are different assets with one device id.
    let two = |ty: &str| {
        GOOD.replace("type: mqtt-json", &format!("type: {ty}")).replace(
            "connections:\n",
            "connections:\n  - id: sim02\n    connector: sim\n    asset: mech.x/line1/cnc01\n    points:\n      - { path: a, address: 'ramp', type: int32 }\n  - id: sim03\n    connector: sim\n    asset: mech/x.line1/cnc01\n    points:\n      - { path: a, address: 'ramp', type: int32 }\n",
        )
    };
    let e = err(&two("mqtt-sparkplug"));
    assert!(
        e.contains("both become Sparkplug device id 'mech.x.line1.cnc01'"),
        "{e}"
    );
    assert!(
        Config::parse(&two("mqtt-json")).is_ok(),
        "the JSON sink has no device ids"
    );
}

#[test]
fn two_sparkplug_sinks_may_not_share_a_node_identity_on_one_broker() {
    let one = sparkplug("");
    let second = "  - id: sp2\n    type: mqtt-sparkplug\n    url: mqtts://broker.local:8883\n    queue: { overflow: drop_oldest }\nconnections:";
    let e = err(&one.replacen("connections:", second, 1));
    assert!(
        e.contains("same broker, group_id 'example-duisburg' and edge_node_id 'edge-01'"),
        "{e}"
    );
    let other = second.replace("queue:", "edge_node_id: edge-02\n    queue:");
    assert!(Config::parse(&one.replacen("connections:", &other, 1)).is_ok());
}

#[test]
fn a_replay_limit_below_the_point_rate_is_warned_about() {
    let base = include_str!("../../../examples/sim-demo.yaml");
    let with = |limit: &str| {
        let text = base.replace("replay_max_msgs_per_s: 10000", limit);
        Config::parse(&text).unwrap().replay_warnings()
    };
    assert!(with("replay_max_msgs_per_s: 10000").is_empty());
    assert!(with("replay_max_msgs_per_s: 0").is_empty());
    assert!(with("replay_max_msgs_per_s: 1")[0].contains("is below"));
}

#[test]
fn a_dataset_is_the_first_level_of_the_point() {
    let c = Config::parse(&with("path: counter", "dataset: motor, path: counter")).unwrap();
    let path = c.connections[0].points[1].path.to_string();
    assert_eq!(path, "motor/counter");
    for bad in ["a/b", "''", "'+'"] {
        let e = err(&with(
            "path: counter",
            &format!("dataset: {bad}, path: counter"),
        ));
        assert!(e.contains(".dataset"), "{bad}: {e}");
    }
}

#[test]
fn a_standby_names_another_gateway_and_a_sane_time() {
    let with_standby = |s: &str| with("node:\n", &format!("node:\n  standby: {s}\n"));
    let c = Config::parse(&with_standby("{ of: other }")).unwrap();
    let standby = c.node.standby.unwrap();
    assert_eq!(standby.takeover_after.as_secs(), 30);
    for bad in ["{ of: other, takeover_after_s: 5 }", "{ of: '+' }"] {
        assert!(err(&with_standby(bad)).contains("node.standby"), "{bad}");
    }
    let own = format!("{{ of: {} }}", c.node.id);
    assert!(err(&with_standby(&own)).contains("for itself"));
}

#[test]
fn the_aggregate_functions_are_named_when_one_is_unknown() {
    let yaml = |function: &str| {
        format!(
            "node: {{ id: n1, enterprise: e, site: s }}
sinks: [{{ id: j, type: mqtt-json, url: 'mqtt://localhost', queue: {{ overflow: drop_oldest }} }}]
connections:
  - id: c
    connector: sim
    asset: a
    points:
      - {{ path: x, address: counter, type: int16 }}
      - {{ path: y, type: float64, aggregate: {{ of: x, function: {function}, window_s: 60 }} }}
"
        )
    };
    for function in [
        "min", "max", "mean", "count", "stddev", "rms", "range", "delta",
    ] {
        Config::parse(&yaml(function)).unwrap();
    }
    let message = Config::parse(&yaml("median")).unwrap_err().to_string();
    assert!(
        message.contains("expected min, max, mean, count, stddev, rms, range or delta"),
        "{message}"
    );
}

#[test]
fn a_filter_needs_exactly_the_parameter_of_its_function() {
    let yaml = |point: &str| {
        format!(
            "node: {{ id: n1, enterprise: e, site: s }}
sinks: [{{ id: j, type: mqtt-json, url: 'mqtt://localhost', queue: {{ overflow: drop_oldest }} }}]
connections:
  - id: c
    connector: sim
    asset: a
    points:
      - {{ path: x, address: counter, type: int16 }}
      - {{ path: y, type: float64, {point} }}
"
        )
    };
    for filter in [
        "function: lowpass, tau_s: 10",
        "function: mean, samples: 2",
        "function: median, samples: 1000",
        "function: rate",
    ] {
        Config::parse(&yaml(&format!("filter: {{ of: x, {filter} }}"))).unwrap();
    }
    for point in [
        "filter: { of: x, function: mean, samples: 1 }",
        "filter: { of: x, function: mean, samples: 1001 }",
        "filter: { of: x, function: mean }",
        "filter: { of: x, function: lowpass, tau_s: 0 }",
        "filter: { of: x, function: lowpass, tau_s: 86401 }",
        "filter: { of: x, function: lowpass }",
        "filter: { of: x, function: rate, samples: 5 }",
        "filter: { of: x, function: lowpass, tau_s: 5, samples: 5 }",
        "filter: { of: x, function: fir }",
        "filter: { of: nothing, function: rate }",
        "address: counter, filter: { of: x, function: rate }",
    ] {
        assert!(Config::parse(&yaml(point)).is_err(), "{point}");
    }
}

#[test]
fn derived_points_build_on_each_other_but_never_in_a_circle() {
    let yaml = |first: &str, second: &str| {
        format!(
            "node: {{ id: n1, enterprise: e, site: s }}
sinks: [{{ id: j, type: mqtt-json, url: 'mqtt://localhost', queue: {{ overflow: drop_oldest }} }}]
connections:
  - id: c1
    connector: sim
    asset: a
    points:
      - {{ path: x, address: counter, type: int16 }}
      - {{ path: a, type: float64, {first} }}
  - id: c2
    connector: sim
    asset: b
    points:
      - {{ path: b, type: float64, {second} }}
"
        )
    };
    Config::parse(&yaml("expression: 'x + 1'", "expression: '[c1:a] + 1'")).unwrap();
    Config::parse(&yaml(
        "expression: '[c2:b] + 1'",
        "expression: '[c1:x] + 1'",
    ))
    .unwrap();
    for (first, second) in [
        ("expression: 'a + 1'", "expression: '[c1:x]'"),
        ("expression: '[c2:b] + x'", "expression: '[c1:a]'"),
        (
            "filter: { of: 'c2:b', function: rate }",
            "aggregate: { of: 'c1:a', function: mean, window_s: 5 }",
        ),
    ] {
        let message = Config::parse(&yaml(first, second)).unwrap_err().to_string();
        assert!(message.contains("cycle"), "{first} / {second}: {message}");
    }
}

const PROCESSED: &str = "
node: { id: n1, enterprise: e, site: s }
sinks: [{ id: j, type: mqtt-json, url: 'mqtt://localhost', queue: { overflow: drop_oldest } }]
connections:
  - id: press
    connector: sim
    asset: a
    points:
      - { path: temp, address: counter, type: int16 }
      - { path: hot, type: bool, expression: '[health/score] > 50' }
    processors:
      - id: health
        path: /usr/lib/heptgon/plugins/health
        settings: { threshold: '80' }
        inputs: [temp, 'meter:power']
        outputs:
          - { path: health/score, type: float64 }
          - { path: health/note, type: string }
  - id: meter
    connector: sim
    asset: m
    points:
      - { path: power, address: counter, type: int16 }
";

#[test]
fn a_processor_gives_points_of_its_connection() {
    let config = Config::parse(PROCESSED).unwrap();
    let press = &config.connections[0];
    let processor = &press.processors[0];
    assert_eq!(processor.interval, std::time::Duration::from_secs(1));
    assert_eq!(processor.inputs.len(), 2);
    let points: Vec<String> = press.points.iter().map(|p| p.path.to_string()).collect();
    assert_eq!(points, ["temp", "hot", "health/score", "health/note"]);
    assert_eq!(press.points[2].address, "processor:health");
}

#[test]
fn a_processor_that_cannot_work_is_refused() {
    for (from, to, why) in [
        (
            "inputs: [temp, 'meter:power']",
            "inputs: []",
            "1 to 256 inputs",
        ),
        (
            "inputs: [temp, 'meter:power']",
            "inputs: [nothing]",
            "nothing",
        ),
        (
            "inputs: [temp, 'meter:power']",
            "inputs: [health/note]",
            "cycle",
        ),
        ("inputs: [temp, 'meter:power']", "inputs: [hot]", "cycle"),
        (
            "path: /usr/lib/heptgon/plugins/health",
            "path: health",
            "absolute",
        ),
        ("path: health/note", "path: temp", "duplicate point"),
        (
            "id: health\n",
            "id: health\n        interval_ms: 50\n",
            "interval_ms",
        ),
        ("settings: { threshold: '80' }", "sha256: abc", "64 hex"),
    ] {
        let yaml = PROCESSED.replacen(from, to, 1);
        assert_ne!(yaml, PROCESSED, "{from}");
        let message = Config::parse(&yaml).unwrap_err().to_string();
        assert!(message.contains(why), "{to}: {message}");
    }
}

const PUSH: &str = "\
node: { id: n1, enterprise: e, site: s, hierarchy: [line, asset] }
sinks:
  - id: push
    type: http-push
    url: https://ingest.example.com/v1/data?site=a
    password: ${env:PUSH_TOKEN}
    queue: { overflow: drop_oldest }
connections:
  - id: c1
    connector: sim
    asset: l1/a1
    points: [ { path: x, address: sine, type: float64 } ]
";

#[test]
fn a_push_sink_takes_a_url_with_a_path_and_a_token() {
    let c = Config::parse(PUSH).unwrap();
    let sink = &c.sinks[0];
    assert_eq!(sink.kind, SinkKind::HttpPush);
    assert_eq!(
        (sink.url.host.as_str(), sink.url.port),
        ("ingest.example.com", 443)
    );
    assert!(sink.url.tls && !sink.retain);
    let http = sink.http.as_ref().unwrap();
    assert_eq!(
        (http.path.as_str(), http.batch_max),
        ("/v1/data?site=a", 100)
    );

    let bare = PUSH
        .replace(
            "https://ingest.example.com/v1/data?site=a",
            "http://10.0.0.1:8088",
        )
        .replace("    password: ${env:PUSH_TOKEN}\n", "");
    let sink = &Config::parse(&bare).unwrap().sinks[0];
    assert_eq!((sink.url.port, sink.url.tls), (8088, false));
    assert_eq!(sink.http.as_ref().unwrap().path, "/");
}

#[test]
fn a_push_sink_refuses_what_it_cannot_do() {
    for (from, to, why) in [
        (
            "https://",
            "http://",
            "credentials are only sent over https://",
        ),
        (
            "https://",
            "mqtts://",
            "expected a URL like https://host/path",
        ),
        (
            "ingest.example.com",
            "u:p@ingest.example.com",
            "must not be part of the URL",
        ),
        (
            "    queue:",
            "    qos: 1\n    queue:",
            "qos is not used by type http-push",
        ),
        (
            "    queue:",
            "    retain: true\n    queue:",
            "retain is not used",
        ),
        (
            "    queue:",
            "    batch_max: 0\n    queue:",
            "batch_max 0 is out of range",
        ),
    ] {
        let e = err(&PUSH.replace(from, to));
        assert!(e.contains(why), "{from} -> {to}: {e}");
    }
    let e = err(&with("    qos: 1\n", "    qos: 1\n    batch_max: 5\n"));
    assert!(e.contains("batch_max is not used by an MQTT sink"), "{e}");
}

#[test]
fn database_outputs_take_their_urls() {
    let influx = PUSH
        .replace("type: http-push", "type: influxdb")
        .replace("/v1/data?site=a", "/api/v2/write?org=o&bucket=b");
    let sink = &Config::parse(&influx).unwrap().sinks[0];
    assert_eq!(sink.kind, SinkKind::InfluxDb);
    assert_eq!(sink.http.as_ref().unwrap().batch_max, 500);
    let e = err(&influx.replace("/api/v2/write?org=o&bucket=b", ""));
    assert!(e.contains("expected the write URL"), "{e}");

    let pg = PUSH
        .replace("type: http-push", "type: postgresql")
        .replace(
            "https://ingest.example.com/v1/data?site=a",
            "postgresql://db.local/plant",
        )
        .replace("    queue:", "    username: heptgon\n    queue:");
    let sink = &Config::parse(&pg).unwrap().sinks[0];
    assert_eq!((sink.url.port, sink.url.tls), (5432, true));
    let db = sink.database.as_ref().unwrap();
    assert_eq!(
        (db.name.as_str(), db.table.as_str()),
        ("plant", "heptgon_samples")
    );
    let plain = pg.replace("/plant", "/plant?sslmode=disable");
    assert!(!Config::parse(&plain).unwrap().sinks[0].url.tls);

    for (from, to, why) in [
        ("    username: heptgon\n", "", "username is required"),
        ("/plant", "", "expected a URL like postgresql://"),
        ("/plant", "/plant?sslmode=allow", "only option is sslmode"),
        (
            "    queue:",
            "    table: 'x; drop'\n    queue:",
            "lower case letters",
        ),
        (
            "    queue:",
            "    retain: true\n    queue:",
            "retain is not used by type postgresql",
        ),
    ] {
        let e = err(&pg.replace(from, to));
        assert!(e.contains(why), "{from} -> {to}: {e}");
    }
}

#[test]
fn a_sql_server_output_takes_a_database_url_and_a_login() {
    let ms = PUSH
        .replace("type: http-push", "type: mssql")
        .replace(
            "https://ingest.example.com/v1/data?site=a",
            "mssql://db.local/plant",
        )
        .replace("    queue:", "    username: heptgon\n    queue:");
    let sink = &Config::parse(&ms).unwrap().sinks[0];
    assert_eq!(sink.kind, SinkKind::Mssql);
    assert_eq!((sink.url.port, sink.url.tls), (1433, true));
    assert_eq!(sink.database.as_ref().unwrap().name, "plant");
    for (from, to, why) in [
        ("    username: heptgon\n", "", "username is required"),
        (
            "/plant",
            "",
            "expected a URL like mssql://host:1433/database",
        ),
        (
            "    queue:",
            "    client_cert_file: a.pem\n    client_key_file: a.key\n    queue:",
            "client_cert_file is not used by type mssql",
        ),
    ] {
        let e = err(&ms.replace(from, to));
        assert!(e.contains(why), "{from} -> {to}: {e}");
    }
}

#[test]
fn a_file_output_takes_a_folder_or_a_bucket() {
    let folder = PUSH
        .replace("type: http-push", "type: file")
        .replace(
            "https://ingest.example.com/v1/data?site=a",
            "file:///var/lib/heptgon/export",
        )
        .replace("    password: ${env:PUSH_TOKEN}\n", "");
    let sink = &Config::parse(&folder).unwrap().sinks[0];
    let file = sink.file.as_ref().unwrap();
    assert_eq!((file.parquet, file.rotate.as_secs()), (false, 300));

    let s3 = folder
        .replace(
            "file:///var/lib/heptgon/export",
            "s3://plant-data/raw/line1/",
        )
        .replace(
            "    queue:",
            "    format: parquet\n    rotate_s: 60\n    region: eu-central-1\n    \
             username: AKIA\n    password: ${env:HOME}\n    queue:",
        );
    let sink = &Config::parse(&s3).unwrap().sinks[0];
    assert_eq!(sink.url.host, "s3.eu-central-1.amazonaws.com");
    assert!(sink.url.tls);
    assert_eq!(
        sink.file.as_ref().unwrap().target,
        heptgon_config::model::FileSinkTarget::S3 {
            region: "eu-central-1".into(),
            bucket: "plant-data".into(),
            prefix: "raw/line1".into(),
        }
    );
    for (from, to, why) in [
        ("    region: eu-central-1\n", "", "region is required"),
        ("    username: AKIA\n", "", "access key id"),
        ("raw/line1/", "../x", "expected s3://bucket"),
        ("rotate_s: 60", "rotate_s: 1", "out of range"),
        ("format: parquet", "format: xlsx", "expected csv or parquet"),
        (
            "    queue:",
            "    s3_endpoint: host\n    queue:",
            "like https://host:9000",
        ),
        (
            "    queue:",
            "    table: x\n    queue:",
            "only valid for type postgresql",
        ),
    ] {
        let e = err(&s3.replace(from, to));
        assert!(e.contains(why), "{from} -> {to}: {e}");
    }
    let e = err(&folder.replace("file:///var/lib/heptgon/export", "file://export"));
    assert!(e.contains("expected a folder"), "{e}");
    let e = err(&with("    qos: 1\n", "    qos: 1\n    format: csv\n"));
    assert!(e.contains("format is only valid for type file"), "{e}");
}

#[test]
fn an_amqp_output_takes_a_broker_a_virtual_host_and_an_exchange() {
    let amqp = PUSH
        .replace("type: http-push", "type: amqp")
        .replace(
            "https://ingest.example.com/v1/data?site=a",
            "amqps://broker",
        )
        .replace("    queue:", "    username: u\n    queue:");
    let sink = &Config::parse(&amqp).unwrap().sinks[0];
    assert_eq!((sink.url.port, sink.url.tls), (5671, true));
    let settings = sink.amqp.as_ref().unwrap();
    assert_eq!(
        (settings.vhost.as_str(), settings.exchange.as_str()),
        ("/", "amq.topic")
    );
    let named = amqp
        .replace("amqps://broker", "amqps://broker:7000/plant")
        .replace("    queue:", "    exchange: uns\n    queue:");
    let sink = &Config::parse(&named).unwrap().sinks[0];
    assert_eq!(sink.url.port, 7000);
    assert_eq!(sink.amqp.as_ref().unwrap().vhost, "plant");
    for (from, to, why) in [
        ("amqps://", "amqp://", "only sent over amqps://"),
        ("    username: u\n", "", "together"),
        (
            "amqps://broker",
            "amqps://broker/a/b",
            "expected a URL like amqps://",
        ),
        (
            "    queue:",
            "    qos: 1\n    queue:",
            "qos is not used by type amqp",
        ),
    ] {
        let e = err(&amqp.replace(from, to));
        assert!(e.contains(why), "{from} -> {to}: {e}");
    }
    let e = err(&with("    qos: 1\n", "    qos: 1\n    exchange: x\n"));
    assert!(e.contains("exchange is only valid for type amqp"), "{e}");
}

#[test]
fn a_kafka_output_takes_one_broker_a_topic_and_a_login() {
    let plain = PUSH
        .replace("type: http-push", "type: kafka")
        .replace(
            "https://ingest.example.com/v1/data?site=a",
            "kafka://broker",
        )
        .replace("    password: ${env:PUSH_TOKEN}\n", "");
    let sink = &Config::parse(&plain).unwrap().sinks[0];
    assert_eq!(sink.kind, SinkKind::Kafka);
    assert_eq!((sink.url.port, sink.url.tls), (9092, false));
    let kafka = sink.kafka.as_ref().unwrap();
    assert_eq!((kafka.topic.as_str(), kafka.batch_max), ("heptgon", 500));

    let secure = plain
        .replace("kafka://broker", "kafkas://broker:9093")
        .replace(
            "    queue:",
            "    topic: plant.uns\n    sasl: scram-sha-512\n    username: u\n    \
         password: ${env:HOME}\n    queue:",
        );
    let sink = &Config::parse(&secure).unwrap().sinks[0];
    assert_eq!((sink.url.port, sink.url.tls), (9093, true));
    assert_eq!(
        sink.kafka.as_ref().unwrap().sasl,
        heptgon_config::model::SaslMechanism::ScramSha512
    );

    for (from, to, why) in [
        (
            "kafkas://broker:9093",
            "kafka://broker",
            "only sent over kafkas://",
        ),
        ("broker:9093", "a:9092,b:9092", "one broker"),
        ("plant.uns", "a/b", "letters, digits"),
        ("scram-sha-512", "gssapi", "expected plain"),
        ("    password: ${env:HOME}\n", "", "password is required"),
        ("    username: u\n", "", "sasl needs a username"),
        (
            "    queue:",
            "    qos: 1\n    queue:",
            "qos is not used by type kafka",
        ),
        (
            "    queue:",
            "    table: x\n    queue:",
            "only valid for type postgresql or mssql",
        ),
    ] {
        let e = err(&secure.replace(from, to));
        assert!(e.contains(why), "{from} -> {to}: {e}");
    }
    let e = err(&with("    qos: 1\n", "    qos: 1\n    topic: x\n"));
    assert!(e.contains("topic is only valid for type kafka"), "{e}");
}

/// The daemon logs the message, and a support bundle holds it.
#[test]
fn a_syntax_error_does_not_quote_the_text() {
    for broken in [
        "node:\n  id: a\n  password: hunter2\n :: [\n",
        "password: hunter2\nnode: {id: [}\n",
        "node: \"hunter2\n",
        "node: {id: gw}\nnode: hunter2\n",
        "password: hunter2\nnode: *none\n",
        "password: hunter2\n\tnode: x\n",
    ] {
        let message = err(broken);
        assert!(!message.contains("hunter2"), "{message}");
    }
}

#[test]
fn the_problems_of_a_config_are_not_listed_without_end() {
    let sinks = "  - { id: a, type: nothing, url: x }\n".repeat(1_000);
    let yaml =
        format!("node: {{ id: n, enterprise: e, site: s }}\nsinks:\n{sinks}connections: []\n");
    let text = err(&yaml);
    assert!(text.lines().count() > 3, "{text}");
    assert!(
        text.lines().count() <= 110,
        "{} lines",
        text.lines().count()
    );
}

#[test]
fn a_point_whose_topic_would_be_too_long_is_refused_by_the_check() {
    let path = vec!["p".repeat(64); 8].join("/");
    let e = err(&with("path: counter", &format!("path: {path}")));
    assert!(e.contains("topic") && e.contains("512"), "{e}");
}

#[test]
fn a_password_typed_without_a_space_is_not_repeated() {
    let e = err(&with(
        "password: ${env:BROKER_PASSWORD}",
        "opts: { password:hunter2 }",
    ));
    assert!(!e.contains("hunter2"), "{e}");
    let e = err(&with("username: heptgon", "password:hunter2: x"));
    assert!(!e.contains("hunter2"), "{e}");
}

#[test]
fn a_type_that_sparkplug_cannot_carry_is_refused_with_that_sink() {
    let e = err(&sparkplug("").replace(
        "type: int32, interval_ms",
        "type: 'array<bytes>', interval_ms",
    ));
    assert!(e.contains("Sparkplug") && e.contains("array<bytes>"), "{e}");
}

#[test]
fn a_password_over_mqtt_to_another_host_is_refused_unless_allowed() {
    let tls = "mqtts://broker.local:8883";
    // `GOOD` has a sink with a password.
    let refused = err(&with(tls, "mqtt://broker.local:1883"));
    assert!(refused.contains("sinks[0].url"), "{refused}");
    assert!(refused.contains("allow_password_without_tls"), "{refused}");
    for loopback in ["mqtt://localhost", "mqtt://127.0.0.1:1883", "mqtt://[::1]"] {
        let c = Config::parse(&with(tls, loopback)).unwrap();
        assert!(c.plaintext_password_warnings().is_empty(), "{loopback}");
    }
    let allowed = with(
        tls,
        "mqtt://broker.local:1883\n    allow_password_without_tls: true",
    );
    let found = Config::parse(&allowed)
        .unwrap()
        .plaintext_password_warnings();
    assert!(found[0].contains("sink 'json-uns'"), "{found:?}");
    assert!(found[0].contains("without TLS"), "{found:?}");
}

#[test]
fn an_ingest_password_over_mqtt_is_refused_unless_allowed() {
    let ingest = |block: &str, address: &str| {
        with(
            "connections:\n",
            &format!(
                "connections:\n  - id: in1\n    connector: {block}\n    asset: mech/line1/in\n    \
                 {block}: {{ url: 'mqtt://plant', username: u, password: '${{env:P}}'{address} }}\n    \
                 points:\n      - {{ path: t, address: 't', type: float64 }}\n"
            ),
        )
    };
    for (block, more) in [
        ("mqtt", ""),
        ("sparkplug", ", group_id: g, edge_node_id: e"),
    ] {
        let refused = err(&ingest(block, more));
        let path = format!("connections[0].{block}.url");
        assert!(refused.contains(&path), "{refused}");
        let allowed = ingest(block, &format!("{more}, allow_password_without_tls: true"));
        let found = Config::parse(&allowed)
            .unwrap()
            .plaintext_password_warnings();
        assert!(found[0].contains("connection 'in1'"), "{found:?}");
    }
}

#[test]
fn a_metrics_token_file_is_optional_and_not_the_api_token_file() {
    let none = Config::parse(GOOD).unwrap();
    assert_eq!(none.node.api.metrics_token_file, None);
    let api = |a: &str| with("  hierarchy:", &format!("  api: {a}\n  hierarchy:"));
    let c = Config::parse(&api("{ metrics_token_file: /etc/heptgon/metrics-token }")).unwrap();
    assert_eq!(
        c.node.api.metrics_token_file.as_deref().unwrap().to_str(),
        Some("/etc/heptgon/metrics-token")
    );
    let same = err(&api("{ token_file: /run/t, metrics_token_file: /run/t }"));
    assert!(same.contains("node.api.metrics_token_file"), "{same}");
}

#[test]
fn alarm_limits_of_a_point_are_read_with_their_defaults() {
    let yaml = with("unit: rpm }", "unit: rpm, alarm: { high: 80, low: 10 } }");
    let config = Config::parse(&yaml).unwrap();
    let limits = config.connections[0].points[0].transform.limits.unwrap();
    assert_eq!((limits.high, limits.low), (Some(80.0), Some(10.0)));
    assert_eq!((limits.hysteresis, limits.severity), (0.0, 500));
}

#[test]
fn alarm_limits_that_make_no_sense_are_refused() {
    for (alarm, why) in [
        ("{}", "set high, low or both"),
        ("{ high: 1, low: 2 }", "high must be above low"),
        (
            "{ high: 1, hysteresis: -1 }",
            "hysteresis must not be negative",
        ),
        ("{ high: 1, severity: 0 }", "severity must be 1 to 1000"),
        ("{ high: .nan }", "high and low must be finite numbers"),
    ] {
        let message = err(&with(
            "unit: rpm }",
            &format!("unit: rpm, alarm: {alarm} }}"),
        ));
        assert!(message.contains(why), "{alarm}: {message}");
    }
}

#[test]
fn a_notify_webhook_is_read_and_a_token_needs_https() {
    let with_notify = |notify: &str| {
        with(
            "  hierarchy: [area, line, asset]",
            &format!("  hierarchy: [area, line, asset]\n  notify: {notify}"),
        )
    };
    let config = Config::parse(&with_notify("{ url: 'https://hooks.example/x?a=1' }")).unwrap();
    let notify = config.node.notify.unwrap();
    assert_eq!(notify.after.as_secs(), 60);
    let hook = notify.webhook.unwrap();
    assert_eq!((hook.url.port, hook.path.as_str()), (443, "/x?a=1"));
    for (notify, why) in [
        (
            "{ url: 'ftp://x' }",
            "expected a URL like https://host/path",
        ),
        ("{ url: 'https://x', after_s: 5 }", "expected 10 to 86400"),
        (
            "{ url: 'http://hooks.example', token: '${env:T}' }",
            "a token goes only over https",
        ),
    ] {
        let message = err(&with_notify(notify));
        assert!(message.contains(why), "{notify}: {message}");
    }
}

#[test]
fn a_notify_mail_server_is_protected_unless_it_is_this_host() {
    use heptgon_config::model::SmtpSecurity;

    let mail = |url: &str, rest: &str| {
        with(
            "  hierarchy: [area, line, asset]",
            &format!(
                "  hierarchy: [area, line, asset]\n  notify: {{ email: {{ url: '{url}', {rest} }} }}"
            ),
        )
    };
    let ok = "from: gw@example.com, to: [ops@example.com]";
    for (url, port, security) in [
        ("smtps://mail.example", 465, SmtpSecurity::Tls),
        ("smtp://mail.example", 587, SmtpSecurity::StartTls),
        ("smtp://127.0.0.1:2525", 2525, SmtpSecurity::Plain),
    ] {
        let config = Config::parse(&mail(url, ok)).unwrap();
        let email = config.node.notify.unwrap().email.unwrap();
        assert_eq!((email.port, email.security), (port, security), "{url}");
    }
    for (rest, why) in [
        (
            "from: gw, to: [ops@example.com]",
            "from is not a mail address",
        ),
        (
            "from: gw@example.com, to: []",
            "to needs one or more mail addresses",
        ),
        (
            "from: gw@example.com, to: ['a@b.c> x']",
            "to needs one or more mail addresses",
        ),
        (
            "from: gw@example.com, to: [a@b.c], username: u",
            "set username and password together",
        ),
    ] {
        let message = err(&mail("smtps://mail.example", rest));
        assert!(message.contains(why), "{rest}: {message}");
    }
    let message = err(&mail("https://mail.example", ok));
    assert!(
        message.contains("expected a URL like smtps://"),
        "{message}"
    );
}

#[test]
fn an_opcua_server_output_takes_an_address_a_user_and_its_certificate() {
    let server = PUSH
        .replace("type: http-push", "type: opcua-server")
        .replace(
            "https://ingest.example.com/v1/data?site=a",
            "opc.tcp://192.0.2.10",
        );
    let server = server.replace("    password: ${env:PUSH_TOKEN}\n", "");
    let e = err(&server);
    for key in [
        "username",
        "password",
        "server_cert_file",
        "server_key_file",
    ] {
        assert!(e.contains(&format!("{key} is required")), "{key}: {e}");
    }
    let full = server.replace(
        "    queue:",
        "    username: reader\n    password: ${env:OPCUA_PASSWORD}\n    server_cert_file: /c.pem\n    server_key_file: /k.pem\n    queue:",
    );
    let sink = &Config::parse(&full).unwrap().sinks[0];
    assert_eq!(sink.url.port, 4840);
    let settings = sink.opcua_server.as_ref().unwrap();
    assert!(settings.application_uri.starts_with("urn:heptgon:"));
    assert_eq!(settings.batch_max, 500);
    let e = err(&full.replace("    queue:", "    ca_file: /ca.pem\n    queue:"));
    assert!(
        e.contains("ca_file is not used by type opcua-server"),
        "{e}"
    );
    let e = err(&full.replace("opc.tcp://192.0.2.10", "opc.tcp://192.0.2.10/path"));
    assert!(e.contains("opc.tcp://"), "{e}");
    let e = err(&with(
        "    qos: 1\n",
        "    qos: 1\n    server_cert_file: /c.pem\n",
    ));
    assert!(e.contains("only valid for type opcua-server"), "{e}");
}
