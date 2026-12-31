//! Validation of the per-connector option blocks of a connection (ADR-0016).
//!
//! A connection may carry exactly the block of its own connector. Everything a typo could hide is
//! an error: a block of another connector, a missing required block, an unknown key (the parser
//! rejects those), a value out of range.

use std::path::PathBuf;

use crate::model::{
    AdsSettings, BacnetSettings, ConnectorKind, Dnp3Settings, EipSettings, Endian, FinsSettings,
    HostlinkSettings, Iec104Settings, KnxSettings, MbusSettings, MewtocolSettings, ModbusSettings,
    ModbusTransport, MqttIngestSettings, MqttVersion, MtconnectSettings, OpcUaAlarms, OpcUaAuth,
    OpcUaMode, OpcUaPolicy, OpcUaSettings, Parity, PluginSettings, S7Settings, SerialSettings,
    SlmpSettings, SnmpSecurity, SnmpSettings, SparkplugIngestSettings,
};
use crate::model::{BrokerUrl, FileSettings};
use crate::model::{HttpCredentials, HttpSettings};
use crate::raw::RawFile;
use crate::raw::RawHttp;
use crate::raw::{
    RawAds, RawBacnet, RawConnection, RawDnp3, RawEip, RawFins, RawHostlink, RawIec104, RawKnx,
    RawMbus, RawMewtocol, RawModbus, RawMqttIngest, RawMtconnect, RawOpcUa, RawS7, RawSlmp,
    RawSnmp,
};
use crate::secret::SecretRef;

use super::{Problems, parse_url};

/// The block that belongs to the connector, validated.
#[derive(Debug, Default)]
pub(super) struct Blocks {
    pub(super) modbus: Option<ModbusSettings>,
    pub(super) mqtt: Option<MqttIngestSettings>,
    pub(super) sparkplug: Option<SparkplugIngestSettings>,
    pub(super) plugin: Option<PluginSettings>,
    pub(super) opcua: Option<OpcUaSettings>,
    pub(super) s7: Option<S7Settings>,
    pub(super) slmp: Option<SlmpSettings>,
    pub(super) fins: Option<FinsSettings>,
    pub(super) eip: Option<EipSettings>,
    pub(super) ads: Option<AdsSettings>,
    pub(super) iec104: Option<Iec104Settings>,
    pub(super) knx: Option<KnxSettings>,
    pub(super) bacnet: Option<BacnetSettings>,
    pub(super) snmp: Option<SnmpSettings>,
    pub(super) dnp3: Option<Dnp3Settings>,
    pub(super) mtconnect: Option<MtconnectSettings>,
    pub(super) mbus: Option<MbusSettings>,
    pub(super) hostlink: Option<HostlinkSettings>,
    pub(super) mewtocol: Option<MewtocolSettings>,
    pub(super) http: Option<HttpSettings>,
    pub(super) file: Option<FileSettings>,
}

fn add(problems: &mut Problems, path: String, message: impl Into<String>) {
    problems.add::<()>(path, None, message);
}

/// Returns `None` if something is wrong (the problems are recorded).
pub(super) fn validate(
    base: &str,
    raw: &RawConnection,
    kind: ConnectorKind,
    problems: &mut Problems,
) -> Option<Blocks> {
    let mut ok = true;
    let present = [
        (ConnectorKind::Sim, raw.sim.is_some()),
        (ConnectorKind::Modbus, raw.modbus.is_some()),
        (ConnectorKind::Mqtt, raw.mqtt.is_some()),
        (ConnectorKind::OpcUa, raw.opcua.is_some()),
        (ConnectorKind::S7, raw.s7.is_some()),
        (ConnectorKind::Slmp, raw.slmp.is_some()),
        (ConnectorKind::Fins, raw.fins.is_some()),
        (ConnectorKind::Eip, raw.eip.is_some()),
        (ConnectorKind::Ads, raw.ads.is_some()),
        (ConnectorKind::Iec104, raw.iec104.is_some()),
        (ConnectorKind::Knx, raw.knx.is_some()),
        (ConnectorKind::Bacnet, raw.bacnet.is_some()),
        (ConnectorKind::Snmp, raw.snmp.is_some()),
        (ConnectorKind::Dnp3, raw.dnp3.is_some()),
        (ConnectorKind::Mtconnect, raw.mtconnect.is_some()),
        (ConnectorKind::Mbus, raw.mbus.is_some()),
        (ConnectorKind::Hostlink, raw.hostlink.is_some()),
        (ConnectorKind::Mewtocol, raw.mewtocol.is_some()),
        (ConnectorKind::Http, raw.http.is_some()),
        (ConnectorKind::File, raw.file.is_some()),
        (ConnectorKind::Sparkplug, raw.sparkplug.is_some()),
        (ConnectorKind::Plugin, raw.plugin.is_some()),
    ];
    for (k, here) in present {
        if here && k != kind {
            add(
                problems,
                format!("{base}.{}", k.as_str()),
                format!(
                    "this block belongs to connector '{}', but the connection uses '{}'",
                    k.as_str(),
                    kind.as_str()
                ),
            );
            ok = false;
        }
    }
    let mut out = Blocks::default();
    match kind {
        ConnectorKind::Sim => {}
        ConnectorKind::Modbus => out.modbus = modbus(base, raw.modbus.as_ref(), problems),
        ConnectorKind::Mqtt => out.mqtt = mqtt(base, raw, problems),
        ConnectorKind::OpcUa => out.opcua = opcua(base, raw.opcua.as_ref(), problems),
        ConnectorKind::S7 => out.s7 = s7(base, raw.s7.as_ref(), problems),
        ConnectorKind::Slmp => out.slmp = slmp(base, raw.slmp.as_ref(), problems),
        ConnectorKind::Fins => out.fins = fins(base, raw.fins.as_ref(), problems),
        ConnectorKind::Eip => out.eip = eip(base, raw.eip.as_ref(), problems),
        ConnectorKind::Ads => out.ads = ads(base, raw.ads.as_ref(), problems),
        ConnectorKind::Iec104 => out.iec104 = iec104(base, raw.iec104.as_ref(), problems),
        ConnectorKind::Knx => out.knx = knx(base, raw.knx.as_ref(), problems),
        ConnectorKind::Bacnet => out.bacnet = bacnet(base, raw.bacnet.as_ref(), problems),
        ConnectorKind::Snmp => out.snmp = snmp(base, raw.snmp.as_ref(), problems),
        ConnectorKind::Dnp3 => out.dnp3 = dnp3(base, raw.dnp3.as_ref(), problems),
        ConnectorKind::Mtconnect => {
            out.mtconnect = mtconnect(base, raw.mtconnect.as_ref(), problems)
        }
        ConnectorKind::Mbus => out.mbus = mbus(base, raw.mbus.as_ref(), problems),
        ConnectorKind::Hostlink => out.hostlink = hostlink(base, raw.hostlink.as_ref(), problems),
        ConnectorKind::Mewtocol => out.mewtocol = mewtocol(base, raw.mewtocol.as_ref(), problems),
        ConnectorKind::Http => out.http = http(base, raw.http.as_ref(), problems),
        ConnectorKind::File => out.file = file(base, raw.file.as_ref(), problems),
        ConnectorKind::Sparkplug => out.sparkplug = sparkplug(base, raw, problems),
        ConnectorKind::Plugin => out.plugin = plugin(base, raw, problems),
    }
    let have = match kind {
        ConnectorKind::Sim => true,
        ConnectorKind::Modbus => out.modbus.is_some(),
        ConnectorKind::Mqtt => out.mqtt.is_some(),
        ConnectorKind::Sparkplug => out.sparkplug.is_some(),
        ConnectorKind::Plugin => out.plugin.is_some(),
        ConnectorKind::OpcUa => out.opcua.is_some(),
        ConnectorKind::S7 => out.s7.is_some(),
        ConnectorKind::Slmp => out.slmp.is_some(),
        ConnectorKind::Fins => out.fins.is_some(),
        ConnectorKind::Eip => out.eip.is_some(),
        ConnectorKind::Ads => out.ads.is_some(),
        ConnectorKind::Iec104 => out.iec104.is_some(),
        ConnectorKind::Knx => out.knx.is_some(),
        ConnectorKind::Bacnet => out.bacnet.is_some(),
        ConnectorKind::Snmp => out.snmp.is_some(),
        ConnectorKind::Dnp3 => out.dnp3.is_some(),
        ConnectorKind::Mtconnect => out.mtconnect.is_some(),
        ConnectorKind::Mbus => out.mbus.is_some(),
        ConnectorKind::Hostlink => out.hostlink.is_some(),
        ConnectorKind::Mewtocol => out.mewtocol.is_some(),
        ConnectorKind::Http => out.http.is_some(),
        ConnectorKind::File => out.file.is_some(),
    };
    (ok && have).then_some(out)
}

fn missing_block(base: &str, kind: &str, problems: &mut Problems) {
    add(
        problems,
        format!("{base}.{kind}"),
        format!("connector '{kind}' needs a '{kind}:' block with its settings"),
    );
}

fn required<'a>(
    value: Option<&'a String>,
    path: String,
    what: &str,
    problems: &mut Problems,
) -> Option<&'a str> {
    match value {
        Some(v) if !v.is_empty() => Some(v.as_str()),
        _ => {
            add(problems, path, format!("{what} is required"));
            None
        }
    }
}

fn host_ok(host: &str) -> bool {
    !host.is_empty()
        && (host.parse::<std::net::IpAddr>().is_ok()
            || host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'))
}

/// The message for a host that is not one. A password written before it is not repeated.
fn bad_host(host: &str) -> String {
    if host.contains('@') {
        "not a valid host name: a user or password does not belong there".into()
    } else {
        format!("'{host}' is not a valid host name")
    }
}

/// Whether there is an `@` after the scheme. Also one behind a `/`, `?` or `#`, which an
/// unencoded password may hold.
fn has_userinfo(url: &str) -> bool {
    url.split_once("://")
        .is_some_and(|(_, rest)| rest.contains('@'))
}

fn endian(value: Option<&String>, path: String, problems: &mut Problems) -> Option<Endian> {
    match value.map(String::as_str) {
        Some("big") => Some(Endian::Big),
        Some("little") => Some(Endian::Little),
        Some(other) => {
            add(
                problems,
                path,
                format!("'{other}' is not valid; expected big or little"),
            );
            None
        }
        None => {
            add(
                problems,
                path,
                "is required (big or little): there is no safe default",
            );
            None
        }
    }
}

fn modbus(base: &str, raw: Option<&RawModbus>, problems: &mut Problems) -> Option<ModbusSettings> {
    let Some(raw) = raw else {
        missing_block(base, "modbus", problems);
        return None;
    };
    let b = format!("{base}.modbus");
    let mut ok = true;
    let transport = match raw.transport.as_deref() {
        Some("tcp") => {
            if raw.device.is_some()
                || raw.baud.is_some()
                || raw.parity.is_some()
                || raw.stop_bits.is_some()
            {
                add(
                    problems,
                    format!("{b}.transport"),
                    "device, baud, parity and stop_bits belong to transport rtu",
                );
                ok = false;
            }
            match required(raw.host.as_ref(), format!("{b}.host"), "host", problems) {
                Some(h) if host_ok(h) => Some(ModbusTransport::Tcp {
                    host: h.to_owned(),
                    port: raw.port.unwrap_or(502),
                }),
                Some(h) => {
                    add(problems, format!("{b}.host"), bad_host(h));
                    None
                }
                None => None,
            }
        }
        Some("rtu") => {
            if raw.host.is_some() || raw.port.is_some() {
                add(
                    problems,
                    format!("{b}.transport"),
                    "host and port belong to transport tcp",
                );
                ok = false;
            }
            let device = required(
                raw.device.as_ref(),
                format!("{b}.device"),
                "device",
                problems,
            );
            let parity = match raw.parity.as_deref() {
                None | Some("even") => Some(Parity::Even),
                Some("none") => Some(Parity::None),
                Some("odd") => Some(Parity::Odd),
                Some(o) => {
                    add(
                        problems,
                        format!("{b}.parity"),
                        format!("'{o}' is not valid; expected none, even or odd"),
                    );
                    None
                }
            };
            let stop_bits = match raw.stop_bits {
                None => Some(1),
                Some(s @ (1 | 2)) => Some(s),
                Some(s) => {
                    add(
                        problems,
                        format!("{b}.stop_bits"),
                        format!("{s} is not valid; expected 1 or 2"),
                    );
                    None
                }
            };
            let baud = raw.baud.unwrap_or(19_200);
            if !(300..=3_000_000).contains(&baud) {
                add(
                    problems,
                    format!("{b}.baud"),
                    format!("{baud} is out of range 300 to 3000000"),
                );
                ok = false;
            }
            match (device, parity, stop_bits) {
                (Some(d), Some(parity), Some(stop_bits)) if d.starts_with('/') => {
                    Some(ModbusTransport::Rtu {
                        device: d.to_owned(),
                        baud,
                        parity,
                        stop_bits,
                    })
                }
                (Some(_), ..) => {
                    add(
                        problems,
                        format!("{b}.device"),
                        "must be an absolute path such as /dev/ttyUSB0",
                    );
                    None
                }
                _ => None,
            }
        }
        Some(o) => {
            add(
                problems,
                format!("{b}.transport"),
                format!("'{o}' is not valid; expected tcp or rtu"),
            );
            None
        }
        None => {
            add(
                problems,
                format!("{b}.transport"),
                "transport is required (tcp or rtu)",
            );
            None
        }
    };
    let byte_order = endian(raw.byte_order.as_ref(), format!("{b}.byte_order"), problems);
    let word_order = endian(raw.word_order.as_ref(), format!("{b}.word_order"), problems);
    let address_base = match raw.address_base {
        Some(v @ (0 | 1)) => Some(v),
        Some(v) => {
            add(
                problems,
                format!("{b}.address_base"),
                format!("{v} is not valid; expected 0 or 1"),
            );
            None
        }
        None => {
            add(
                problems,
                format!("{b}.address_base"),
                "is required (0 or 1): manuals differ, there is no safe default",
            );
            None
        }
    };
    let unit_id = raw.unit_id.unwrap_or(1);
    if unit_id > 247 {
        add(
            problems,
            format!("{b}.unit_id"),
            format!("{unit_id} is out of range 0 to 247"),
        );
        ok = false;
    }
    let regs = raw.max_registers_per_read.unwrap_or(125);
    if !(1..=125).contains(&regs) {
        add(
            problems,
            format!("{b}.max_registers_per_read"),
            format!("{regs} is out of range 1 to 125"),
        );
        ok = false;
    }
    let coils = raw.max_coils_per_read.unwrap_or(2000);
    if !(1..=2000).contains(&coils) {
        add(
            problems,
            format!("{b}.max_coils_per_read"),
            format!("{coils} is out of range 1 to 2000"),
        );
        ok = false;
    }
    let gap = raw.max_gap.unwrap_or(0);
    if gap > 124 {
        add(
            problems,
            format!("{b}.max_gap"),
            format!("{gap} is out of range 0 to 124"),
        );
        ok = false;
    }
    let settings = ModbusSettings {
        transport: transport?,
        unit_id,
        byte_order: byte_order?,
        word_order: word_order?,
        address_base: address_base?,
        max_registers_per_read: regs,
        max_coils_per_read: coils,
        max_gap: gap,
    };
    ok.then_some(settings)
}

fn secret(
    value: Option<&String>,
    path: String,
    problems: &mut Problems,
) -> Option<Option<SecretRef>> {
    match value {
        None => Some(None),
        Some(v) => match SecretRef::parse(v) {
            Ok(r) => Some(Some(r)),
            Err(e) => {
                // The text may be a secret typed in plain: do not repeat it.
                add(problems, path, e.to_string());
                None
            }
        },
    }
}

/// Splits an MQTT point address `topic[|/json/pointer]`.
#[must_use]
pub(crate) fn split_mqtt_address(address: &str) -> (&str, Option<&str>) {
    match address.split_once('|') {
        Some((t, p)) => (t, Some(p)),
        None => (address, None),
    }
}

/// `true` if `filter` is a valid MQTT topic filter.
fn topic_filter_ok(filter: &str) -> bool {
    if filter.is_empty() || filter.len() > 65_535 || filter.contains('\0') {
        return false;
    }
    let levels: Vec<&str> = filter.split('/').collect();
    levels.iter().enumerate().all(|(i, l)| match *l {
        "#" => i + 1 == levels.len(),
        "+" => true,
        other => !other.contains(['#', '+']),
    })
}

fn mqtt(base: &str, raw: &RawConnection, problems: &mut Problems) -> Option<MqttIngestSettings> {
    let Some(m) = raw.mqtt.as_ref() else {
        missing_block(base, "mqtt", problems);
        return None;
    };
    mqtt_block(base, m, raw, problems)
}

fn mqtt_block(
    base: &str,
    m: &RawMqttIngest,
    raw: &RawConnection,
    problems: &mut Problems,
) -> Option<MqttIngestSettings> {
    let b = format!("{base}.mqtt");
    let mut ok = true;
    let url = match required(m.url.as_ref(), format!("{b}.url"), "url", problems) {
        Some(u) => match parse_url(u) {
            Ok(u) => Some(u),
            Err(e) => {
                add(problems, format!("{b}.url"), e);
                None
            }
        },
        None => None,
    };
    let version = match m.mqtt_version.as_deref() {
        None | Some("3.1.1") => Some(MqttVersion::V311),
        Some("5") => Some(MqttVersion::V5),
        Some(o) => {
            add(
                problems,
                format!("{b}.mqtt_version"),
                format!("unsupported MQTT version '{o}'; expected 3.1.1 or 5"),
            );
            None
        }
    };
    let qos = m.qos.unwrap_or(1);
    if qos > 1 {
        add(
            problems,
            format!("{b}.qos"),
            format!("qos {qos} is not valid; expected 0 or 1"),
        );
        ok = false;
    }
    let password = secret(m.password.as_ref(), format!("{b}.password"), problems);
    if m.password.is_some()
        && m.allow_password_without_tls != Some(true)
        && url.as_ref().is_some_and(BrokerUrl::leaks_passwords)
    {
        add(problems, format!("{b}.url"), super::PASSWORD_WITHOUT_TLS);
        ok = false;
    }
    if m.password.is_some() && m.username.is_none() {
        add(
            problems,
            format!("{b}.username"),
            "password is set but username is missing",
        );
        ok = false;
    }
    if let Some(problem) = super::client_identity_problem(
        m.client_cert_file.as_ref(),
        m.client_key_file.as_ref(),
        url.as_ref().is_some_and(|u| !u.tls),
    ) {
        add(problems, format!("{b}.client_cert_file"), problem);
        ok = false;
    }
    if m.ca_file.is_some() && url.as_ref().is_some_and(|u| !u.tls) {
        add(
            problems,
            format!("{b}.ca_file"),
            "ca_file needs an mqtts:// URL",
        );
        ok = false;
    }
    let mut topics: Vec<String> = Vec::new();
    // A derived point has no address; a missing one elsewhere is reported with the point.
    let addressed = raw.points.iter().enumerate();
    for (i, address) in addressed.filter_map(|(i, p)| Some((i, p.address.as_ref()?))) {
        let (topic, pointer) = split_mqtt_address(&address.value);
        if !topic_filter_ok(topic) {
            add(
                problems,
                format!("{base}.points[{i}].address"),
                format!("'{topic}' is not a valid MQTT topic filter"),
            );
            ok = false;
        } else if !topics.iter().any(|t| t == topic) {
            topics.push(topic.to_owned());
        }
        if let Some(ptr) = pointer
            && !(ptr.is_empty() || ptr.starts_with('/'))
        {
            add(
                problems,
                format!("{base}.points[{i}].address"),
                "the part after '|' must be a JSON pointer such as /temperature",
            );
            ok = false;
        }
    }
    let settings = MqttIngestSettings {
        url: url?,
        mqtt_version: version?,
        qos,
        client_id: m.client_id.clone(),
        username: m.username.clone(),
        password: password?,
        ca_file: m.ca_file.as_ref().map(PathBuf::from),
        client_cert_file: m.client_cert_file.as_ref().map(PathBuf::from),
        client_key_file: m.client_key_file.as_ref().map(PathBuf::from),
        topics,
        allow_own_namespace: m.allow_own_namespace.unwrap_or(false),
    };
    ok.then_some(settings)
}

fn sparkplug(
    base: &str,
    raw: &RawConnection,
    problems: &mut Problems,
) -> Option<SparkplugIngestSettings> {
    let Some(s) = raw.sparkplug.as_ref() else {
        missing_block(base, "sparkplug", problems);
        return None;
    };
    let b = format!("{base}.sparkplug");
    let mut ok = true;
    let url = required(s.url.as_ref(), format!("{b}.url"), "url", problems).and_then(|u| {
        parse_url(u)
            .map_err(|e| add(problems, format!("{b}.url"), e))
            .ok()
    });
    let version = match s.mqtt_version.as_deref() {
        None | Some("3.1.1") => Some(MqttVersion::V311),
        Some("5") => Some(MqttVersion::V5),
        Some(o) => {
            add(
                problems,
                format!("{b}.mqtt_version"),
                format!("unsupported MQTT version '{o}'; expected 3.1.1 or 5"),
            );
            None
        }
    };
    let password = secret(s.password.as_ref(), format!("{b}.password"), problems);
    if s.password.is_some()
        && s.allow_password_without_tls != Some(true)
        && url.as_ref().is_some_and(BrokerUrl::leaks_passwords)
    {
        add(problems, format!("{b}.url"), super::PASSWORD_WITHOUT_TLS);
        ok = false;
    }
    if s.password.is_some() && s.username.is_none() {
        add(
            problems,
            format!("{b}.username"),
            "password is set but username is missing",
        );
        ok = false;
    }
    if let Some(problem) = super::client_identity_problem(
        s.client_cert_file.as_ref(),
        s.client_key_file.as_ref(),
        url.as_ref().is_some_and(|u| !u.tls),
    ) {
        add(problems, format!("{b}.client_cert_file"), problem);
        ok = false;
    }
    if s.ca_file.is_some() && url.as_ref().is_some_and(|u| !u.tls) {
        add(
            problems,
            format!("{b}.ca_file"),
            "ca_file needs an mqtts:// URL",
        );
        ok = false;
    }
    let mut level = |value: Option<&String>, key: &str, problems: &mut Problems| {
        let v = required(value, format!("{b}.{key}"), key, problems)?;
        if v.len() > 128 || v.contains(['/', '+', '#', '\0']) {
            add(
                problems,
                format!("{b}.{key}"),
                "must be 1 to 128 bytes without '/', '+', '#' or NUL (it is a topic level)",
            );
            ok = false;
        }
        Some(v.to_owned())
    };
    let group_id = level(s.group_id.as_ref(), "group_id", problems);
    let edge_node_id = level(s.edge_node_id.as_ref(), "edge_node_id", problems);
    for (i, p) in raw.points.iter().enumerate() {
        let Some(address) = p.address.as_ref() else {
            continue;
        };
        let (device, metric) = match address.value.split_once('|') {
            Some((d, m)) => (Some(d), m),
            None => (None, address.value.as_str()),
        };
        if metric.is_empty() || device.is_some_and(|d| d.is_empty() || d.contains(['/', '+', '#']))
        {
            add(
                problems,
                format!("{base}.points[{i}].address"),
                "expected 'metric' or 'device|metric'",
            );
            ok = false;
        }
    }
    let settings = SparkplugIngestSettings {
        url: url?,
        mqtt_version: version?,
        client_id: s.client_id.clone(),
        username: s.username.clone(),
        password: password?,
        ca_file: s.ca_file.as_ref().map(PathBuf::from),
        client_cert_file: s.client_cert_file.as_ref().map(PathBuf::from),
        client_key_file: s.client_key_file.as_ref().map(PathBuf::from),
        group_id: group_id?,
        edge_node_id: edge_node_id?,
    };
    ok.then_some(settings)
}

fn plugin(base: &str, raw: &RawConnection, problems: &mut Problems) -> Option<PluginSettings> {
    let Some(p) = raw.plugin.as_ref() else {
        missing_block(base, "plugin", problems);
        return None;
    };
    let b = format!("{base}.plugin");
    let mut ok = true;
    let path = required(p.path.as_ref(), format!("{b}.path"), "path", problems).map(PathBuf::from);
    if path.as_ref().is_some_and(|p| !p.is_absolute()) {
        add(problems, format!("{b}.path"), "must be an absolute path");
        ok = false;
    }
    if p.sha256
        .as_ref()
        .is_some_and(|h| h.len() != 64 || !h.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        add(
            problems,
            format!("{b}.sha256"),
            "expected 64 hex characters",
        );
        ok = false;
    }
    let mut secrets = std::collections::BTreeMap::new();
    for (name, value) in p.secrets.iter().flatten() {
        match secret(Some(value), format!("{b}.secrets.{name}"), problems) {
            Some(Some(reference)) => {
                secrets.insert(name.clone(), reference);
            }
            _ => ok = false,
        }
    }
    ok.then_some(PluginSettings {
        path: path?,
        sha256: p.sha256.as_ref().map(|h| h.to_ascii_lowercase()),
        settings: p.settings.clone().unwrap_or_default(),
        secrets,
    })
}

fn opcua(base: &str, raw: Option<&RawOpcUa>, problems: &mut Problems) -> Option<OpcUaSettings> {
    let Some(raw) = raw else {
        missing_block(base, "opcua", problems);
        return None;
    };
    let b = format!("{base}.opcua");
    let mut ok = true;
    let endpoint = required(
        raw.endpoint.as_ref(),
        format!("{b}.endpoint"),
        "endpoint",
        problems,
    );
    if endpoint.is_some_and(has_userinfo) {
        add(
            problems,
            format!("{b}.endpoint"),
            "user and password must not be part of the URL; use auth: user with username and \
             password: ${env:NAME}",
        );
        ok = false;
    } else if let Some(e) = endpoint
        && !(e.starts_with("opc.tcp://") && e.len() > "opc.tcp://".len())
    {
        add(
            problems,
            format!("{b}.endpoint"),
            "expected a URL like opc.tcp://host:4840/path",
        );
        ok = false;
    }
    let policy = match raw.security_policy.as_deref() {
        None | Some("none") => Some(OpcUaPolicy::None),
        Some("basic256sha256") => Some(OpcUaPolicy::Basic256Sha256),
        Some("aes128sha256rsaoaep") => Some(OpcUaPolicy::Aes128Sha256RsaOaep),
        Some("aes256sha256rsapss") => Some(OpcUaPolicy::Aes256Sha256RsaPss),
        Some(o) => {
            add(
                problems,
                format!("{b}.security_policy"),
                format!(
                    "'{o}' is not valid; expected none, basic256sha256, aes128sha256rsaoaep or aes256sha256rsapss"
                ),
            );
            None
        }
    };
    let mode = match raw.security_mode.as_deref() {
        None | Some("none") => Some(OpcUaMode::None),
        Some("sign") => Some(OpcUaMode::Sign),
        Some("sign_and_encrypt") => Some(OpcUaMode::SignAndEncrypt),
        Some(o) => {
            add(
                problems,
                format!("{b}.security_mode"),
                format!("'{o}' is not valid; expected none, sign or sign_and_encrypt"),
            );
            None
        }
    };
    if let (Some(p), Some(m)) = (policy, mode)
        && (p == OpcUaPolicy::None) != (m == OpcUaMode::None)
    {
        add(
            problems,
            format!("{b}.security_mode"),
            "security_policy none and security_mode none go together; a secure mode needs a policy",
        );
        ok = false;
    }
    let password = secret(raw.password.as_ref(), format!("{b}.password"), problems);
    let auth = match raw.auth.as_deref() {
        None | Some("anonymous") => {
            if raw.username.is_some() || raw.password.is_some() {
                add(
                    problems,
                    format!("{b}.auth"),
                    "username and password need auth: user",
                );
                ok = false;
            }
            Some(OpcUaAuth::Anonymous)
        }
        Some("user") => match (raw.username.as_ref(), password.clone().flatten()) {
            (Some(u), Some(p)) if !u.is_empty() => Some(OpcUaAuth::User {
                username: u.clone(),
                password: p,
            }),
            _ => {
                add(
                    problems,
                    format!("{b}.auth"),
                    "auth user needs username and password: ${env:NAME}",
                );
                None
            }
        },
        Some("certificate") => Some(OpcUaAuth::Certificate),
        Some(o) => {
            add(
                problems,
                format!("{b}.auth"),
                format!("'{o}' is not valid; expected anonymous, user or certificate"),
            );
            None
        }
    };
    let secure = mode.is_some_and(|m| m != OpcUaMode::None) || auth == Some(OpcUaAuth::Certificate);
    if secure {
        for (name, set) in [
            ("client_certificate", raw.client_certificate.is_some()),
            ("private_key", raw.private_key.is_some()),
            ("trust_store", raw.trust_store.is_some()),
        ] {
            if !set {
                add(
                    problems,
                    format!("{b}.{name}"),
                    format!("{name} is required for a secure channel or certificate login"),
                );
                ok = false;
            }
        }
    }
    for (name, v) in [
        ("sampling_ms", raw.sampling_ms.unwrap_or(1000)),
        ("publishing_ms", raw.publishing_ms.unwrap_or(1000)),
    ] {
        if !(10..=3_600_000).contains(&v) {
            add(
                problems,
                format!("{b}.{name}"),
                format!("{v} is out of range 10 to 3600000"),
            );
            ok = false;
        }
    }
    let queue_size = raw.queue_size.unwrap_or(1);
    if !(1..=1000).contains(&queue_size) {
        add(
            problems,
            format!("{b}.queue_size"),
            format!("{queue_size} is out of range 1 to 1000"),
        );
        ok = false;
    }
    let application_uri = raw
        .application_uri
        .clone()
        .unwrap_or_else(|| "urn:heptgon:client".to_owned());
    if has_userinfo(&application_uri) {
        add(
            problems,
            format!("{b}.application_uri"),
            "user and password must not be part of a URI",
        );
        ok = false;
    } else if application_uri.is_empty()
        || application_uri.len() > 255
        || !application_uri.contains(':')
    {
        add(
            problems,
            format!("{b}.application_uri"),
            "expected a URI such as urn:heptgon:client (at most 255 characters)",
        );
        ok = false;
    }
    let alarms = raw.alarms.as_ref().map(|a| OpcUaAlarms {
        node: a.node.clone().unwrap_or_else(|| "i=2253".to_owned()),
        min_severity: a.min_severity.unwrap_or(1),
    });
    if let Some(a) = &alarms
        && !(1..=1000).contains(&a.min_severity)
    {
        add(
            problems,
            format!("{b}.alarms.min_severity"),
            format!("{} is out of range 1 to 1000", a.min_severity),
        );
        ok = false;
    }
    let settings = OpcUaSettings {
        endpoint: endpoint?.to_owned(),
        security_policy: policy?,
        security_mode: mode?,
        auth: auth?,
        trust_store: raw.trust_store.as_ref().map(PathBuf::from),
        client_certificate: raw.client_certificate.as_ref().map(PathBuf::from),
        private_key: raw.private_key.as_ref().map(PathBuf::from),
        application_uri,
        sampling_ms: raw.sampling_ms.unwrap_or(1000),
        publishing_ms: raw.publishing_ms.unwrap_or(1000),
        queue_size,
        alarms,
    };
    ok.then_some(settings)
}

fn slmp(base: &str, raw: Option<&RawSlmp>, problems: &mut Problems) -> Option<SlmpSettings> {
    let Some(raw) = raw else {
        missing_block(base, "slmp", problems);
        return None;
    };
    let b = format!("{base}.slmp");
    let mut ok = true;
    let host = required(raw.host.as_ref(), format!("{b}.host"), "host", problems);
    if let Some(h) = host
        && !host_ok(h)
    {
        add(problems, format!("{b}.host"), bad_host(h));
        ok = false;
    }
    let port = raw.port.filter(|p| *p != 0);
    if port.is_none() {
        add(
            problems,
            format!("{b}.port"),
            "port is required (the port opened in the device) and not 0",
        );
    }
    let xy_octal = match raw.xy_radix.as_deref() {
        None | Some("hex") => false,
        Some("octal") => true,
        Some(other) => {
            add(
                problems,
                format!("{b}.xy_radix"),
                format!("'{other}' is not hex or octal"),
            );
            ok = false;
            false
        }
    };
    let settings = SlmpSettings {
        host: host?.to_owned(),
        port: port?,
        network: raw.network.unwrap_or(0),
        station: raw.station.unwrap_or(0xFF),
        module_io: raw.module_io.unwrap_or(0x03FF),
        xy_octal,
    };
    ok.then_some(settings)
}

fn fins(base: &str, raw: Option<&RawFins>, problems: &mut Problems) -> Option<FinsSettings> {
    let Some(raw) = raw else {
        missing_block(base, "fins", problems);
        return None;
    };
    let b = format!("{base}.fins");
    let mut ok = true;
    let host = required(raw.host.as_ref(), format!("{b}.host"), "host", problems);
    if let Some(h) = host
        && !host_ok(h)
    {
        add(problems, format!("{b}.host"), bad_host(h));
        ok = false;
    }
    let udp = match raw.transport.as_deref() {
        None | Some("tcp") => false,
        Some("udp") => true,
        Some(other) => {
            add(
                problems,
                format!("{b}.transport"),
                format!("'{other}' is not tcp or udp"),
            );
            ok = false;
            false
        }
    };
    if raw.port == Some(0) {
        add(problems, format!("{b}.port"), "port must not be 0");
        ok = false;
    }
    let settings = FinsSettings {
        host: host?.to_owned(),
        port: raw.port.unwrap_or(9600),
        udp,
        dest_network: raw.dest_network.unwrap_or(0),
        dest_node: raw.dest_node,
        dest_unit: raw.dest_unit.unwrap_or(0),
        source_node: raw.source_node,
    };
    ok.then_some(settings)
}

fn eip(base: &str, raw: Option<&RawEip>, problems: &mut Problems) -> Option<EipSettings> {
    let Some(raw) = raw else {
        missing_block(base, "eip", problems);
        return None;
    };
    let b = format!("{base}.eip");
    let mut ok = true;
    let host = required(raw.host.as_ref(), format!("{b}.host"), "host", problems);
    if let Some(h) = host
        && !host_ok(h)
    {
        add(problems, format!("{b}.host"), bad_host(h));
        ok = false;
    }
    if raw.port == Some(0) {
        add(problems, format!("{b}.port"), "port must not be 0");
        ok = false;
    }
    let settings = EipSettings {
        host: host?.to_owned(),
        port: raw.port.unwrap_or(44818),
        slot: raw.slot,
    };
    ok.then_some(settings)
}

fn net_id(text: &str, path: String, problems: &mut Problems) -> Option<[u8; 6]> {
    let parts: Option<Vec<u8>> = text.split('.').map(|p| p.parse().ok()).collect();
    let id = parts.and_then(|p| <[u8; 6]>::try_from(p).ok());
    if id.is_none() {
        add(
            problems,
            path,
            format!("'{text}' is not an AMS net id such as 5.12.34.56.1.1"),
        );
    }
    id
}

fn ads(base: &str, raw: Option<&RawAds>, problems: &mut Problems) -> Option<AdsSettings> {
    let Some(raw) = raw else {
        missing_block(base, "ads", problems);
        return None;
    };
    let b = format!("{base}.ads");
    let mut ok = true;
    let host = required(raw.host.as_ref(), format!("{b}.host"), "host", problems);
    if let Some(h) = host
        && !host_ok(h)
    {
        add(problems, format!("{b}.host"), bad_host(h));
        ok = false;
    }
    if raw.port == Some(0) {
        add(problems, format!("{b}.port"), "port must not be 0");
        ok = false;
    }
    let target = required(
        raw.target_net_id.as_ref(),
        format!("{b}.target_net_id"),
        "target_net_id",
        problems,
    )
    .and_then(|t| net_id(t, format!("{b}.target_net_id"), problems));
    let source = match &raw.source_net_id {
        None => None,
        Some(t) => {
            let id = net_id(t, format!("{b}.source_net_id"), problems);
            ok &= id.is_some();
            id
        }
    };
    let settings = AdsSettings {
        host: host?.to_owned(),
        port: raw.port.unwrap_or(48898),
        target_net_id: target?,
        target_port: raw.target_port.unwrap_or(851),
        source_net_id: source,
    };
    ok.then_some(settings)
}

fn iec104(base: &str, raw: Option<&RawIec104>, problems: &mut Problems) -> Option<Iec104Settings> {
    let Some(raw) = raw else {
        missing_block(base, "iec104", problems);
        return None;
    };
    let b = format!("{base}.iec104");
    let mut ok = true;
    let host = required(raw.host.as_ref(), format!("{b}.host"), "host", problems);
    if let Some(h) = host
        && !host_ok(h)
    {
        add(problems, format!("{b}.host"), bad_host(h));
        ok = false;
    }
    if raw.port == Some(0) {
        add(problems, format!("{b}.port"), "port must not be 0");
        ok = false;
    }
    let common_address = raw.common_address.filter(|a| (1..=65534).contains(a));
    if common_address.is_none() {
        add(
            problems,
            format!("{b}.common_address"),
            "common_address is required, 1 to 65534",
        );
    }
    let settings = Iec104Settings {
        host: host?.to_owned(),
        port: raw.port.unwrap_or(2404),
        common_address: common_address?,
    };
    ok.then_some(settings)
}

fn knx(base: &str, raw: Option<&RawKnx>, problems: &mut Problems) -> Option<KnxSettings> {
    let Some(raw) = raw else {
        missing_block(base, "knx", problems);
        return None;
    };
    let b = format!("{base}.knx");
    let mut ok = true;
    let host = required(raw.host.as_ref(), format!("{b}.host"), "host", problems);
    if let Some(h) = host
        && !host_ok(h)
    {
        add(problems, format!("{b}.host"), bad_host(h));
        ok = false;
    }
    if raw.port == Some(0) {
        add(problems, format!("{b}.port"), "port must not be 0");
        ok = false;
    }
    let settings = KnxSettings {
        host: host?.to_owned(),
        port: raw.port.unwrap_or(3671),
        read_at_start: raw.read_at_start.unwrap_or(false),
    };
    ok.then_some(settings)
}

fn bacnet(base: &str, raw: Option<&RawBacnet>, problems: &mut Problems) -> Option<BacnetSettings> {
    let Some(raw) = raw else {
        missing_block(base, "bacnet", problems);
        return None;
    };
    let b = format!("{base}.bacnet");
    let mut ok = true;
    let host = required(raw.host.as_ref(), format!("{b}.host"), "host", problems);
    if let Some(h) = host
        && !host_ok(h)
    {
        add(problems, format!("{b}.host"), bad_host(h));
        ok = false;
    }
    if raw.port == Some(0) {
        add(problems, format!("{b}.port"), "port must not be 0");
        ok = false;
    }
    let settings = BacnetSettings {
        host: host?.to_owned(),
        port: raw.port.unwrap_or(47808),
    };
    ok.then_some(settings)
}

fn snmp(base: &str, raw: Option<&RawSnmp>, problems: &mut Problems) -> Option<SnmpSettings> {
    let Some(raw) = raw else {
        missing_block(base, "snmp", problems);
        return None;
    };
    let b = format!("{base}.snmp");
    let mut ok = true;
    let mut fail = |problems: &mut Problems, key: &str, message: &str| {
        add(problems, format!("{b}.{key}"), message);
        ok = false;
    };
    let host = required(raw.host.as_ref(), format!("{b}.host"), "host", problems);
    if let Some(h) = host
        && !host_ok(h)
    {
        fail(problems, "host", "not a valid host name");
    }
    if raw.port == Some(0) {
        fail(problems, "port", "port must not be 0");
    }
    let community = secret(raw.community.as_ref(), format!("{b}.community"), problems)?;
    let auth = secret(
        raw.auth_password.as_ref(),
        format!("{b}.auth_password"),
        problems,
    )?;
    let privacy = secret(
        raw.priv_password.as_ref(),
        format!("{b}.priv_password"),
        problems,
    )?;
    let security = match raw.version.as_deref() {
        Some("v2c") => {
            if raw.username.is_some() || auth.is_some() || privacy.is_some() {
                fail(problems, "version", "username and passwords belong to v3");
            }
            if community.is_none() {
                fail(problems, "community", "v2c needs a community: ${env:NAME}");
            }
            community.map(|community| SnmpSecurity::V2c { community })
        }
        None | Some("v3") => {
            if community.is_some() {
                fail(problems, "community", "community belongs to v2c");
            }
            let sha1 = match raw.auth_protocol.as_deref() {
                None | Some("sha256") => false,
                Some("sha1") => true,
                Some(_) => {
                    fail(problems, "auth_protocol", "sha256 or sha1");
                    false
                }
            };
            let user = raw.username.clone().filter(|u| !u.is_empty());
            if user.is_none() || auth.is_none() {
                fail(problems, "username", "v3 needs username and auth_password");
            }
            user.zip(auth)
                .map(|(user, auth_password)| SnmpSecurity::V3 {
                    user,
                    sha1,
                    auth_password,
                    priv_password: privacy,
                })
        }
        Some(_) => {
            fail(problems, "version", "v3 or v2c");
            None
        }
    };
    let settings = SnmpSettings {
        host: host?.to_owned(),
        port: raw.port.unwrap_or(161),
        security: security?,
    };
    ok.then_some(settings)
}

/// The keys that choose between a socket and a serial line.
struct Wire<'a> {
    host: Option<&'a String>,
    port: Option<u16>,
    device: Option<&'a String>,
    baud: Option<u32>,
    parity: Option<&'a str>,
    stop_bits: Option<u8>,
}

/// `Some(Some)` for a serial line, `Some(None)` for TCP, `None` if the keys cannot be used.
fn serial_line(
    b: &str,
    wire: &Wire<'_>,
    default_baud: u32,
    default_parity: Parity,
    problems: &mut Problems,
) -> Option<Option<SerialSettings>> {
    let Some(device) = wire.device else {
        if wire.baud.is_some() || wire.parity.is_some() || wire.stop_bits.is_some() {
            add(
                problems,
                format!("{b}.device"),
                "baud, parity and stop_bits belong to a serial device",
            );
            return None;
        }
        return Some(None);
    };
    let mut ok = true;
    if wire.host.is_some() || wire.port.is_some() {
        add(
            problems,
            format!("{b}.device"),
            "give a serial device or host and port, not both",
        );
        ok = false;
    }
    if !device.starts_with('/') {
        add(
            problems,
            format!("{b}.device"),
            "must be an absolute path such as /dev/ttyUSB0",
        );
        ok = false;
    }
    let baud = wire.baud.unwrap_or(default_baud);
    if !(300..=3_000_000).contains(&baud) {
        add(
            problems,
            format!("{b}.baud"),
            format!("{baud} is out of range 300 to 3000000"),
        );
        ok = false;
    }
    let parity = match wire.parity {
        None => default_parity,
        Some("none") => Parity::None,
        Some("even") => Parity::Even,
        Some("odd") => Parity::Odd,
        Some(o) => {
            add(
                problems,
                format!("{b}.parity"),
                format!("'{o}' is not valid; expected none, even or odd"),
            );
            ok = false;
            default_parity
        }
    };
    let stop_bits = wire.stop_bits.unwrap_or(1);
    if !(1..=2).contains(&stop_bits) {
        add(
            problems,
            format!("{b}.stop_bits"),
            format!("{stop_bits} is not valid; expected 1 or 2"),
        );
        ok = false;
    }
    ok.then(|| {
        Some(SerialSettings {
            device: device.clone(),
            baud,
            parity,
            stop_bits,
        })
    })
}

fn dnp3(base: &str, raw: Option<&RawDnp3>, problems: &mut Problems) -> Option<Dnp3Settings> {
    let Some(raw) = raw else {
        missing_block(base, "dnp3", problems);
        return None;
    };
    let b = format!("{base}.dnp3");
    let mut ok = true;
    let wire = Wire {
        host: raw.host.as_ref(),
        port: raw.port,
        device: raw.device.as_ref(),
        baud: raw.baud,
        parity: raw.parity.as_deref(),
        stop_bits: raw.stop_bits,
    };
    let serial = serial_line(&b, &wire, 9600, Parity::None, problems)?;
    let host = if serial.is_some() {
        Some("")
    } else {
        required(raw.host.as_ref(), format!("{b}.host"), "host", problems)
    };
    if serial.is_none()
        && let Some(h) = host
        && !host_ok(h)
    {
        add(problems, format!("{b}.host"), "not a valid host name");
        ok = false;
    }
    if raw.port == Some(0) {
        add(problems, format!("{b}.port"), "port must not be 0");
        ok = false;
    }
    let master = raw.master_address.unwrap_or(1);
    // 65520 and above are reserved and broadcast addresses.
    let outstation = raw
        .outstation_address
        .filter(|a| *a <= 65_519 && *a != master);
    if outstation.is_none() {
        add(
            problems,
            format!("{b}.outstation_address"),
            "required: 0 to 65519, different from master_address",
        );
    }
    if master > 65_519 {
        add(problems, format!("{b}.master_address"), "0 to 65519");
        ok = false;
    }
    let settings = Dnp3Settings {
        host: host?.to_owned(),
        port: if serial.is_some() {
            0
        } else {
            raw.port.unwrap_or(20_000)
        },
        outstation_address: outstation?,
        master_address: master,
        serial,
    };
    ok.then_some(settings)
}

fn mtconnect(
    base: &str,
    raw: Option<&RawMtconnect>,
    problems: &mut Problems,
) -> Option<MtconnectSettings> {
    let Some(raw) = raw else {
        missing_block(base, "mtconnect", problems);
        return None;
    };
    let b = format!("{base}.mtconnect");
    let mut ok = true;
    let host = required(raw.host.as_ref(), format!("{b}.host"), "host", problems);
    if let Some(h) = host
        && !host_ok(h)
    {
        add(problems, format!("{b}.host"), "not a valid host name");
        ok = false;
    }
    if raw.port == Some(0) {
        add(problems, format!("{b}.port"), "port must not be 0");
        ok = false;
    }
    // One URL path segment: no slashes, queries or dot segments.
    if let Some(d) = &raw.device
        && (d.is_empty()
            || d.starts_with('.')
            || !d
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.')))
    {
        add(
            problems,
            format!("{b}.device"),
            "letters, digits, '-', '_' and '.' only",
        );
        ok = false;
    }
    let settings = MtconnectSettings {
        host: host?.to_owned(),
        port: raw.port.unwrap_or(5_000),
        device: raw.device.clone(),
    };
    ok.then_some(settings)
}

fn hostlink(
    base: &str,
    raw: Option<&RawHostlink>,
    problems: &mut Problems,
) -> Option<HostlinkSettings> {
    let Some(raw) = raw else {
        missing_block(base, "hostlink", problems);
        return None;
    };
    let b = format!("{base}.hostlink");
    let mut ok = true;
    let wire = Wire {
        host: raw.host.as_ref(),
        port: raw.port,
        device: raw.device.as_ref(),
        baud: raw.baud,
        parity: raw.parity.as_deref(),
        stop_bits: raw.stop_bits,
    };
    let serial = serial_line(&b, &wire, 9600, Parity::Even, problems)?;
    let host = if serial.is_some() {
        Some("")
    } else {
        required(raw.host.as_ref(), format!("{b}.host"), "host", problems)
    };
    if serial.is_none()
        && let Some(h) = host
        && !host_ok(h)
    {
        add(problems, format!("{b}.host"), "not a valid host name");
        ok = false;
    }
    if raw.port == Some(0) {
        add(problems, format!("{b}.port"), "port must not be 0");
        ok = false;
    }
    let settings = HostlinkSettings {
        host: host?.to_owned(),
        port: if serial.is_some() {
            0
        } else {
            raw.port.unwrap_or(8501)
        },
        serial,
    };
    ok.then_some(settings)
}

fn mewtocol(
    base: &str,
    raw: Option<&RawMewtocol>,
    problems: &mut Problems,
) -> Option<MewtocolSettings> {
    let Some(raw) = raw else {
        missing_block(base, "mewtocol", problems);
        return None;
    };
    let b = format!("{base}.mewtocol");
    let mut ok = true;
    let wire = Wire {
        host: raw.host.as_ref(),
        port: raw.port,
        device: raw.device.as_ref(),
        baud: raw.baud,
        parity: raw.parity.as_deref(),
        stop_bits: raw.stop_bits,
    };
    let serial = serial_line(&b, &wire, 9600, Parity::Odd, problems)?;
    let host = if serial.is_some() {
        Some("")
    } else {
        required(raw.host.as_ref(), format!("{b}.host"), "host", problems)
    };
    if serial.is_none()
        && let Some(h) = host
        && !host_ok(h)
    {
        add(problems, format!("{b}.host"), "not a valid host name");
        ok = false;
    }
    if serial.is_none() && raw.port.is_none_or(|p| p == 0) {
        add(
            problems,
            format!("{b}.port"),
            "a port that is not 0 is required",
        );
        ok = false;
    }
    let station = raw.station.unwrap_or(1);
    if !(1..=99).contains(&station) {
        add(problems, format!("{b}.station"), "station must be 1 to 99");
        ok = false;
    }
    let settings = MewtocolSettings {
        host: host?.to_owned(),
        port: if serial.is_some() { 0 } else { raw.port? },
        station,
        serial,
    };
    ok.then_some(settings)
}

fn http(base: &str, raw: Option<&RawHttp>, problems: &mut Problems) -> Option<HttpSettings> {
    let Some(raw) = raw else {
        missing_block(base, "http", problems);
        return None;
    };
    let b = format!("{base}.http");
    let url = required(raw.url.as_ref(), format!("{b}.url"), "url", problems)?;
    let mut ok = true;
    // The URL may hold a token in its query: no message repeats it.
    let (secure, rest) = match (url.strip_prefix("https://"), url.strip_prefix("http://")) {
        (Some(rest), _) => (true, rest),
        (None, Some(rest)) => (false, rest),
        (None, None) => (false, ""),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || url.contains(char::is_whitespace) {
        add(
            problems,
            format!("{b}.url"),
            "an http:// or https:// URL without a user name is needed",
        );
        ok = false;
    }
    let token = secret(
        raw.bearer_token.as_ref(),
        format!("{b}.bearer_token"),
        problems,
    );
    let password = secret(raw.password.as_ref(), format!("{b}.password"), problems);
    let (token, password) = (token?, password?);
    if raw.username.is_some() != password.is_some() {
        add(
            problems,
            format!("{b}.username"),
            "username and password go together",
        );
        ok = false;
    }
    if token.is_some() && password.is_some() {
        add(
            problems,
            format!("{b}.bearer_token"),
            "use a token or a password, not both",
        );
        ok = false;
    }
    if (token.is_some() || password.is_some()) && !secure {
        add(
            problems,
            format!("{b}.url"),
            "credentials are only sent over https",
        );
        ok = false;
    }
    if raw.ca_file.is_some() && !secure {
        add(
            problems,
            format!("{b}.ca_file"),
            "ca_file needs an https:// URL",
        );
        ok = false;
    }
    let auth = match (token, &raw.username, password) {
        (Some(token), _, _) => Some(HttpCredentials::Bearer(token)),
        (None, Some(username), Some(password)) => Some(HttpCredentials::Basic {
            username: username.clone(),
            password,
        }),
        _ => None,
    };
    ok.then(|| HttpSettings {
        url: url.to_owned(),
        ca_file: raw.ca_file.clone().map(PathBuf::from),
        auth,
    })
}

fn file(base: &str, raw: Option<&RawFile>, problems: &mut Problems) -> Option<FileSettings> {
    let Some(raw) = raw else {
        missing_block(base, "file", problems);
        return None;
    };
    let path = format!("{base}.file.name");
    let name = required(raw.name.as_ref(), path.clone(), "name", problems)?;
    let relative =
        !name.starts_with('/') && name.split('/').all(|part| !matches!(part, "" | "." | ".."));
    if !relative || !(name.ends_with(".csv") || name.ends_with(".json")) {
        add(
            problems,
            path,
            "a relative path without '..' that ends in .csv or .json",
        );
        return None;
    }
    if raw.replay && !name.ends_with(".csv") {
        add(problems, path, "a recording to replay ends in .csv");
        return None;
    }
    Some(FileSettings {
        name: name.to_owned(),
        replay: raw.replay,
    })
}

fn mbus(base: &str, raw: Option<&RawMbus>, problems: &mut Problems) -> Option<MbusSettings> {
    let Some(raw) = raw else {
        missing_block(base, "mbus", problems);
        return None;
    };
    let b = format!("{base}.mbus");
    let mut ok = true;
    let wire = Wire {
        host: raw.host.as_ref(),
        port: raw.port,
        device: raw.device.as_ref(),
        baud: raw.baud,
        parity: raw.parity.as_deref(),
        stop_bits: raw.stop_bits,
    };
    let serial = serial_line(&b, &wire, 2400, Parity::Even, problems)?;
    let host = if serial.is_some() {
        Some("")
    } else {
        required(raw.host.as_ref(), format!("{b}.host"), "host", problems)
    };
    if serial.is_none()
        && let Some(h) = host
        && !host_ok(h)
    {
        add(problems, format!("{b}.host"), "not a valid host name");
        ok = false;
    }
    let port = raw.port.filter(|p| *p != 0);
    if serial.is_none() && port.is_none() {
        add(
            problems,
            format!("{b}.port"),
            "required: the gateway's TCP port",
        );
    }
    let settings = MbusSettings {
        host: host?.to_owned(),
        port: if serial.is_some() { 0 } else { port? },
        serial,
    };
    ok.then_some(settings)
}

fn s7(base: &str, raw: Option<&RawS7>, problems: &mut Problems) -> Option<S7Settings> {
    let Some(raw) = raw else {
        missing_block(base, "s7", problems);
        return None;
    };
    let b = format!("{base}.s7");
    let mut ok = true;
    let host = required(raw.host.as_ref(), format!("{b}.host"), "host", problems);
    if let Some(h) = host
        && !host_ok(h)
    {
        add(problems, format!("{b}.host"), bad_host(h));
        ok = false;
    }
    let rack = raw.rack.unwrap_or(0);
    let slot = raw.slot.unwrap_or(1);
    if rack > 7 {
        add(
            problems,
            format!("{b}.rack"),
            format!("{rack} is out of range 0 to 7"),
        );
        ok = false;
    }
    if slot > 31 {
        add(
            problems,
            format!("{b}.slot"),
            format!("{slot} is out of range 0 to 31"),
        );
        ok = false;
    }
    let pdu = raw.pdu_size.unwrap_or(480);
    if !(240..=960).contains(&pdu) {
        add(
            problems,
            format!("{b}.pdu_size"),
            format!("{pdu} is out of range 240 to 960"),
        );
        ok = false;
    }
    let settings = S7Settings {
        host: host?.to_owned(),
        port: raw.port.unwrap_or(102),
        rack,
        slot,
        pdu_size: pdu,
    };
    ok.then_some(settings)
}
