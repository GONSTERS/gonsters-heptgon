//! Per-connector option blocks (FR-C06, ADR-0016).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use heptgon_config::Config;
use heptgon_config::model::{ConnectorKind, ModbusTransport, OpcUaAuth, Parity};

const HEAD: &str = "\
node: { id: edge-01, enterprise: example, site: duisburg, hierarchy: [area, line, asset] }
sinks:
  - { id: json-uns, type: mqtt-json, url: 'mqtt://broker.local:1883', queue: { overflow: drop_oldest } }
connections:
";

fn cfg(conn: &str) -> String {
    format!("{HEAD}{conn}")
}

fn err(conn: &str) -> String {
    Config::parse(&cfg(conn))
        .expect_err("should be rejected")
        .to_string()
}

const MODBUS: &str = "  - id: m1
    connector: modbus
    asset: mech/line1/plc
    interval_ms: 1000
    modbus: { transport: tcp, host: 10.0.0.5, byte_order: big, word_order: big, address_base: 0 }
    points:
      - { path: temp, address: 'hr:100', type: float32 }
";

#[test]
fn modbus_tcp_loads_with_defaults() {
    let c = Config::parse(&cfg(MODBUS)).unwrap();
    let m = c.connections[0].modbus.clone().unwrap();
    assert_eq!(c.connections[0].connector, ConnectorKind::Modbus);
    assert!(matches!(
        m.transport,
        ModbusTransport::Tcp { port: 502, .. }
    ));
    assert_eq!((m.unit_id, m.max_registers_per_read), (1, 125));
}

#[test]
fn modbus_requires_explicit_orders_and_base() {
    for key in [
        "byte_order: big, ",
        "word_order: big, ",
        ", address_base: 0",
    ] {
        let e = err(&MODBUS.replace(key, ""));
        assert!(e.contains("is required"), "{key}: {e}");
    }
    assert!(err(&MODBUS.replace("address_base: 0", "address_base: 2")).contains("expected 0 or 1"));
}

#[test]
fn modbus_rules() {
    let e = err(&MODBUS.replace("transport: tcp, host: 10.0.0.5,", "transport: tcp,"));
    assert!(e.contains("host is required"), "{e}");
    let e = err(&MODBUS.replace("host: 10.0.0.5,", "host: 10.0.0.5, device: /dev/ttyS0,"));
    assert!(e.contains("belong to transport rtu"), "{e}");
    let e = err(&MODBUS.replace("address_base: 0", "address_base: 0, unit_id: 248"));
    assert!(e.contains("0 to 247"), "{e}");
    let e = err(&MODBUS.replace(
        "address_base: 0",
        "address_base: 0, max_registers_per_read: 126",
    ));
    assert!(e.contains("1 to 125"), "{e}");
    let rtu = MODBUS.replace(
        "transport: tcp, host: 10.0.0.5,",
        "transport: rtu, device: /dev/ttyUSB0, baud: 9600, parity: none,",
    );
    let c = Config::parse(&cfg(&rtu)).unwrap();
    assert!(matches!(
        c.connections[0].modbus.as_ref().unwrap().transport,
        ModbusTransport::Rtu { baud: 9600, .. }
    ));
}

#[test]
fn block_of_another_connector_is_rejected() {
    let e = err(&MODBUS.replace("    points:", "    s7: { host: 10.0.0.9 }\n    points:"));
    assert!(e.contains("belongs to connector 's7'"), "{e}");
    let e = err(&MODBUS.replace("    modbus: {", "    x: 1\n    modbus: {"));
    assert!(e.contains("x"), "{e}");
}

#[test]
fn connector_without_its_block_is_rejected() {
    for k in [
        "modbus",
        "mqtt",
        "sparkplug",
        "plugin",
        "opcua",
        "s7",
        "slmp",
        "mbus",
        "hostlink",
        "mewtocol",
        "http",
        "file",
        "mtconnect",
        "dnp3",
        "snmp",
        "bacnet",
        "iec104",
        "ads",
        "eip",
        "fins",
    ] {
        let conn = format!(
            "  - id: c\n    connector: {k}\n    asset: a/b/c\n    interval_ms: 1000\n    points:\n      - {{ path: p, address: 'x', type: int32 }}\n"
        );
        let e = err(&conn);
        assert!(e.contains(&format!("needs a '{k}:' block")), "{k}: {e}");
    }
}

#[test]
fn slmp_defaults_and_checks() {
    let conn = "  - id: m\n    connector: slmp\n    asset: a/b/c\n    interval_ms: 1000\n    slmp: { host: plc.local, port: 5007 }\n    points:\n      - { path: p, address: 'D100', type: int16 }\n";
    let s = Config::parse(&cfg(conn)).unwrap().connections[0]
        .slmp
        .clone()
        .unwrap();
    assert_eq!(
        (s.network, s.station, s.module_io, s.xy_octal),
        (0, 255, 1023, false)
    );
    let e = err(&conn.replace(", port: 5007", ""));
    assert!(e.contains("port"), "{e}");
    let e = err(&conn.replace("port: 5007", "port: 5007, xy_radix: dec"));
    assert!(e.contains("not hex or octal"), "{e}");
}

#[test]
fn snmp_credentials_must_be_references_and_match_the_version() {
    let conn = "  - id: u\n    connector: snmp\n    asset: a/b/c\n    interval_ms: 1000\n    snmp: { host: ups, username: ro, auth_password: '${env:A}' }\n    points:\n      - { path: p, address: '1.3.6.1', type: int32 }\n";
    Config::parse(&cfg(conn)).unwrap();
    let e = err(&conn.replace("'${env:A}'", "hunter2hunter2"));
    assert!(
        !e.contains("hunter2"),
        "a plain secret is never echoed: {e}"
    );
    assert!(err(&conn.replace("username: ro, ", "")).contains("username"));
    assert!(err(&conn.replace("host: ups", "host: ups, version: v2c")).contains("v3"));
    assert!(err(&conn.replace("host: ups", "host: ups, version: v1")).contains("v3 or v2c"));
}

#[test]
fn s7_defaults_and_ranges() {
    let conn = "  - id: s\n    connector: s7\n    asset: a/b/c\n    interval_ms: 1000\n    s7: { host: plc.local }\n    points:\n      - { path: p, address: 'DB1.DBD0', type: float32 }\n";
    let s = Config::parse(&cfg(conn)).unwrap().connections[0]
        .s7
        .clone()
        .unwrap();
    assert_eq!((s.port, s.rack, s.slot, s.pdu_size), (102, 0, 1, 480));
    assert!(
        err(&conn.replace("host: plc.local", "host: plc.local, pdu_size: 100"))
            .contains("240 to 960")
    );
    assert!(err(&conn.replace("host: plc.local", "host: plc.local, rack: 9")).contains("0 to 7"));
}

const OPCUA: &str = "  - id: o
    connector: opcua
    asset: a/b/c
    interval_ms: 1000
    opcua: { endpoint: 'opc.tcp://srv:4840' }
    points:
      - { path: p, address: 'ns=2;s=Temp', type: float64 }
";

#[test]
fn opcua_security_rules() {
    let c = Config::parse(&cfg(OPCUA)).unwrap();
    assert_eq!(
        c.connections[0].opcua.as_ref().unwrap().auth,
        OpcUaAuth::Anonymous
    );
    let e = err(&OPCUA.replace("4840' }", "4840', security_policy: basic256sha256 }"));
    assert!(e.contains("go together"), "{e}");
    let e = err(&OPCUA.replace(
        "4840' }",
        "4840', security_policy: basic256sha256, security_mode: sign_and_encrypt }",
    ));
    assert!(
        e.contains("client_certificate is required") && e.contains("trust_store is required"),
        "{e}"
    );
    let e = err(&OPCUA.replace(
        "4840' }",
        "4840', auth: user, username: bob, password: hunter2 }",
    ));
    assert!(!e.contains("hunter2"), "secret leaked: {e}");
    let ok = Config::parse(&cfg(&OPCUA.replace(
        "4840' }",
        "4840', auth: user, username: bob, password: '${env:OPC_PW}' }",
    )))
    .unwrap();
    assert!(matches!(
        ok.connections[0].opcua.as_ref().unwrap().auth,
        OpcUaAuth::User { .. }
    ));
}

const MQTT: &str = "  - id: i
    connector: mqtt
    asset: a/b/c
    interval_ms: 1000
    mqtt: { url: 'mqtt://src.local:1883' }
    points:
      - { path: t, address: 'plant/line1/temp|/value', type: float64 }
      - { path: u, address: 'plant/line1/temp', type: float64 }
";

#[test]
fn mqtt_ingest_topics_and_loop_prevention() {
    let c = Config::parse(&cfg(MQTT)).unwrap();
    assert_eq!(
        c.connections[0].mqtt.as_ref().unwrap().topics,
        ["plant/line1/temp"]
    );
    let e = err(&MQTT.replace("plant/line1/temp|/value", "example/site/x"));
    assert!(e.contains("own namespace"), "{e}");
    let e = err(&MQTT.replace("plant/line1/temp|/value", "spBv1.0/g/DDATA/n/d"));
    assert!(e.contains("own namespace"), "{e}");
    let e = err(&MQTT.replace("plant/line1/temp|/value", "#"));
    assert!(e.contains("own namespace"), "{e}");
    Config::parse(&cfg(&MQTT
        .replace("{ url:", "{ allow_own_namespace: true, url:")
        .replace("plant/line1/temp|/value", "example/x")))
    .unwrap();
    let e = err(&MQTT.replace("plant/line1/temp|/value", "a/#/b"));
    assert!(e.contains("valid MQTT topic filter"), "{e}");
    let e = err(&MQTT.replace("|/value", "|value"));
    assert!(e.contains("JSON pointer"), "{e}");
}

const SPARKPLUG: &str = "  - id: i
    connector: sparkplug
    asset: hall/line1/press
    sparkplug: { url: 'mqtt://src.local:1883', group_id: plant, edge_node_id: press1 }
    points:
      - { path: temp, address: 'drive|Motor/Temp', type: float64 }
";

#[test]
fn sparkplug_ingest_addresses_and_loop_prevention() {
    Config::parse(&cfg(SPARKPLUG)).unwrap();
    let e = err(&SPARKPLUG.replace("drive|Motor/Temp", "a/b|x"));
    assert!(e.contains("device|metric"), "{e}");
    let e = err(&SPARKPLUG.replace("group_id: plant", "group_id: 'a+b'"));
    assert!(e.contains("topic level"), "{e}");
    let with_sink = cfg(SPARKPLUG).replace(
        "sinks:\n",
        "sinks:\n  - { id: spb, type: mqtt-sparkplug, url: 'mqtt://broker.local:1883', group_id: plant, edge_node_id: press1, queue: { overflow: drop_oldest } }\n",
    );
    let e = Config::parse(&with_sink).unwrap_err().to_string();
    assert!(e.contains("would loop"), "{e}");
}

const PLUGIN: &str = "  - id: i
    connector: plugin
    asset: hall/line1/press
    plugin: { path: /usr/lib/heptgon/plugins/sample, secrets: { key: '${env:PLUGIN_KEY}' } }
    points:
      - { path: temp, address: 'ramp', type: float64 }
";

#[test]
fn a_plugin_needs_an_absolute_path_and_secret_references() {
    Config::parse(&cfg(PLUGIN)).unwrap();
    let e = err(&PLUGIN.replace("path: /usr", "path: usr"));
    assert!(e.contains("absolute"), "{e}");
    let e = err(&PLUGIN.replace("'${env:PLUGIN_KEY}'", "plainvalue123"));
    assert!(
        e.contains("secrets.key") && !e.contains("plainvalue123"),
        "{e}"
    );
    let e = err(&PLUGIN.replace("sample,", "sample, sha256: abc,"));
    assert!(e.contains("64 hex"), "{e}");
}

/// `conn` is refused at `at`, and nothing of the password is repeated.
fn refused_unseen(conn: &str, at: &str) {
    let e = err(conn);
    assert!(e.contains(at), "{e}");
    for part in ["bob", "hunter", "ter2"] {
        assert!(!e.contains(part), "{e}");
    }
}

#[test]
fn a_url_takes_no_user_or_password() {
    for endpoint in [
        "opc.tcp://bob:hunter2@h:4840",
        "opc.tcp://hunter2@h:4840",
        // A `/`, `?` or `#` in the password does not hide the `@`.
        "opc.tcp://bob:hun/ter2@h:4840",
        "opc.tcp://bob:hun?ter2#@h",
    ] {
        let conn = OPCUA.replace("opc.tcp://srv:4840", endpoint);
        refused_unseen(&conn, "connections[0].opcua.endpoint");
        assert!(err(&conn).contains("use auth: user with username and password"));
    }
    let uri = "4840', application_uri: 'opc.tcp://bob:hunter2@h' }";
    let conn = OPCUA.replace("4840' }", uri);
    refused_unseen(&conn, "connections[0].opcua.application_uri");
    // Not a URL with a user.
    let uri = "4840', application_uri: 'urn:gw@plant:client' }";
    Config::parse(&cfg(&OPCUA.replace("4840' }", uri))).unwrap();
}

#[test]
fn a_host_with_a_password_is_refused_without_repeating_it() {
    let at = "bob:hunter2@h";
    refused_unseen(
        &MODBUS.replace("10.0.0.5", at),
        "connections[0].modbus.host",
    );
    for (kind, block) in [
        ("s7", "host: H"),
        ("slmp", "host: H, port: 1"),
        ("fins", "host: H"),
        ("eip", "host: H"),
        ("ads", "host: H, target_net_id: '1.2.3.4.1.1'"),
        ("iec104", "host: H"),
        ("bacnet", "host: H"),
        ("snmp", "host: H, version: v2c, community: '${env:C}'"),
        ("dnp3", "host: H"),
        ("mtconnect", "host: H"),
        ("mbus", "host: H, port: 1"),
    ] {
        let block = block.replace('H', &format!("'{at}'"));
        let conn = format!(
            "  - id: c\n    connector: {kind}\n    asset: a/b/c\n    interval_ms: 1000\n    {kind}: {{ {block} }}\n    points:\n      - {{ path: p, address: 'x', type: int32 }}\n"
        );
        refused_unseen(&conn, &format!("connections[0].{kind}.host"));
    }
}

#[test]
fn a_broker_url_of_ingest_takes_no_password_either() {
    let conn = "  - id: c\n    connector: mqtt\n    asset: a/b/c\n    mqtt: { url: 'mqtt://bob:hunter2@h' }\n    points:\n      - { path: p, address: 't', type: int32 }\n";
    refused_unseen(conn, "connections[0].mqtt.url");
}

#[test]
fn four_connectors_take_a_serial_device_instead_of_a_host() {
    let serial = |connector: &str, block: &str, address: &str| {
        format!(
            "  - {{ id: c, connector: {connector}, asset: a/l/s, {connector}: {{ {block} }}, \
             points: [ {{ path: x, address: '{address}', type: uint16 }} ] }}\n"
        )
    };
    for (connector, extra, baud, parity) in [
        ("hostlink", "", 9600, Parity::Even),
        ("mewtocol", "", 9600, Parity::Odd),
        ("mbus", "", 2400, Parity::Even),
        ("dnp3", ", outstation_address: 10", 9600, Parity::None),
    ] {
        let text = serial(connector, &format!("device: /dev/ttyUSB0{extra}"), "1:0");
        let config = Config::parse(&cfg(&text)).unwrap();
        let c = &config.connections[0];
        let found = [
            c.hostlink.as_ref().and_then(|s| s.serial.clone()),
            c.mewtocol.as_ref().and_then(|s| s.serial.clone()),
            c.mbus.as_ref().and_then(|s| s.serial.clone()),
            c.dnp3.as_ref().and_then(|s| s.serial.clone()),
        ];
        let line = found.into_iter().flatten().next().expect(connector);
        assert_eq!((line.baud, line.parity, line.stop_bits), (baud, parity, 1));

        for (block, why) in [
            (format!("device: /dev/ttyUSB0, host: h{extra}"), "not both"),
            (format!("device: ttyUSB0{extra}"), "absolute path"),
            (
                format!("device: /dev/ttyUSB0, baud: 10{extra}"),
                "out of range",
            ),
            (
                format!("device: /dev/ttyUSB0, parity: mark{extra}"),
                "expected none",
            ),
            (
                format!("host: h, port: 1, baud: 9600{extra}"),
                "belong to a serial device",
            ),
        ] {
            let e = err(&serial(connector, &block, "1:0"));
            assert!(e.contains(why), "{connector} {block}: {e}");
        }
    }
}
