//! Parsing and validation (FR-M01, ADR-0008).

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::names::Segment;
use heptgon_core::topic::{Branch, MAX_TOPIC_LEN, Namespace, TopicError};
use heptgon_core::value::DataType;
use serde_saphyr::Spanned;

use crate::error::{ConfigError, Diagnostic};
use crate::expression;
use crate::model::FaultWindow;
use crate::model::StandbyConfig;
use crate::model::{
    AggregateFunction, Derived, Edge, FilterFunction, InputRef, KafkaSettings, OeeValue,
    ProcessorSettings, SaslMechanism,
};
use crate::model::{AmqpSettings, FileSinkSettings, FileSinkTarget, OpcUaServerSettings};
use crate::model::{
    ApiConfig, BrokerUrl, Config, ConnectionConfig, ConnectorKind, DEFAULT_FSYNC_INTERVAL_MS,
    DEFAULT_HEARTBEAT_S, DEFAULT_INFLIGHT, DEFAULT_INTERVAL_MS, DEFAULT_MAX_BATCH,
    DEFAULT_QUEUE_AGE_S, DEFAULT_QUEUE_BYTES, DEFAULT_REBIRTH_MIN_INTERVAL_S,
    DEFAULT_REPLAY_MAX_MSGS_PER_S, DEFAULT_TIMEOUT_MS, DatabaseSettings, Deadband, FsyncPolicy,
    HttpPushSettings, LimitSettings, MAX_INTERVAL_MS, MIN_INTERVAL_MS, MIN_QUEUE_BYTES,
    MqttVersion, NodeConfig, OverflowPolicy, PointConfig, QueueSettings, Range, Scale,
    ScheduleSettings, SimSettings, SinkConfig, SinkKind, SparkplugSettings, TimeConfig,
    TransformSettings,
};
use crate::model::{EmailSettings, NotifySettings, SmtpSecurity, WebhookSettings};
use crate::raw::{
    RawAggregate, RawConfig, RawConnection, RawEmail, RawFilter, RawNode, RawOee, RawPoint,
    RawProcessor, RawQueue, RawSample, RawScript, RawSim, RawSink,
};
use crate::secret::SecretRef;

mod connectors;
mod template;

use connectors::split_mqtt_address;

/// Largest accepted config file (ADR-0008).
pub const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// Longest window of an aggregate: one day.
const MAX_WINDOW_S: u32 = 86_400;
/// Most readings a filter keeps.
const MAX_SAMPLES: u32 = 1000;

const DEFAULT_BATCH_MAX: u16 = 100;
const DEFAULT_DATABASE_BATCH_MAX: u16 = 500;
const DEFAULT_TABLE: &str = "heptgon_samples";
const DEFAULT_API_BIND: &str = "127.0.0.1:8080";

impl Config {
    /// Reads, parses and validates a config file.
    ///
    /// # Errors
    /// Returns every problem found. File errors (missing, too large, not UTF-8) are reported
    /// as one problem.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let name = path.display().to_string();
        let text = read_limited(path).map_err(|e| e.in_file(&name))?;
        Self::parse(&text).map_err(|e| e.in_file(&name))
    }

    /// Parses and validates config text.
    ///
    /// # Errors
    /// Returns every problem found. A syntax or type error stops at the first one, because
    /// the parser cannot continue; value checks report all problems.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        if text.len() as u64 > MAX_CONFIG_BYTES {
            return Err(too_large());
        }
        let mut raw = parse_raw(text)?;
        let mut problems = Problems::default();
        template::expand(&mut raw, &mut problems);
        validate(&raw, problems)
    }
}

fn too_large() -> ConfigError {
    ConfigError::single(
        "",
        format!("file is larger than the {MAX_CONFIG_BYTES}-byte limit"),
    )
}

fn read_limited(path: &Path) -> Result<String, ConfigError> {
    let file = std::fs::File::open(path)
        .map_err(|e| ConfigError::single("", format!("cannot open: {}", e.kind())))?;
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| ConfigError::single("", format!("cannot read: {}", e.kind())))?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(too_large());
    }
    String::from_utf8(bytes).map_err(|_| ConfigError::single("", "file is not valid UTF-8"))
}

fn parse_raw(text: &str) -> Result<RawConfig, ConfigError> {
    use std::error::Error as _;

    serde_saphyr::with_deserializer_from_str(text, |de| {
        serde_path_to_error::deserialize::<_, RawConfig>(de).map_err(|e| {
            let locations = e.inner().locations();
            serde_saphyr::Error::from_source(e).with_locations(locations)
        })
    })
    .map_err(|err| {
        // The wrapper's own text is only "deserialization callback failed". Walk to the
        // wrapped error for the path and the real cause (ADR-0008).
        let wrapped = err
            .source()
            .and_then(|s| s.downcast_ref::<serde_path_to_error::Error<serde_saphyr::Error>>());
        let (path, cause) = match wrapped {
            Some(w) => (w.path().to_string(), strip_location(&w.inner().to_string())),
            None => (String::new(), err.to_string()),
        };
        let (path, cause) = (without_values(&path), without_values(&cause));
        let location = err.location();
        ConfigError {
            file: None,
            diagnostics: vec![Diagnostic {
                path: if path == "." { String::new() } else { path },
                line: location.map(|l| l.line()),
                column: location.map(|l| l.column()),
                message: cause,
            }],
        }
    })
}

/// A topic over the broker's limit would only fail when the point is published.
fn check_topic_lengths(
    node: Option<&NodeConfig>,
    point_ids: &HashMap<PointId, String>,
    problems: &mut Problems,
) {
    let Some(node) = node else { return };
    let namespace = Namespace::new(
        node.enterprise.clone(),
        node.site.clone(),
        node.hierarchy.clone(),
    );
    let mut long: Vec<&str> = point_ids
        .iter()
        .filter(|(id, _)| {
            [Branch::Data, Branch::Meta].into_iter().any(|branch| {
                matches!(
                    namespace.point_topic(branch, id),
                    Err(TopicError::TooLong { .. })
                )
            })
        })
        .map(|(_, at)| at.as_str())
        .collect();
    long.sort_unstable();
    for at in long {
        let why = format!("the topic of this point would be longer than {MAX_TOPIC_LEN} bytes");
        problems.add::<()>(at.to_string(), None, why);
    }
}

/// `password:secret` without a space after the colon is one key to YAML, and errors repeat keys.
/// What follows a colon inside a name is left out.
fn without_values(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut hiding = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if hiding && matches!(c, '`' | '.' | '[' | '\'') {
            hiding = false;
        }
        if !hiding {
            out.push(c);
        }
        // `: ` is how messages are written; a colon directly before a value is not.
        if c == ':'
            && !hiding
            && chars
                .peek()
                .is_some_and(|n| !n.is_whitespace() && *n != ':')
        {
            out.push('…');
            hiding = true;
        }
    }
    out
}

/// The parser appends " at line N, column M"; we print the location ourselves.
fn strip_location(message: &str) -> String {
    match message.rfind(" at line ") {
        Some(i) if message[i..].contains(", column ") => message[..i].to_owned(),
        _ => message.to_owned(),
    }
}

/// Collects problems with their YAML paths.
#[derive(Default)]
struct Problems(Vec<Diagnostic>);

/// One mistake can repeat for every point of a file: the list ends here.
const MAX_PROBLEMS: usize = 100;

impl Problems {
    fn add<T>(&mut self, path: String, at: Option<&Spanned<T>>, message: impl Into<String>) {
        if self.0.len() > MAX_PROBLEMS {
            return;
        }
        if self.0.len() == MAX_PROBLEMS {
            self.0.push(Diagnostic {
                path: String::new(),
                line: None,
                column: None,
                message: "more problems are not listed".into(),
            });
            return;
        }
        let (line, column) = match at {
            Some(s) if s.referenced.line() > 0 => {
                (Some(s.referenced.line()), Some(s.referenced.column()))
            }
            _ => (None, None),
        };
        self.0.push(Diagnostic {
            path,
            line,
            column,
            message: message.into(),
        });
    }
}

fn validate(raw: &RawConfig, mut problems: Problems) -> Result<Config, ConfigError> {
    let node = validate_node(&raw.node, &mut problems);
    if raw.node.standby.is_some() && !raw.sinks.iter().any(|s| s.kind.value == "mqtt-json") {
        let why = "a standby watches the broker of an 'mqtt-json' sink: there is none";
        problems.add::<()>("node.standby".into(), None, why);
    }

    if raw.sinks.is_empty() {
        problems.add::<()>("sinks".into(), None, "at least one sink is required");
    }
    if raw.connections.is_empty() {
        problems.add::<()>(
            "connections".into(),
            None,
            "at least one connection is required",
        );
    }

    let mut sink_ids = HashSet::new();
    let sinks: Vec<Option<SinkConfig>> = raw
        .sinks
        .iter()
        .enumerate()
        .map(|(i, s)| validate_sink(i, s, node.as_ref(), &mut sink_ids, &mut problems))
        .collect();

    let mut connection_ids = HashSet::new();
    let mut point_ids: HashMap<PointId, String> = HashMap::new();
    let connections: Vec<Option<ConnectionConfig>> = raw
        .connections
        .iter()
        .enumerate()
        .map(|(i, c)| {
            validate_connection(
                i,
                c,
                node.as_ref().map(|n| &n.hierarchy),
                &mut connection_ids,
                &mut point_ids,
                &mut problems,
            )
        })
        .collect();

    check_inputs(&raw.connections, &connections, &mut problems);
    check_cycles(&connections, &mut problems);
    check_scripts_allowed(node.as_ref(), &connections, &mut problems);
    check_sparkplug_identities(&sinks, &raw.connections, &connections, &mut problems);
    check_ingest_namespaces(node.as_ref(), &raw.connections, &connections, &mut problems);

    check_topic_lengths(node.as_ref(), &point_ids, &mut problems);

    if let (true, Some(node)) = (problems.0.is_empty(), node) {
        Ok(Config {
            node,
            sinks: sinks.into_iter().flatten().collect(),
            connections: connections.into_iter().flatten().collect(),
        })
    } else {
        Err(ConfigError {
            file: None,
            diagnostics: problems.0,
        })
    }
}

/// MQTT ingest must not read what Heptgon itself publishes (loop prevention, plan 4.2): a topic
/// filter that can match the JSON namespace of this node or a Sparkplug topic is refused unless
/// `allow_own_namespace` is set.
fn check_ingest_namespaces(
    node: Option<&NodeConfig>,
    raw_connections: &[RawConnection],
    connections: &[Option<ConnectionConfig>],
    problems: &mut Problems,
) {
    let Some(node) = node else { return };
    let enterprise = node.enterprise.as_str();
    for (i, c) in connections.iter().enumerate() {
        let (Some(c), Some(raw)) = (c, raw_connections.get(i)) else {
            continue;
        };
        let Some(m) = &c.mqtt else { continue };
        if m.allow_own_namespace {
            continue;
        }
        for (j, p) in raw.points.iter().enumerate() {
            let (topic, _) = split_mqtt_address(p.address.as_ref().map_or("", |a| &a.value));
            let first = topic.split('/').next().unwrap_or("");
            // A wildcard first level matches our own topics too.
            if matches!(first, "#" | "+") || first == enterprise || first == "spBv1.0" {
                problems.add(
                    format!("connections[{i}].points[{j}].address"),
                    p.address.as_ref(),
                    format!(
                        "topic '{topic}' can match Heptgon's own namespace ('{enterprise}/...' or 'spBv1.0/...'); this could loop. Use a more specific topic, or set mqtt.allow_own_namespace: true"
                    ),
                );
            }
        }
    }
}

/// Sparkplug needs one device id per asset (`/` becomes `.`) and one node identity per broker.
fn check_sparkplug_identities(
    sinks: &[Option<SinkConfig>],
    raw_connections: &[RawConnection],
    connections: &[Option<ConnectionConfig>],
    problems: &mut Problems,
) {
    let sparkplug: Vec<&SinkConfig> = sinks
        .iter()
        .flatten()
        .filter(|s| s.sparkplug.is_some())
        .collect();
    if sparkplug.is_empty() {
        return;
    }
    for (i, c) in connections.iter().enumerate() {
        let points = c.iter().flat_map(|c| &c.points);
        if points
            .into_iter()
            .any(|p| matches!(&p.data_type, DataType::Array(item) if **item == DataType::Bytes))
        {
            let why = "the mqtt-sparkplug sink has no type for array<bytes>";
            problems.add::<()>(
                format!("connections[{i}].points"),
                None,
                format!("Sparkplug: {why}"),
            );
        }
    }
    let mut ids: HashMap<String, String> = HashMap::new();
    for (i, c) in connections.iter().enumerate() {
        let (Some(c), Some(raw)) = (c, raw_connections.get(i)) else {
            continue;
        };
        let asset = c.asset.to_string();
        let device = asset.replace('/', ".");
        match ids.get(&device) {
            Some(first) if *first != asset => problems.add(
                format!("connections[{i}].asset"),
                Some(&raw.asset),
                format!(
                    "assets '{first}' and '{asset}' both become Sparkplug device id '{device}'"
                ),
            ),
            Some(_) => {}
            None => {
                ids.insert(device, asset);
            }
        }
    }
    // Reading back what a sink publishes would loop (PRD section 13).
    for (i, c) in connections.iter().enumerate() {
        let Some(sp) = c.as_ref().and_then(|c| c.sparkplug.as_ref()) else {
            continue;
        };
        let own = sparkplug
            .iter()
            .filter_map(|s| s.sparkplug.as_ref())
            .any(|o| o.group_id == sp.group_id && o.edge_node_id == sp.edge_node_id);
        if own {
            problems.add::<()>(
                format!("connections[{i}].sparkplug.edge_node_id"),
                None,
                format!(
                    "group_id '{}' and edge_node_id '{}' are what Heptgon's own Sparkplug sink publishes; this would loop",
                    sp.group_id, sp.edge_node_id
                ),
            );
        }
    }
    let mut nodes: HashSet<(String, u16, String, String)> = HashSet::new();
    for s in &sparkplug {
        let Some(sp) = &s.sparkplug else { continue };
        let key = (
            s.url.host.clone(),
            s.url.port,
            sp.group_id.clone(),
            sp.edge_node_id.clone(),
        );
        if !nodes.insert(key) {
            problems.add::<()>(
                format!("sinks[{}]", s.id),
                None,
                format!(
                    "another Sparkplug sink uses the same broker, group_id '{}' and edge_node_id '{}'",
                    sp.group_id, sp.edge_node_id
                ),
            );
        }
    }
}

fn segment(value: &Spanned<String>, path: String, problems: &mut Problems) -> Option<Segment> {
    match Segment::new(&value.value) {
        Ok(s) => Some(s),
        Err(e) => {
            problems.add(path, Some(value), e.to_string());
            None
        }
    }
}

fn validate_node(raw: &RawNode, problems: &mut Problems) -> Option<NodeConfig> {
    let id = segment(&raw.id, "node.id".into(), problems);
    let enterprise = segment(&raw.enterprise, "node.enterprise".into(), problems);
    let site = segment(&raw.site, "node.site".into(), problems);

    let hierarchy = match &raw.hierarchy {
        None => Hierarchy::new(&[Level::Asset]).ok(),
        Some(spanned) => {
            let mut levels = Vec::new();
            let mut ok = true;
            for (i, name) in spanned.value.iter().enumerate() {
                match parse_level(name) {
                    Some(level) => levels.push(level),
                    None => {
                        ok = false;
                        problems.add(
                            format!("node.hierarchy[{i}]"),
                            Some(spanned),
                            format!("unknown level '{name}'; expected area, line, cell or asset"),
                        );
                    }
                }
            }
            if ok {
                match Hierarchy::new(&levels) {
                    Ok(h) => Some(h),
                    Err(e) => {
                        problems.add("node.hierarchy".into(), Some(spanned), e.to_string());
                        None
                    }
                }
            } else {
                None
            }
        }
    };

    let api = validate_api(raw, problems);
    let time = validate_time(raw, problems);
    Some(NodeConfig {
        id: id?,
        enterprise: enterprise?,
        site: site?,
        hierarchy: hierarchy?,
        api: api?,
        time: time?,
        standby: validate_standby(raw, problems),
        notify: validate_notify(raw, problems),
        allow_scripts: raw.allow_scripts,
    })
}

fn validate_notify(raw: &RawNode, problems: &mut Problems) -> Option<NotifySettings> {
    let notify = raw.notify.as_ref()?;
    if notify.url.is_none() && notify.email.is_none() {
        let why = "set url (a webhook), email or both";
        problems.add::<()>("node.notify".into(), None, why);
    }
    let after = notify.after_s.unwrap_or(60);
    if !(10..=86_400).contains(&after) {
        let why = format!("after_s {after} is out of range; expected 10 to 86400");
        problems.add::<()>("node.notify.after_s".into(), None, why);
    }
    Some(NotifySettings {
        webhook: notify
            .url
            .as_ref()
            .and_then(|url| validate_webhook(url, notify.token.as_ref(), problems)),
        email: notify
            .email
            .as_ref()
            .and_then(|email| validate_email(email, problems)),
        ca_file: notify.ca_file.as_ref().map(|p| PathBuf::from(&p.value)),
        after: Duration::from_secs(after),
    })
}

fn secret(path: &str, value: &Spanned<String>, problems: &mut Problems) -> Option<SecretRef> {
    match SecretRef::parse(&value.value) {
        Ok(r) => Some(r),
        Err(e) => {
            problems.add(path.into(), Some(value), e.to_string());
            None
        }
    }
}

fn validate_webhook(
    url: &Spanned<String>,
    token: Option<&Spanned<String>>,
    problems: &mut Problems,
) -> Option<WebhookSettings> {
    let (server, path) = match parse_http_url(&url.value) {
        Ok(parsed) => parsed,
        Err(message) => {
            problems.add("node.notify.url".into(), Some(url), message);
            return None;
        }
    };
    if token.is_some() && server.leaks_passwords() {
        let why = "a token goes only over https, or to this host";
        problems.add("node.notify.url".into(), Some(url), why);
    }
    Some(WebhookSettings {
        url: server,
        path,
        token: token.and_then(|t| secret("node.notify.token", t, problems)),
    })
}

/// A mail address that can go into a command and a header as it is.
fn is_address(text: &str) -> bool {
    text.split_once('@').is_some_and(|(name, domain)| {
        !name.is_empty() && !domain.is_empty() && !domain.contains('@')
    }) && text
        .chars()
        .all(|c| c.is_ascii_graphic() && !"<>,;\"".contains(c))
}

fn validate_email(raw: &RawEmail, problems: &mut Problems) -> Option<EmailSettings> {
    let at = "node.notify.email";
    let (implicit, rest, default_port) = if let Some(rest) = raw.url.value.strip_prefix("smtps://")
    {
        (true, rest, 465)
    } else if let Some(rest) = raw.url.value.strip_prefix("smtp://") {
        (false, rest, 587)
    } else {
        let why = "expected a URL like smtps://host:465 or smtp://host:587";
        problems.add(format!("{at}.url"), Some(&raw.url), why);
        return None;
    };
    // Host and port are read as those of a broker.
    let mut server = match parse_url(&format!("mqtt://{rest}")) {
        Ok(server) => server,
        Err(message) => {
            problems.add(format!("{at}.url"), Some(&raw.url), message);
            return None;
        }
    };
    let given = rest
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok());
    if !given {
        server.port = default_port;
    }
    let security = if implicit {
        SmtpSecurity::Tls
    } else if server.leaks_passwords() {
        SmtpSecurity::StartTls
    } else {
        SmtpSecurity::Plain
    };
    let login = match (&raw.username, &raw.password) {
        (Some(user), Some(password)) => {
            secret(&format!("{at}.password"), password, problems).map(|p| (user.clone(), p))
        }
        (None, None) => None,
        _ => {
            let why = "set username and password together";
            problems.add::<()>(at.into(), None, why);
            None
        }
    };
    if !is_address(&raw.from) {
        let why = "from is not a mail address";
        problems.add::<()>(format!("{at}.from"), None, why);
    }
    if raw.to.is_empty() || !raw.to.iter().all(|a| is_address(a)) {
        let why = "to needs one or more mail addresses";
        problems.add::<()>(format!("{at}.to"), None, why);
    }
    Some(EmailSettings {
        host: server.host,
        port: server.port,
        security,
        login,
        from: raw.from.clone(),
        to: raw.to.clone(),
    })
}

fn validate_time(raw: &RawNode, problems: &mut Problems) -> Option<TimeConfig> {
    let t = raw.time.as_ref();
    let mut ok = true;
    let mut ranged = |name: &str, value: Option<u64>, default: u64, min: u64, max: u64| {
        let v = value.unwrap_or(default);
        if !(min..=max).contains(&v) {
            ok = false;
            problems.add::<()>(
                format!("node.time.{name}"),
                None,
                format!("{v} is out of range {min} to {max}"),
            );
        }
        v
    };
    let max_offset_ms = ranged(
        "max_offset_ms",
        t.and_then(|t| t.max_offset_ms),
        500,
        10,
        3_600_000,
    );
    let interval_s = ranged("interval_s", t.and_then(|t| t.interval_s), 300, 60, 86_400);
    let max_source_offset_s = ranged(
        "max_source_offset_s",
        t.and_then(|t| t.max_source_offset_s),
        60,
        5,
        86_400,
    );
    let ntp_server = match t.and_then(|t| t.ntp_server.as_deref()) {
        None => None,
        Some(s) => {
            let bad = s.is_empty() || s.len() > 255 || s.contains(['/', '@', ' ']);
            let (host, port) = match s.rsplit_once(':') {
                Some((h, p)) => (h, p.parse::<u16>().ok().filter(|p| *p != 0)),
                None => (s, Some(123)),
            };
            match port {
                Some(port) if !bad && !host.is_empty() => Some(format!("{host}:{port}")),
                _ => {
                    ok = false;
                    problems.add::<()>(
                        "node.time.ntp_server".into(),
                        None,
                        "expected host or host:port",
                    );
                    None
                }
            }
        }
    };
    ok.then_some(TimeConfig {
        ntp_server,
        max_offset_ms,
        interval_s,
        max_source_offset_s,
    })
}

fn validate_standby(raw: &RawNode, problems: &mut Problems) -> Option<StandbyConfig> {
    let standby = raw.standby.as_ref()?;
    let of = segment(&standby.of, "node.standby.of".into(), problems)?;
    if standby.of.value == raw.id.value {
        let why = "a gateway cannot stand by for itself";
        problems.add("node.standby.of".into(), Some(&standby.of), why);
    }
    let after = standby.takeover_after_s.unwrap_or(30);
    if !(10..=3600).contains(&after) {
        let why = "expected 10 to 3600 seconds";
        problems.add::<()>("node.standby.takeover_after_s".into(), None, why);
    }
    Some(StandbyConfig {
        of,
        takeover_after: Duration::from_secs(after),
    })
}

fn parse_level(name: &str) -> Option<Level> {
    match name {
        "area" => Some(Level::Area),
        "line" => Some(Level::Line),
        "cell" => Some(Level::Cell),
        "asset" => Some(Level::Asset),
        _ => None,
    }
}

fn validate_api(raw: &RawNode, problems: &mut Problems) -> Option<ApiConfig> {
    let (bind_text, spanned) = match raw.api.as_ref().and_then(|a| a.bind.as_ref()) {
        Some(s) => (s.value.as_str(), Some(s)),
        None => (DEFAULT_API_BIND, None),
    };
    let token_file = raw
        .api
        .as_ref()
        .and_then(|a| a.token_file.as_ref())
        .map(PathBuf::from);
    let metrics_token_file = raw
        .api
        .as_ref()
        .and_then(|a| a.metrics_token_file.as_ref())
        .map(PathBuf::from);
    if metrics_token_file.is_some() && metrics_token_file == token_file {
        problems.add::<()>(
            "node.api.metrics_token_file".into(),
            None,
            "is the file of the API token",
        );
    }
    let bind: SocketAddr = match bind_text.parse() {
        Ok(addr) => addr,
        Err(_) => {
            problems.add(
                "node.api.bind".into(),
                spanned,
                format!("'{bind_text}' is not a socket address like 127.0.0.1:8080"),
            );
            return None;
        }
    };
    if !bind.ip().is_loopback() {
        problems.add(
            "node.api.bind".into(),
            spanned,
            format!(
                "'{bind_text}' is not a loopback address; the Phase 1 API listens on localhost only"
            ),
        );
        return None;
    }
    Some(ApiConfig {
        bind,
        token_file,
        metrics_token_file,
    })
}

const PASSWORD_WITHOUT_TLS: &str = "the MQTT password would go over the network without TLS; use \
     mqtts://, or set allow_password_without_tls: true";

fn validate_sink(
    index: usize,
    raw: &RawSink,
    node: Option<&NodeConfig>,
    seen: &mut HashSet<String>,
    problems: &mut Problems,
) -> Option<SinkConfig> {
    let base = format!("sinks[{index}]");
    let mut ok = true;

    let id = segment(&raw.id, format!("{base}.id"), problems);
    if let Some(id) = &id
        && !seen.insert(id.as_str().to_owned())
    {
        problems.add(
            format!("{base}.id"),
            Some(&raw.id),
            format!("duplicate sink id '{id}'"),
        );
        ok = false;
    }

    let kind = match raw.kind.value.as_str() {
        "mqtt-json" => Some(SinkKind::MqttJson),
        "mqtt-sparkplug" => Some(SinkKind::MqttSparkplug),
        "http-push" => Some(SinkKind::HttpPush),
        "influxdb" => Some(SinkKind::InfluxDb),
        "postgresql" => Some(SinkKind::Postgres),
        "mssql" => Some(SinkKind::Mssql),
        "kafka" => Some(SinkKind::Kafka),
        "file" => Some(SinkKind::File),
        "amqp" => Some(SinkKind::Amqp),
        "opcua-server" => Some(SinkKind::OpcUaServer),
        other => {
            problems.add(
                format!("{base}.type"),
                Some(&raw.kind),
                format!(
                    "unknown sink type '{other}'; expected mqtt-json, mqtt-sparkplug, http-push, influxdb, postgresql, mssql, kafka, file, amqp or opcua-server"
                ),
            );
            None
        }
    };

    let http_kind = matches!(kind, Some(SinkKind::HttpPush | SinkKind::InfluxDb));
    let file = validate_file(&base, raw, kind, problems);
    let parsed =
        match kind {
            Some(SinkKind::Postgres) => parse_database_url(&raw.url.value, "postgresql", 5432)
                .map(|(url, name)| (url, Some(name))),
            Some(SinkKind::Mssql) => parse_database_url(&raw.url.value, "mssql", 1433)
                .map(|(url, name)| (url, Some(name))),
            Some(SinkKind::InfluxDb) => parse_http_url(&raw.url.value).and_then(|(url, path)| {
                if path.starts_with('/') && path.len() > 1 && !path.starts_with("/?") {
                    Ok((url, Some(path)))
                } else {
                    Err("expected the write URL, like https://host:8086/api/v2/write?org=o&bucket=b"
                    .into())
                }
            }),
            Some(SinkKind::Kafka) => parse_kafka_url(&raw.url.value).map(|url| (url, None)),
            Some(SinkKind::Amqp) => {
                parse_amqp_url(&raw.url.value).map(|(url, vhost)| (url, Some(vhost)))
            }
            Some(SinkKind::OpcUaServer) => parse_opcua_url(&raw.url.value).map(|url| (url, None)),
            // Read by `validate_file`, which has reported what is wrong with it.
            Some(SinkKind::File) => Ok((
                file.as_ref()
                    .map_or_else(folder_url, |(url, _)| url.clone()),
                None,
            )),
            _ if http_kind => parse_http_url(&raw.url.value).map(|(url, path)| (url, Some(path))),
            _ => parse_url(&raw.url.value).map(|url| (url, None)),
        };
    // The path of an HTTP URL, or the database name.
    let mut http_path = None;
    let url = match parsed {
        Ok((url, path)) => {
            http_path = path;
            Some(url)
        }
        Err(message) => {
            problems.add(format!("{base}.url"), Some(&raw.url), message);
            None
        }
    };

    let mqtt_version = match raw.mqtt_version.as_ref() {
        None => Some(MqttVersion::V311),
        Some(v) => match v.value.as_str() {
            "3.1.1" => Some(MqttVersion::V311),
            "5" => Some(MqttVersion::V5),
            other => {
                problems.add(
                    format!("{base}.mqtt_version"),
                    Some(v),
                    format!("unsupported MQTT version '{other}'; expected 3.1.1 or 5"),
                );
                None
            }
        },
    };

    let qos = match raw.qos.as_ref() {
        None => Some(1),
        Some(q) if q.value <= 1 => Some(q.value),
        Some(q) => {
            problems.add(
                format!("{base}.qos"),
                Some(q),
                format!("qos {} is not valid; expected 0 or 1 (ADR-0005)", q.value),
            );
            None
        }
    };

    let password = match raw.password.as_ref() {
        None => None,
        Some(p) => match SecretRef::parse(&p.value) {
            Ok(r) => Some(r),
            Err(e) => {
                problems.add(format!("{base}.password"), Some(p), e.to_string());
                None
            }
        },
    };
    // Without a user name the password of a push sink is a bearer token.
    if raw.password.is_some() && raw.username.is_none() && !http_kind {
        problems.add(
            format!("{base}.username"),
            None::<&Spanned<()>>,
            "password is set but username is missing",
        );
        ok = false;
    }

    if kind.is_some_and(SinkKind::is_mqtt)
        && raw.password.is_some()
        && raw.allow_password_without_tls != Some(true)
        && url.as_ref().is_some_and(BrokerUrl::leaks_passwords)
    {
        problems.add(format!("{base}.url"), Some(&raw.url), PASSWORD_WITHOUT_TLS);
        ok = false;
    }

    if raw.ca_file.is_some() && kind == Some(SinkKind::OpcUaServer) {
        problems.add::<()>(
            format!("{base}.ca_file"),
            None,
            "ca_file is not used by type opcua-server",
        );
        ok = false;
    } else if raw.ca_file.is_some() && url.as_ref().is_some_and(|u| !u.tls) {
        problems.add(
            format!("{base}.ca_file"),
            Some(&raw.url),
            match kind {
                Some(SinkKind::HttpPush | SinkKind::InfluxDb) => "ca_file needs an https:// URL",
                Some(SinkKind::Postgres | SinkKind::Mssql) => {
                    "ca_file needs TLS: remove sslmode=disable"
                }
                Some(SinkKind::Kafka) => "ca_file needs a kafkas:// URL",
                Some(SinkKind::Amqp) => "ca_file needs an amqps:// URL",
                Some(SinkKind::File) => "ca_file needs s3:// without an http:// s3_endpoint",
                _ => "ca_file needs an mqtts:// URL",
            },
        );
        ok = false;
    }

    if let Some(problem) = client_identity_problem(
        raw.client_cert_file.as_ref(),
        raw.client_key_file.as_ref(),
        url.as_ref().is_some_and(|u| !u.tls),
    ) {
        problems.add(format!("{base}.client_cert_file"), Some(&raw.url), problem);
        ok = false;
    }

    if let Some(c) = &raw.client_id
        && (c.value.is_empty() || c.value.len() > 128 || c.value.contains(['\0', '/']))
    {
        problems.add(
            format!("{base}.client_id"),
            Some(c),
            "client_id must be 1 to 128 characters without '/' or NUL",
        );
        ok = false;
    }

    let heartbeat_s = match raw.heartbeat_s.as_ref() {
        None => Some(DEFAULT_HEARTBEAT_S),
        Some(h) if (1..=3600).contains(&h.value) => Some(h.value),
        Some(h) => {
            problems.add(
                format!("{base}.heartbeat_s"),
                Some(h),
                format!(
                    "heartbeat_s {} is out of range; expected 1 to 3600",
                    h.value
                ),
            );
            None
        }
    };

    let sparkplug = match kind {
        Some(SinkKind::MqttSparkplug) => {
            let before = problems.0.len();
            // Keys of the JSON UNS sink mean nothing here; say so instead of ignoring them.
            for (key, set) in [
                ("retain", raw.retain.is_some()),
                ("retained_refresh", raw.retained_refresh.is_some()),
                ("heartbeat_s", raw.heartbeat_s.is_some()),
                (
                    "include_source_mapping",
                    raw.include_source_mapping.is_some(),
                ),
            ] {
                if set {
                    problems.add::<()>(
                        format!("{base}.{key}"),
                        None,
                        format!("{key} is only valid for type mqtt-json"),
                    );
                }
            }
            let s = validate_sparkplug(&base, raw, node, problems);
            if problems.0.len() > before { None } else { s }
        }
        Some(SinkKind::MqttJson) => {
            for (key, set) in [
                ("group_id", raw.group_id.is_some()),
                ("edge_node_id", raw.edge_node_id.is_some()),
                ("primary_host_id", raw.primary_host_id.is_some()),
                (
                    "rebirth_min_interval_s",
                    raw.rebirth_min_interval_s.is_some(),
                ),
            ] {
                if set {
                    problems.add::<()>(
                        format!("{base}.{key}"),
                        None,
                        format!("{key} is only valid for type mqtt-sparkplug"),
                    );
                    ok = false;
                }
            }
            None
        }
        Some(
            other @ (SinkKind::HttpPush
            | SinkKind::InfluxDb
            | SinkKind::Postgres
            | SinkKind::Mssql
            | SinkKind::Kafka
            | SinkKind::File
            | SinkKind::Amqp
            | SinkKind::OpcUaServer),
        ) => {
            let type_name = match other {
                SinkKind::HttpPush => "http-push",
                SinkKind::InfluxDb => "influxdb",
                SinkKind::Kafka => "kafka",
                SinkKind::Mssql => "mssql",
                SinkKind::File => "file",
                SinkKind::Amqp => "amqp",
                SinkKind::OpcUaServer => "opcua-server",
                _ => "postgresql",
            };
            for (key, set) in [
                ("mqtt_version", raw.mqtt_version.is_some()),
                ("qos", raw.qos.is_some()),
                ("client_id", raw.client_id.is_some()),
                ("retain", raw.retain.is_some()),
                ("retained_refresh", raw.retained_refresh.is_some()),
                ("group_id", raw.group_id.is_some()),
                ("edge_node_id", raw.edge_node_id.is_some()),
                ("primary_host_id", raw.primary_host_id.is_some()),
                (
                    "rebirth_min_interval_s",
                    raw.rebirth_min_interval_s.is_some(),
                ),
            ] {
                if set {
                    problems.add::<()>(
                        format!("{base}.{key}"),
                        None,
                        format!("{key} is not used by type {type_name}"),
                    );
                    ok = false;
                }
            }
            let database = matches!(other, SinkKind::Postgres | SinkKind::Mssql);
            if database && raw.username.is_none() {
                problems.add::<()>(format!("{base}.username"), None, "username is required");
                ok = false;
            }
            if other == SinkKind::Mssql && raw.client_cert_file.is_some() {
                problems.add::<()>(
                    format!("{base}.client_cert_file"),
                    None,
                    "client_cert_file is not used by type mssql",
                );
                ok = false;
            }
            if other == SinkKind::File {
                let s3 = matches!(
                    file.as_ref().map(|(_, f)| &f.target),
                    Some(FileSinkTarget::S3 { .. })
                );
                if s3 && (raw.username.is_none() || raw.password.is_none()) {
                    problems.add::<()>(
                        format!("{base}.password"),
                        None,
                        "s3 needs the access key id as username and the secret key as password",
                    );
                    ok = false;
                }
                if !s3 && (raw.username.is_some() || raw.password.is_some()) {
                    problems.add::<()>(
                        format!("{base}.username"),
                        None,
                        "a folder takes no username and password",
                    );
                    ok = false;
                }
                for (key, set) in [
                    ("client_cert_file", raw.client_cert_file.is_some()),
                    ("batch_max", raw.batch_max.is_some()),
                ] {
                    if set {
                        problems.add::<()>(
                            format!("{base}.{key}"),
                            None,
                            format!("{key} is not used by type file"),
                        );
                        ok = false;
                    }
                }
            }
            if other == SinkKind::OpcUaServer {
                if raw.client_cert_file.is_some() {
                    problems.add::<()>(
                        format!("{base}.client_cert_file"),
                        None,
                        "client_cert_file is not used by type opcua-server",
                    );
                    ok = false;
                }
                for (key, set) in [
                    ("username", raw.username.is_some()),
                    ("password", raw.password.is_some()),
                    ("server_cert_file", raw.server_cert_file.is_some()),
                    ("server_key_file", raw.server_key_file.is_some()),
                ] {
                    if !set {
                        problems.add::<()>(
                            format!("{base}.{key}"),
                            None,
                            format!("{key} is required"),
                        );
                        ok = false;
                    }
                }
            }
            if other == SinkKind::Amqp {
                if raw.client_cert_file.is_some() {
                    problems.add::<()>(
                        format!("{base}.client_cert_file"),
                        None,
                        "client_cert_file is not used by type amqp",
                    );
                    ok = false;
                }
                if raw.username.is_some() != raw.password.is_some() {
                    problems.add::<()>(
                        format!("{base}.password"),
                        None,
                        "amqp takes a username and a password together",
                    );
                    ok = false;
                }
            }
            if !database
                && other != SinkKind::File
                && (raw.password.is_some() || raw.username.is_some())
                && url.as_ref().is_some_and(|u| !u.tls)
            {
                problems.add(
                    format!("{base}.url"),
                    Some(&raw.url),
                    if other == SinkKind::Kafka {
                        "credentials are only sent over kafkas://"
                    } else if other == SinkKind::Amqp {
                        "credentials are only sent over amqps://"
                    } else {
                        "credentials are only sent over https://"
                    },
                );
                ok = false;
            }
            None
        }
        None => None,
    };
    if kind.is_some_and(SinkKind::is_mqtt) && raw.batch_max.is_some() {
        problems.add::<()>(
            format!("{base}.batch_max"),
            None,
            "batch_max is not used by an MQTT sink",
        );
        ok = false;
    }
    let table = match raw.table.as_ref() {
        None => Some(DEFAULT_TABLE.to_owned()),
        Some(t) if !matches!(kind, Some(SinkKind::Postgres | SinkKind::Mssql)) => {
            problems.add(
                format!("{base}.table"),
                Some(t),
                "table is only valid for type postgresql or mssql",
            );
            ok = false;
            None
        }
        Some(t) if table_name_ok(&t.value) => Some(t.value.clone()),
        Some(t) => {
            problems.add(
                format!("{base}.table"),
                Some(t),
                "expected table or schema.table of lower case letters, digits and '_'",
            );
            None
        }
    };
    let (topic, sasl) = validate_kafka(&base, raw, kind, problems);
    if kind == Some(SinkKind::Kafka) && raw.username.is_some() && raw.password.is_none() {
        problems.add::<()>(format!("{base}.password"), None, "password is required");
        ok = false;
    }
    let exchange = match raw.exchange.as_ref() {
        None => Some("amq.topic".to_owned()),
        Some(e) if kind != Some(SinkKind::Amqp) => {
            problems.add(
                format!("{base}.exchange"),
                Some(e),
                "exchange is only valid for type amqp",
            );
            ok = false;
            None
        }
        Some(e) if e.value.len() <= 127 && !e.value.chars().any(char::is_control) => {
            Some(e.value.clone())
        }
        Some(e) => {
            problems.add(
                format!("{base}.exchange"),
                Some(e),
                "expected at most 127 characters",
            );
            None
        }
    };
    for (key, value) in [
        ("server_cert_file", &raw.server_cert_file),
        ("server_key_file", &raw.server_key_file),
        ("application_uri", &raw.application_uri),
    ] {
        if let Some(value) = value
            && kind != Some(SinkKind::OpcUaServer)
        {
            problems.add(
                format!("{base}.{key}"),
                Some(value),
                format!("{key} is only valid for type opcua-server"),
            );
            ok = false;
        }
    }
    let application_uri = match raw.application_uri.as_ref() {
        None => node.map(|n| format!("urn:heptgon:{}", n.id)),
        Some(u)
            if u.value.len() <= 255
                && u.value.starts_with("urn:")
                && u.value.chars().all(|c| c.is_ascii_graphic()) =>
        {
            Some(u.value.clone())
        }
        Some(u) => {
            problems.add(
                format!("{base}.application_uri"),
                Some(u),
                "expected a URN like urn:heptgon:plant-gateway",
            );
            ok = false;
            None
        }
    };
    let batch_max = match raw.batch_max.as_ref() {
        None if kind == Some(SinkKind::HttpPush) => Some(DEFAULT_BATCH_MAX),
        None => Some(DEFAULT_DATABASE_BATCH_MAX),
        Some(b) if (1..=1000).contains(&b.value) => Some(b.value),
        Some(b) => {
            problems.add(
                format!("{base}.batch_max"),
                Some(b),
                format!("batch_max {} is out of range; expected 1 to 1000", b.value),
            );
            None
        }
    };
    if kind == Some(SinkKind::File) && file.is_none() {
        ok = false;
    }
    if kind == Some(SinkKind::MqttSparkplug) && sparkplug.is_none() {
        ok = false;
    }

    let queue = match raw.queue.as_ref() {
        Some(q) => validate_queue(&format!("{base}.queue"), q, problems),
        None => {
            problems.add::<()>(
                format!("{base}.queue"),
                None,
                "queue is required: choose overflow: drop_oldest or drop_newest",
            );
            None
        }
    };

    if !ok || raw.password.is_some() && password.is_none() {
        return None;
    }
    Some(SinkConfig {
        id: id?,
        kind: kind?,
        url: url?,
        mqtt_version: mqtt_version?,
        qos: qos?,
        client_id: raw.client_id.as_ref().map(|c| c.value.clone()),
        username: raw.username.clone(),
        password,
        ca_file: raw.ca_file.as_ref().map(PathBuf::from),
        client_cert_file: raw.client_cert_file.as_ref().map(PathBuf::from),
        client_key_file: raw.client_key_file.as_ref().map(PathBuf::from),
        // Only a broker keeps retained state.
        retain: kind.is_some_and(SinkKind::is_mqtt) && raw.retain.unwrap_or(true),
        retained_refresh: kind.is_some_and(SinkKind::is_mqtt)
            && raw.retained_refresh.unwrap_or(true),
        heartbeat_s: heartbeat_s?,
        include_source_mapping: raw.include_source_mapping.unwrap_or(false),
        queue: queue?,
        sparkplug,
        http: match &http_path {
            Some(path) if http_kind => Some(HttpPushSettings {
                path: path.clone(),
                batch_max: batch_max?,
            }),
            _ => None,
        },
        kafka: match kind {
            Some(SinkKind::Kafka) => Some(KafkaSettings {
                topic: topic?,
                sasl: sasl?,
                batch_max: batch_max?,
            }),
            _ => None,
        },
        database: match http_path.clone() {
            Some(name) if matches!(kind, Some(SinkKind::Postgres | SinkKind::Mssql)) => {
                Some(DatabaseSettings {
                    name,
                    table: table?,
                    batch_max: batch_max?,
                })
            }
            _ => None,
        },
        file: file.map(|(_, settings)| settings),
        amqp: match http_path {
            Some(vhost) if kind == Some(SinkKind::Amqp) => Some(AmqpSettings {
                vhost,
                exchange: exchange?,
                batch_max: batch_max?,
            }),
            _ => None,
        },
        opcua_server: match kind {
            Some(SinkKind::OpcUaServer) => Some(OpcUaServerSettings {
                certificate: PathBuf::from(&raw.server_cert_file.as_ref()?.value),
                private_key: PathBuf::from(&raw.server_key_file.as_ref()?.value),
                application_uri: application_uri?,
                batch_max: batch_max?,
            }),
            _ => None,
        },
    })
}

/// The server of a folder: none.
fn folder_url() -> BrokerUrl {
    BrokerUrl {
        host: String::new(),
        port: 0,
        tls: false,
    }
}

/// The keys of a `file` output, and the server its URL means.
fn validate_file(
    base: &str,
    raw: &RawSink,
    kind: Option<SinkKind>,
    problems: &mut Problems,
) -> Option<(BrokerUrl, FileSinkSettings)> {
    if kind != Some(SinkKind::File) {
        for (key, set) in [
            ("format", raw.format.is_some()),
            ("rotate_s", raw.rotate_s.is_some()),
            ("region", raw.region.is_some()),
            ("s3_endpoint", raw.s3_endpoint.is_some()),
        ] {
            if set {
                problems.add::<()>(
                    format!("{base}.{key}"),
                    None,
                    format!("{key} is only valid for type file"),
                );
            }
        }
        return None;
    }
    let before = problems.0.len();
    let parquet = match raw.format.as_ref().map(|f| f.value.as_str()) {
        None | Some("csv") => false,
        Some("parquet") => true,
        Some(_) => {
            problems.add(
                format!("{base}.format"),
                raw.format.as_ref(),
                "expected csv or parquet",
            );
            false
        }
    };
    let rotate = raw.rotate_s.as_ref().map_or(300, |r| r.value);
    if !(10..=86400).contains(&rotate) {
        problems.add(
            format!("{base}.rotate_s"),
            raw.rotate_s.as_ref(),
            format!("rotate_s {rotate} is out of range; expected 10 to 86400"),
        );
    }
    let url = &raw.url.value;
    let (server, target) = if let Some(path) = url.strip_prefix("file://") {
        for (key, set) in [("region", &raw.region), ("s3_endpoint", &raw.s3_endpoint)] {
            if let Some(value) = set {
                problems.add(
                    format!("{base}.{key}"),
                    Some(value),
                    format!("{key} is only used with s3://"),
                );
            }
        }
        if !path.starts_with('/') || path.len() < 2 || path.contains("/..") {
            problems.add(
                format!("{base}.url"),
                Some(&raw.url),
                "expected a folder like file:///var/lib/heptgon/export",
            );
        }
        (folder_url(), FileSinkTarget::Folder(PathBuf::from(path)))
    } else if let Some(rest) = url.strip_prefix("s3://") {
        let (bucket, prefix) = rest.split_once('/').unwrap_or((rest, ""));
        let prefix = prefix.trim_end_matches('/');
        let bucket_ok = (3..=63).contains(&bucket.len())
            && bucket
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
            && bucket.starts_with(|c: char| c.is_ascii_alphanumeric());
        let prefix_ok = prefix.len() <= 512
            && !prefix.split('/').any(|p| p == "." || p == "..")
            && !prefix.contains(['?', '#'])
            && !prefix.chars().any(char::is_control);
        if !bucket_ok || !prefix_ok {
            problems.add(
                format!("{base}.url"),
                Some(&raw.url),
                "expected s3://bucket or s3://bucket/folder",
            );
        }
        let region = raw.region.as_ref().map(|r| r.value.clone());
        let region_ok = region.as_ref().is_some_and(|r| {
            (1..=32).contains(&r.len())
                && r.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
        if !region_ok {
            problems.add(
                format!("{base}.region"),
                raw.region.as_ref(),
                "region is required with s3://, like eu-central-1",
            );
        }
        let region = region.unwrap_or_default();
        let server = match &raw.s3_endpoint {
            None => BrokerUrl {
                host: format!("s3.{region}.amazonaws.com"),
                port: 443,
                tls: true,
            },
            Some(endpoint) => match parse_http_url(&endpoint.value) {
                Ok((server, path)) if path == "/" => server,
                _ => {
                    problems.add(
                        format!("{base}.s3_endpoint"),
                        Some(endpoint),
                        "expected a server like https://host:9000",
                    );
                    folder_url()
                }
            },
        };
        let target = FileSinkTarget::S3 {
            region,
            bucket: bucket.to_owned(),
            prefix: prefix.to_owned(),
        };
        (server, target)
    } else {
        problems.add(
            format!("{base}.url"),
            Some(&raw.url),
            "expected file:///folder or s3://bucket/folder",
        );
        return None;
    };
    (problems.0.len() == before).then(|| {
        (
            server,
            FileSinkSettings {
                parquet,
                rotate: Duration::from_secs(u64::from(rotate)),
                target,
            },
        )
    })
}

/// A Sparkplug topic level: not empty, at most 128 bytes, none of `/`, `+`, `#`, NUL.
fn check_level(path: String, value: &Spanned<String>, problems: &mut Problems) -> Option<String> {
    let v = &value.value;
    if v.is_empty() || v.len() > 128 || v.contains(['/', '+', '#', '\0']) {
        problems.add(
            path,
            Some(value),
            "must be 1 to 128 bytes without '/', '+', '#' or NUL (it becomes a topic level)",
        );
        return None;
    }
    Some(v.clone())
}

fn validate_sparkplug(
    base: &str,
    raw: &RawSink,
    node: Option<&NodeConfig>,
    problems: &mut Problems,
) -> Option<SparkplugSettings> {
    let group_id = match &raw.group_id {
        Some(g) => check_level(format!("{base}.group_id"), g, problems),
        None => node.map(|n| format!("{}-{}", n.enterprise, n.site)),
    };
    let edge_node_id = match &raw.edge_node_id {
        Some(e) => check_level(format!("{base}.edge_node_id"), e, problems),
        None => node.map(|n| n.id.as_str().to_owned()),
    };
    let primary_host_id = match &raw.primary_host_id {
        Some(h) => Some(check_level(format!("{base}.primary_host_id"), h, problems)?),
        None => None,
    };
    let rebirth = match raw.rebirth_min_interval_s.as_ref() {
        None => Some(DEFAULT_REBIRTH_MIN_INTERVAL_S),
        Some(r) if (1..=3600).contains(&r.value) => Some(r.value),
        Some(r) => {
            problems.add(
                format!("{base}.rebirth_min_interval_s"),
                Some(r),
                format!(
                    "rebirth_min_interval_s {} is out of range; expected 1 to 3600",
                    r.value
                ),
            );
            None
        }
    };
    Some(SparkplugSettings {
        group_id: group_id?,
        edge_node_id: edge_node_id?,
        primary_host_id,
        rebirth_min_interval: Duration::from_secs(u64::from(rebirth?)),
    })
}

/// Parses `65536`, `64KiB`, `256MiB`, `2GiB` (also `KB`, `MB`, `GB` as powers of 1024).
fn parse_size(text: &str) -> Option<u64> {
    let t = text.trim();
    let digits = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
    let (num, unit) = t.split_at(digits);
    let n: u64 = num.parse().ok()?;
    let mult: u64 = match unit.trim() {
        "" | "B" => 1,
        "KiB" | "KB" => 1024,
        "MiB" | "MB" => 1024 * 1024,
        "GiB" | "GB" => 1024 * 1024 * 1024,
        _ => return None,
    };
    n.checked_mul(mult)
}

fn validate_queue(base: &str, raw: &RawQueue, problems: &mut Problems) -> Option<QueueSettings> {
    let mut ok = true;
    let max_bytes = match raw.max_bytes.as_ref() {
        None => DEFAULT_QUEUE_BYTES,
        Some(v) => match parse_size(&v.value) {
            Some(n) if n >= MIN_QUEUE_BYTES => n,
            Some(_) => {
                problems.add(
                    format!("{base}.max_bytes"),
                    Some(v),
                    "max_bytes is too small; the minimum is 64KiB",
                );
                ok = false;
                0
            }
            None => {
                problems.add(
                    format!("{base}.max_bytes"),
                    Some(v),
                    format!(
                        "cannot read size '{}'; use a number with B, KiB, MiB or GiB, for example 256MiB",
                        v.value
                    ),
                );
                ok = false;
                0
            }
        },
    };
    let max_age_s = match raw.max_age_s.as_ref() {
        None => DEFAULT_QUEUE_AGE_S,
        Some(v) if (1..=366 * 24 * 3600).contains(&v.value) => v.value,
        Some(v) => {
            problems.add(
                format!("{base}.max_age_s"),
                Some(v),
                format!(
                    "max_age_s {} is out of range; expected 1 to 31622400",
                    v.value
                ),
            );
            ok = false;
            0
        }
    };
    let overflow = match raw.overflow.as_ref() {
        None => {
            problems.add::<()>(
                format!("{base}.overflow"),
                None,
                "overflow is required: drop_oldest keeps the newest data, drop_newest keeps what is queued",
            );
            ok = false;
            None
        }
        Some(v) => match v.value.as_str() {
            "drop_oldest" => Some(OverflowPolicy::DropOldest),
            "drop_newest" => Some(OverflowPolicy::DropNewest),
            other => {
                problems.add(
                    format!("{base}.overflow"),
                    Some(v),
                    format!(
                        "unknown overflow policy '{other}'; expected drop_oldest or drop_newest"
                    ),
                );
                ok = false;
                None
            }
        },
    };
    let interval_ms = match raw.fsync_interval_ms.as_ref() {
        None => DEFAULT_FSYNC_INTERVAL_MS,
        Some(v) if (10..=60_000).contains(&v.value) => v.value,
        Some(v) => {
            problems.add(
                format!("{base}.fsync_interval_ms"),
                Some(v),
                format!(
                    "fsync_interval_ms {} is out of range; expected 10 to 60000",
                    v.value
                ),
            );
            ok = false;
            DEFAULT_FSYNC_INTERVAL_MS
        }
    };
    let fsync = match raw.fsync.as_ref().map(|v| (v, v.value.as_str())) {
        None | Some((_, "interval")) => Some(FsyncPolicy::Interval(Duration::from_millis(
            u64::from(interval_ms),
        ))),
        Some((_, "always")) => Some(FsyncPolicy::Always),
        Some((_, "never")) => Some(FsyncPolicy::Never),
        Some((v, other)) => {
            problems.add(
                format!("{base}.fsync"),
                Some(v),
                format!("unknown fsync policy '{other}'; expected always, interval or never"),
            );
            ok = false;
            None
        }
    };
    if raw.fsync_interval_ms.is_some() && raw.fsync.as_ref().is_some_and(|v| v.value != "interval")
    {
        problems.add(
            format!("{base}.fsync_interval_ms"),
            raw.fsync_interval_ms.as_ref(),
            "fsync_interval_ms only applies to fsync: interval",
        );
        ok = false;
    }
    let inflight = match raw.inflight.as_ref() {
        None => DEFAULT_INFLIGHT,
        Some(v) if (1..=1024).contains(&v.value) => v.value,
        Some(v) => {
            problems.add(
                format!("{base}.inflight"),
                Some(v),
                format!("inflight {} is out of range; expected 1 to 1024", v.value),
            );
            ok = false;
            DEFAULT_INFLIGHT
        }
    };
    let replay = match raw.replay_max_msgs_per_s.as_ref() {
        None => DEFAULT_REPLAY_MAX_MSGS_PER_S,
        Some(v) if v.value <= 1_000_000 => v.value,
        Some(v) => {
            problems.add(
                format!("{base}.replay_max_msgs_per_s"),
                Some(v),
                "replay_max_msgs_per_s is out of range; expected 0 (no limit) to 1000000",
            );
            ok = false;
            DEFAULT_REPLAY_MAX_MSGS_PER_S
        }
    };
    if !ok {
        return None;
    }
    Some(QueueSettings {
        dir: raw.dir.as_ref().map(PathBuf::from),
        max_bytes,
        max_age: Duration::from_secs(max_age_s),
        overflow: overflow?,
        fsync: fsync?,
        inflight,
        replay_max_msgs_per_s: replay,
    })
}

fn validate_schedule(
    base: &str,
    raw: &RawConnection,
    problems: &mut Problems,
) -> Option<ScheduleSettings> {
    let mut ok = true;
    let mut range = |name: &str, v: Option<&Spanned<u32>>, lo: u32, hi: u32, default: u32| match v {
        None => default,
        Some(v) if (lo..=hi).contains(&v.value) => v.value,
        Some(v) => {
            problems.add(
                format!("{base}.{name}"),
                Some(v),
                format!("{name} {} is out of range; expected {lo} to {hi}", v.value),
            );
            ok = false;
            default
        }
    };
    let timeout = range(
        "timeout_ms",
        raw.timeout_ms.as_ref(),
        10,
        600_000,
        DEFAULT_TIMEOUT_MS,
    );
    let max_inflight = range("max_inflight", raw.max_inflight.as_ref(), 1, 64, 1);
    let rate = raw.max_reads_per_s.as_ref().map(|v| v.value);
    let _ = range(
        "max_reads_per_s",
        raw.max_reads_per_s.as_ref(),
        1,
        100_000,
        1,
    );
    let max_batch = range(
        "max_batch",
        raw.max_batch.as_ref(),
        1,
        10_000,
        DEFAULT_MAX_BATCH,
    );
    let jitter = range(
        "start_jitter_ms",
        raw.start_jitter_ms.as_ref(),
        0,
        MAX_INTERVAL_MS,
        0,
    );
    if !ok {
        return None;
    }
    Some(ScheduleSettings {
        timeout: Duration::from_millis(u64::from(timeout)),
        max_inflight,
        max_reads_per_s: rate,
        max_batch,
        start_jitter: raw
            .start_jitter_ms
            .as_ref()
            .map(|_| Duration::from_millis(u64::from(jitter))),
    })
}

fn is_numeric(t: &DataType) -> bool {
    matches!(
        t,
        DataType::Int8
            | DataType::Int16
            | DataType::Int32
            | DataType::Int64
            | DataType::UInt8
            | DataType::UInt16
            | DataType::UInt32
            | DataType::UInt64
            | DataType::Float32
            | DataType::Float64
    )
}

fn validate_transform(
    base: &str,
    raw: &RawPoint,
    data_type: Option<&DataType>,
    problems: &mut Problems,
) -> Option<TransformSettings> {
    let mut ok = true;
    let mut out = TransformSettings::default();
    let numeric = data_type.is_none_or(is_numeric);
    if let Some(sc) = &raw.scale {
        let factor = sc.factor.unwrap_or(1.0);
        let offset = sc.offset.unwrap_or(0.0);
        if !numeric {
            problems.add::<()>(format!("{base}.scale"), None, "scale needs a numeric type");
            ok = false;
        }
        if !factor.is_finite() || factor == 0.0 || !offset.is_finite() {
            problems.add::<()>(
                format!("{base}.scale"),
                None,
                "factor must be finite and not zero, offset must be finite",
            );
            ok = false;
        }
        out.scale = Some(Scale { factor, offset });
    }
    if let Some(db) = &raw.deadband {
        if !numeric {
            problems.add::<()>(
                format!("{base}.deadband"),
                None,
                "deadband needs a numeric type",
            );
            ok = false;
        }
        match (db.abs, db.percent) {
            (Some(a), None) if a.is_finite() && a >= 0.0 => out.deadband = Some(Deadband::Abs(a)),
            (None, Some(p)) if p.is_finite() && (0.0..=100.0).contains(&p) => {
                out.deadband = Some(Deadband::Percent(p));
            }
            (Some(_), Some(_)) => {
                problems.add::<()>(
                    format!("{base}.deadband"),
                    None,
                    "set either abs or percent, not both",
                );
                ok = false;
            }
            (None, None) => {
                problems.add::<()>(
                    format!("{base}.deadband"),
                    None,
                    "set abs (not negative) or percent (0 to 100)",
                );
                ok = false;
            }
            _ => {
                problems.add::<()>(
                    format!("{base}.deadband"),
                    None,
                    "abs must be a finite number not below 0, percent between 0 and 100",
                );
                ok = false;
            }
        }
    }
    let secs =
        |name: &str, v: Option<&Spanned<u32>>, problems: &mut Problems, ok: &mut bool| match v {
            None => None,
            Some(v) if (1..=86_400).contains(&v.value) => {
                Some(Duration::from_secs(u64::from(v.value)))
            }
            Some(v) => {
                problems.add(
                    format!("{base}.{name}"),
                    Some(v),
                    format!("{name} {} is out of range; expected 1 to 86400", v.value),
                );
                *ok = false;
                None
            }
        };
    out.heartbeat = secs("heartbeat_s", raw.heartbeat_s.as_ref(), problems, &mut ok);
    out.stale_after = secs(
        "stale_after_s",
        raw.stale_after_s.as_ref(),
        problems,
        &mut ok,
    );
    if let Some(bit) = &raw.bit {
        if bit.value > 63 {
            problems.add(
                format!("{base}.bit"),
                Some(bit),
                format!("bit {} is out of range; expected 0 to 63", bit.value),
            );
            ok = false;
        }
        if data_type.is_some_and(|t| *t != DataType::Bool) {
            problems.add(
                format!("{base}.bit"),
                Some(bit),
                "bit extracts a bool: declare type: bool",
            );
            ok = false;
        }
        if raw.scale.is_some() || raw.deadband.is_some() {
            problems.add(
                format!("{base}.bit"),
                Some(bit),
                "bit cannot be combined with scale or deadband",
            );
            ok = false;
        }
        out.bit = Some(bit.value);
    }
    if let Some(alarm) = &raw.alarm {
        let hysteresis = alarm.hysteresis.unwrap_or(0.0);
        let severity = alarm.severity.unwrap_or(500);
        let limits = [alarm.high, alarm.low];
        let message = if !numeric || raw.bit.is_some() {
            Some("alarm needs a numeric type")
        } else if limits.iter().all(Option::is_none) {
            Some("set high, low or both")
        } else if limits.iter().flatten().any(|v| !v.is_finite()) {
            Some("high and low must be finite numbers")
        } else if alarm.high.zip(alarm.low).is_some_and(|(h, l)| h <= l) {
            Some("high must be above low")
        } else if !hysteresis.is_finite() || hysteresis < 0.0 {
            Some("hysteresis must not be negative")
        } else if !(1..=1000).contains(&severity) {
            Some("severity must be 1 to 1000")
        } else {
            None
        };
        if let Some(message) = message {
            problems.add::<()>(format!("{base}.alarm"), None, message);
            ok = false;
        }
        out.limits = Some(LimitSettings {
            high: alarm.high,
            low: alarm.low,
            hysteresis,
            severity,
        });
    }
    ok.then_some(out)
}

/// The topic and mechanism of a Kafka sink; both keys are refused elsewhere.
fn validate_kafka(
    base: &str,
    raw: &RawSink,
    kind: Option<SinkKind>,
    problems: &mut Problems,
) -> (Option<String>, Option<SaslMechanism>) {
    if kind != Some(SinkKind::Kafka) {
        for (key, set) in [("topic", &raw.topic), ("sasl", &raw.sasl)] {
            if let Some(value) = set {
                problems.add(
                    format!("{base}.{key}"),
                    Some(value),
                    format!("{key} is only valid for type kafka"),
                );
            }
        }
        return (None, None);
    }
    let topic = match raw.topic.as_ref() {
        None => Some("heptgon".to_owned()),
        Some(t) if topic_name_ok(&t.value) => Some(t.value.clone()),
        Some(t) => {
            problems.add(
                format!("{base}.topic"),
                Some(t),
                "expected 1 to 249 letters, digits, '.', '_' or '-'",
            );
            None
        }
    };
    let sasl = match raw.sasl.as_ref() {
        None => Some(SaslMechanism::Plain),
        Some(m) => {
            let found = match m.value.as_str() {
                "plain" => Some(SaslMechanism::Plain),
                "scram-sha-256" => Some(SaslMechanism::ScramSha256),
                "scram-sha-512" => Some(SaslMechanism::ScramSha512),
                _ => None,
            };
            if found.is_none() {
                problems.add(
                    format!("{base}.sasl"),
                    Some(m),
                    "expected plain, scram-sha-256 or scram-sha-512",
                );
            } else if raw.username.is_none() {
                problems.add(format!("{base}.sasl"), Some(m), "sasl needs a username");
                return (topic, None);
            }
            found
        }
    };
    (topic, sasl)
}

fn topic_name_ok(name: &str) -> bool {
    (1..=249).contains(&name.len())
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// `kafka://host[:port]` (plain) or `kafkas://host[:port]` (TLS): one bootstrap broker.
fn parse_kafka_url(text: &str) -> Result<BrokerUrl, String> {
    let expected = "expected a URL like kafkas://host:9093";
    let (tls, authority) = if let Some(rest) = text.strip_prefix("kafkas://") {
        (true, rest)
    } else {
        (false, text.strip_prefix("kafka://").ok_or(expected)?)
    };
    if authority.contains([',', '/', '?', '@']) {
        return Err(
            "give one broker as host:port; the rest of the cluster is found from it".into(),
        );
    }
    let mut url = parse_url(&format!("mqtt://{authority}"))?;
    url.tls = tls;
    let given = authority
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok());
    if !given {
        url.port = 9092;
    }
    Ok(url)
}

fn table_name_ok(name: &str) -> bool {
    let part = |p: &str| {
        (1..=63).contains(&p.len())
            && p.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            && !p.starts_with(|c: char| c.is_ascii_digit())
    };
    let parts: Vec<_> = name.split('.').collect();
    parts.len() <= 2 && parts.iter().all(|p| part(p))
}

/// `scheme://host[:port]/database[?sslmode=require|disable]`: TLS unless disabled.
fn parse_database_url(text: &str, scheme: &str, port: u16) -> Result<(BrokerUrl, String), String> {
    let expected = format!("expected a URL like {scheme}://host:{port}/database");
    let rest = text
        .strip_prefix(&format!("{scheme}://"))
        .ok_or_else(|| expected.clone())?;
    let (authority, tail) = rest.split_once('/').ok_or_else(|| expected.clone())?;
    let (name, query) = tail.split_once('?').unwrap_or((tail, ""));
    let name_ok = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    if name.is_empty() || name.len() > 63 || !name.chars().all(name_ok) {
        return Err(expected);
    }
    let tls = match query {
        "" | "sslmode=require" => true,
        "sslmode=disable" => false,
        _ => return Err("the only option is sslmode=require or sslmode=disable".into()),
    };
    let mut url = parse_url(&format!("mqtt://{authority}"))?;
    url.tls = tls;
    let given = authority
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok());
    if !given {
        url.port = port;
    }
    Ok((url, name.to_owned()))
}

/// `amqp[s]://host[:port][/vhost]`: the server and the virtual host, `/` when none is named.
fn parse_amqp_url(text: &str) -> Result<(BrokerUrl, String), String> {
    let expected = "expected a URL like amqps://host:5671 or amqps://host:5671/vhost";
    let (tls, rest) = if let Some(rest) = text.strip_prefix("amqps://") {
        (true, rest)
    } else if let Some(rest) = text.strip_prefix("amqp://") {
        (false, rest)
    } else {
        return Err(expected.into());
    };
    let (authority, vhost) = rest.split_once('/').unwrap_or((rest, ""));
    let name_ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
    if vhost.len() > 127 || !vhost.chars().all(name_ok) {
        return Err(expected.into());
    }
    let mut url = parse_url(&format!("mqtt://{authority}"))?;
    url.tls = tls;
    let given = authority
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok());
    if !given {
        url.port = if tls { 5671 } else { 5672 };
    }
    let vhost = if vhost.is_empty() { "/" } else { vhost };
    Ok((url, vhost.to_owned()))
}

/// `opc.tcp://host[:port]`: the address the OPC UA server listens on.
fn parse_opcua_url(text: &str) -> Result<BrokerUrl, String> {
    let expected = "expected a URL like opc.tcp://192.0.2.10:4840";
    let authority = text.strip_prefix("opc.tcp://").ok_or(expected)?;
    if authority.contains(['/', '?', '#', '@']) {
        return Err(expected.into());
    }
    let mut url = parse_url(&format!("mqtt://{authority}"))?;
    // The one security policy encrypts.
    url.tls = true;
    let given = authority
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok());
    if !given {
        url.port = 4840;
    }
    Ok(url)
}

/// `http(s)://host[:port][/path]`: the server, and the path and query.
fn parse_http_url(text: &str) -> Result<(BrokerUrl, String), String> {
    let (tls, rest) = if let Some(rest) = text.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = text.strip_prefix("http://") {
        (false, rest)
    } else {
        return Err("expected a URL like https://host/path".into());
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if tail.contains('#') || !tail.chars().all(|c| c.is_ascii_graphic()) {
        return Err("the path must be ASCII without spaces or a fragment".into());
    }
    let path = if tail.starts_with('/') {
        tail.to_owned()
    } else {
        format!("/{tail}")
    };
    // Host and port are read as those of a broker.
    let (scheme, default_port) = if tls { ("mqtts", 443) } else { ("mqtt", 80) };
    let mut url = parse_url(&format!("{scheme}://{authority}"))?;
    let given = authority
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok());
    if !given {
        url.port = default_port;
    }
    Ok((url, path))
}

fn parse_url(text: &str) -> Result<BrokerUrl, String> {
    let (tls, rest, default_port) = if let Some(rest) = text.strip_prefix("mqtts://") {
        (true, rest, 8883_u16)
    } else if let Some(rest) = text.strip_prefix("mqtt://") {
        (false, rest, 1883_u16)
    } else {
        return Err("expected a URL like mqtt://host:1883 or mqtts://host:8883".into());
    };
    if rest.contains('@') {
        return Err(
            "user and password must not be part of the URL; use username and password: ${env:NAME}"
                .into(),
        );
    }
    if rest.contains(['/', '?', '#']) {
        return Err("the URL must not have a path, query or fragment".into());
    }
    let (host, port) = if let Some(bracketed) = rest.strip_prefix('[') {
        let (host, after) = bracketed
            .split_once(']')
            .ok_or("unclosed '[' in IPv6 address")?;
        let port = match after.strip_prefix(':') {
            Some(p) => Some(p),
            None if after.is_empty() => None,
            None => return Err("unexpected text after the IPv6 address".into()),
        };
        (host, port)
    } else {
        match rest.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (rest, None),
        }
    };
    if host.is_empty() {
        return Err("the URL has no host".into());
    }
    let valid_host = host.parse::<IpAddr>().is_ok()
        || host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    if !valid_host {
        return Err(format!("'{host}' is not a valid host name"));
    }
    let port = match port {
        None => default_port,
        Some(p) => p
            .parse::<u16>()
            .ok()
            .filter(|&p| p != 0)
            .ok_or_else(|| format!("'{p}' is not a valid port (1 to 65535)"))?,
    };
    Ok(BrokerUrl {
        host: host.to_owned(),
        port,
        tls,
    })
}

fn interval(
    value: Option<&Spanned<u32>>,
    default: Duration,
    path: String,
    problems: &mut Problems,
) -> Option<Duration> {
    match value {
        None => Some(default),
        Some(v) if (MIN_INTERVAL_MS..=MAX_INTERVAL_MS).contains(&v.value) => {
            Some(Duration::from_millis(u64::from(v.value)))
        }
        Some(v) => {
            problems.add(
                path,
                Some(v),
                format!(
                    "interval_ms {} is out of range; expected {MIN_INTERVAL_MS} to {MAX_INTERVAL_MS}",
                    v.value
                ),
            );
            None
        }
    }
}

fn validate_connection(
    index: usize,
    raw: &RawConnection,
    hierarchy: Option<&Hierarchy>,
    seen: &mut HashSet<String>,
    point_ids: &mut HashMap<PointId, String>,
    problems: &mut Problems,
) -> Option<ConnectionConfig> {
    let base = format!("connections[{index}]");
    let mut ok = true;

    let id = segment(&raw.id, format!("{base}.id"), problems);
    if let Some(id) = &id
        && !seen.insert(id.as_str().to_owned())
    {
        problems.add(
            format!("{base}.id"),
            Some(&raw.id),
            format!("duplicate connection id '{id}'"),
        );
        ok = false;
    }

    let connector = match raw.connector.value.as_str() {
        "sim" => Some(ConnectorKind::Sim),
        "modbus" => Some(ConnectorKind::Modbus),
        "mqtt" => Some(ConnectorKind::Mqtt),
        "sparkplug" => Some(ConnectorKind::Sparkplug),
        "plugin" => Some(ConnectorKind::Plugin),
        "opcua" => Some(ConnectorKind::OpcUa),
        "s7" => Some(ConnectorKind::S7),
        "slmp" => Some(ConnectorKind::Slmp),
        "fins" => Some(ConnectorKind::Fins),
        "eip" => Some(ConnectorKind::Eip),
        "ads" => Some(ConnectorKind::Ads),
        "iec104" => Some(ConnectorKind::Iec104),
        "knx" => Some(ConnectorKind::Knx),
        "bacnet" => Some(ConnectorKind::Bacnet),
        "snmp" => Some(ConnectorKind::Snmp),
        "dnp3" => Some(ConnectorKind::Dnp3),
        "mtconnect" => Some(ConnectorKind::Mtconnect),
        "mbus" => Some(ConnectorKind::Mbus),
        "hostlink" => Some(ConnectorKind::Hostlink),
        "mewtocol" => Some(ConnectorKind::Mewtocol),
        "http" => Some(ConnectorKind::Http),
        "file" => Some(ConnectorKind::File),
        other => {
            problems.add(
                format!("{base}.connector"),
                Some(&raw.connector),
                format!(
                    "unknown connector '{other}'; expected sim, modbus, mqtt, opcua, s7, slmp, fins, eip, ads, iec104, knx, bacnet, snmp, dnp3, mtconnect, mbus, hostlink, mewtocol, http, file, sparkplug or plugin"
                ),
            );
            None
        }
    };

    let asset = hierarchy.and_then(|h| match AssetPath::parse(h, &raw.asset.value) {
        Ok(a) => Some(a),
        Err(e) => {
            problems.add(format!("{base}.asset"), Some(&raw.asset), e.to_string());
            None
        }
    });

    let default_interval = interval(
        raw.interval_ms.as_ref(),
        Duration::from_millis(u64::from(DEFAULT_INTERVAL_MS)),
        format!("{base}.interval_ms"),
        problems,
    );

    let schedule = validate_schedule(&base, raw, problems);
    if schedule.is_none() {
        ok = false;
    }

    let sim = match raw.sim.as_ref() {
        None => Some(SimSettings::default()),
        Some(sim) => validate_sim(&format!("{base}.sim"), sim, problems),
    };
    if sim.is_none() {
        ok = false;
    }
    let blocks = connector.and_then(|k| connectors::validate(&base, raw, k, problems));
    if connector.is_some() && blocks.is_none() {
        ok = false;
    }

    if raw.points.is_empty() {
        problems.add::<()>(
            format!("{base}.points"),
            None,
            "a connection needs at least one point",
        );
        ok = false;
    }

    let processors = validate_processors(&base, &raw.processors, problems);
    if processors.is_none() {
        ok = false;
    }

    let mut points = Vec::new();
    for (i, p) in raw.points.iter().enumerate() {
        let point = validate_point(
            &format!("{base}.points[{i}]"),
            p,
            default_interval,
            problems,
        );
        if let (Some(point), Some(asset)) = (point, asset.as_ref()) {
            let pid = PointId::new(asset.clone(), point.path.clone());
            let here = format!("{base}.points[{i}].path");
            if let Some(first) = point_ids.get(&pid) {
                problems.add(
                    here,
                    Some(&p.path),
                    format!("duplicate point '{pid}'; first defined at {first}"),
                );
                ok = false;
            } else {
                point_ids.insert(pid, here);
                points.push(point);
            }
        } else {
            ok = false;
        }
    }

    for (i, processor) in processors.iter().flatten().enumerate() {
        for (n, (output, raw_output)) in processor.outputs.iter().enumerate() {
            let here = format!("{base}.processors[{i}].outputs[{n}].path");
            let Some(asset) = asset.as_ref() else { break };
            let pid = PointId::new(asset.clone(), output.path.clone());
            if let Some(first) = point_ids.get(&pid) {
                let why = format!("duplicate point '{pid}'; first defined at {first}");
                problems.add(here, Some(raw_output), why);
                ok = false;
            } else {
                point_ids.insert(pid, here);
                points.push(output.clone());
            }
        }
    }

    if !ok {
        return None;
    }
    // Derived points come last: the points a connector reads keep their indices.
    points.sort_by_key(|p| p.derived.is_some());
    Some(ConnectionConfig {
        id: id?,
        connector: connector?,
        asset: asset?,
        interval: default_interval?,
        schedule: schedule?,
        sim: sim?,
        modbus: blocks.as_ref().and_then(|b| b.modbus.clone()),
        mqtt: blocks.as_ref().and_then(|b| b.mqtt.clone()),
        sparkplug: blocks.as_ref().and_then(|b| b.sparkplug.clone()),
        processors: processors?.into_iter().map(|p| p.settings).collect(),
        plugin: blocks.as_ref().and_then(|b| b.plugin.clone()),
        opcua: blocks.as_ref().and_then(|b| b.opcua.clone()),
        s7: blocks.as_ref().and_then(|b| b.s7.clone()),
        slmp: blocks.as_ref().and_then(|b| b.slmp.clone()),
        fins: blocks.as_ref().and_then(|b| b.fins.clone()),
        eip: blocks.as_ref().and_then(|b| b.eip.clone()),
        ads: blocks.as_ref().and_then(|b| b.ads.clone()),
        iec104: blocks.as_ref().and_then(|b| b.iec104.clone()),
        knx: blocks.as_ref().and_then(|b| b.knx.clone()),
        bacnet: blocks.as_ref().and_then(|b| b.bacnet.clone()),
        snmp: blocks.as_ref().and_then(|b| b.snmp.clone()),
        dnp3: blocks.as_ref().and_then(|b| b.dnp3.clone()),
        mtconnect: blocks.as_ref().and_then(|b| b.mtconnect.clone()),
        mbus: blocks.as_ref().and_then(|b| b.mbus.clone()),
        hostlink: blocks.as_ref().and_then(|b| b.hostlink.clone()),
        mewtocol: blocks.as_ref().and_then(|b| b.mewtocol.clone()),
        http: blocks.as_ref().and_then(|b| b.http.clone()),
        file: blocks.as_ref().and_then(|b| b.file.clone()),
        points,
    })
}

/// `path`, with the dataset of the point before it.
fn point_path(base: &str, raw: &RawPoint, problems: &mut Problems) -> Option<PointPath> {
    let mut parse = |at: &str, value: &str, spanned: &Spanned<String>| {
        let parsed = PointPath::parse(value);
        parsed
            .inspect_err(|e| problems.add(format!("{base}.{at}"), Some(spanned), e.to_string()))
            .ok()
    };
    let Some(dataset) = &raw.dataset else {
        return parse("path", &raw.path.value, &raw.path);
    };
    if dataset.value.contains('/') {
        let why = "a dataset is one level: it cannot hold '/'";
        problems.add(format!("{base}.dataset"), Some(dataset), why);
        return None;
    }
    parse("dataset", &dataset.value, dataset)?;
    let joined = format!("{}/{}", dataset.value, raw.path.value);
    parse("path", &joined, &raw.path)
}

/// Most processors of a connection, inputs and outputs of one.
const MAX_PROCESSORS: usize = 16;
const MAX_PROCESSOR_INPUTS: usize = 256;
const MAX_PROCESSOR_OUTPUTS: usize = 64;
const PROCESSOR_INTERVAL_MS: std::ops::RangeInclusive<u32> = 100..=3_600_000;

fn validate_processors(
    base: &str,
    raw: &[RawProcessor],
    problems: &mut Problems,
) -> Option<Vec<Processor>> {
    if raw.len() > MAX_PROCESSORS {
        let why = format!("a connection has at most {MAX_PROCESSORS} processors");
        problems.add::<()>(format!("{base}.processors"), None, why);
        return None;
    }
    let mut ids = HashSet::new();
    let all: Vec<_> = raw
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let base = format!("{base}.processors[{i}]");
            let processor = validate_processor(&base, p, problems);
            if !ids.insert(p.id.value.as_str()) {
                let why = format!("duplicate processor id '{}'", p.id.value);
                problems.add(format!("{base}.id"), Some(&p.id), why);
                return None;
            }
            processor
        })
        .collect();
    all.into_iter().collect()
}

/// A processor and the points that its outputs become.
struct Processor {
    settings: ProcessorSettings,
    outputs: Vec<(PointConfig, Spanned<String>)>,
}

fn validate_processor(
    base: &str,
    raw: &RawProcessor,
    problems: &mut Problems,
) -> Option<Processor> {
    let id = segment(&raw.id, format!("{base}.id"), problems);
    let mut ok = true;
    let path = PathBuf::from(&raw.path.value);
    if !path.is_absolute() {
        problems.add(
            format!("{base}.path"),
            Some(&raw.path),
            "must be an absolute path",
        );
        ok = false;
    }
    if let Some(hash) = &raw.sha256
        && (hash.value.len() != 64 || !hash.value.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        let here = format!("{base}.sha256");
        problems.add(here, Some(hash), "expected 64 hex characters");
        ok = false;
    }
    let interval = interval(
        raw.interval_ms.as_ref(),
        Duration::from_millis(u64::from(DEFAULT_INTERVAL_MS)),
        format!("{base}.interval_ms"),
        problems,
    );
    if let Some(ms) = &raw.interval_ms
        && !PROCESSOR_INTERVAL_MS.contains(&ms.value)
    {
        let why = "interval_ms of a processor is 100 to 3600000";
        problems.add(format!("{base}.interval_ms"), Some(ms), why);
        ok = false;
    }
    let count = raw.inputs.value.len();
    if !(1..=MAX_PROCESSOR_INPUTS).contains(&count) {
        let why = format!("a processor has 1 to {MAX_PROCESSOR_INPUTS} inputs");
        problems.add(format!("{base}.inputs"), Some(&raw.inputs), why);
        ok = false;
    }
    if !(1..=MAX_PROCESSOR_OUTPUTS).contains(&raw.outputs.len()) {
        let why = format!("a processor has 1 to {MAX_PROCESSOR_OUTPUTS} outputs");
        problems.add::<()>(format!("{base}.outputs"), None, why);
        ok = false;
    }
    let inputs: Vec<_> = raw
        .inputs
        .value
        .iter()
        .take(MAX_PROCESSOR_INPUTS)
        .map(|name| input_ref(&format!("{base}.inputs"), name, &raw.path, problems))
        .collect();
    let inputs = inputs.into_iter().collect::<Option<Vec<_>>>();
    let id = id?;
    let interval = interval?;
    let inputs = inputs?;
    let outputs: Vec<_> = raw
        .outputs
        .iter()
        .take(MAX_PROCESSOR_OUTPUTS)
        .enumerate()
        .map(|(n, o)| {
            let here = format!("{base}.outputs[{n}]");
            let path = PointPath::parse(&o.path.value).inspect_err(|e| {
                problems.add(format!("{here}.path"), Some(&o.path), e.to_string());
            });
            let data_type = o.data_type.value.parse::<DataType>().inspect_err(|e| {
                problems.add(format!("{here}.type"), Some(&o.data_type), e.to_string());
            });
            let point = PointConfig {
                path: path.ok()?,
                address: format!("processor:{id}"),
                data_type: data_type.ok()?,
                unit: o.unit.clone(),
                interval,
                description: o.description.clone(),
                range: None,
                transform: TransformSettings::default(),
                derived: Some(Derived::Processor {
                    processor: id.clone(),
                    inputs: inputs.clone(),
                }),
            };
            Some((point, o.path.clone()))
        })
        .collect();
    let outputs = outputs.into_iter().collect::<Option<Vec<_>>>()?;
    let settings = ProcessorSettings {
        id,
        path,
        sha256: raw.sha256.as_ref().map(|h| h.value.to_ascii_lowercase()),
        settings: raw.settings.clone().unwrap_or_default(),
        interval,
        inputs,
        outputs: outputs.iter().map(|o| o.0.path.clone()).collect(),
    };
    ok.then_some(Processor { settings, outputs })
}

fn validate_point(
    base: &str,
    raw: &RawPoint,
    default_interval: Option<Duration>,
    problems: &mut Problems,
) -> Option<PointConfig> {
    let path = point_path(base, raw, problems);
    let data_type = match raw.data_type.value.parse::<DataType>() {
        Ok(t) => Some(t),
        Err(e) => {
            problems.add(format!("{base}.type"), Some(&raw.data_type), e.to_string());
            None
        }
    };
    let interval = interval(
        raw.interval_ms.as_ref(),
        default_interval.unwrap_or(Duration::from_millis(u64::from(DEFAULT_INTERVAL_MS))),
        format!("{base}.interval_ms"),
        problems,
    );
    let range = raw.range.as_ref().map(|r| Range {
        min: r.min,
        max: r.max,
    });
    let range_ok = match range {
        Some(Range {
            min: Some(a),
            max: Some(b),
        }) if a > b => {
            problems.add::<()>(
                format!("{base}.range"),
                None,
                format!("range min ({a}) is greater than max ({b})"),
            );
            false
        }
        Some(Range { min, max })
            if min.is_some_and(|x| !x.is_finite()) || max.is_some_and(|x| !x.is_finite()) =>
        {
            problems.add::<()>(
                format!("{base}.range"),
                None,
                "range limits must be finite numbers",
            );
            false
        }
        _ => true,
    };
    let transform = validate_transform(base, raw, data_type.as_ref(), problems);
    let source = validate_source(base, raw, problems);
    if !range_ok {
        return None;
    }
    let (address, derived) = source?;
    Some(PointConfig {
        path: path?,
        address,
        data_type: data_type?,
        unit: raw.unit.clone(),
        interval: interval?,
        description: raw.description.clone(),
        range,
        transform: transform?,
        derived,
    })
}

/// Where a point gets its value from: an address, an expression or an aggregate.
fn validate_source(
    base: &str,
    raw: &RawPoint,
    problems: &mut Problems,
) -> Option<(String, Option<Derived>)> {
    let derived = raw.expression.is_some()
        || raw.aggregate.is_some()
        || raw.filter.is_some()
        || raw.sample.is_some()
        || raw.script.is_some()
        || raw.oee.is_some();
    if !derived {
        return match &raw.address {
            Some(a) if !a.value.trim().is_empty() => Some((a.value.clone(), None)),
            other => {
                problems.add(
                    format!("{base}.address"),
                    other.as_ref(),
                    "address must not be empty",
                );
                None
            }
        };
    }
    let mut ok = true;
    let sources = usize::from(raw.address.is_some())
        + usize::from(raw.expression.is_some())
        + usize::from(raw.aggregate.is_some())
        + usize::from(raw.filter.is_some())
        + usize::from(raw.sample.is_some())
        + usize::from(raw.script.is_some())
        + usize::from(raw.oee.is_some());
    if sources > 1 {
        problems.add::<()>(
            base.to_owned(),
            None,
            "a point has one of address, expression, aggregate, filter, sample, script and oee",
        );
        ok = false;
    }
    if raw.scale.is_some() || raw.bit.is_some() || raw.stale_after_s.is_some() {
        problems.add::<()>(
            base.to_owned(),
            None,
            "scale, bit and stale_after_s belong to points that are read",
        );
        ok = false;
    }
    // Both would hide a cycle, or make one up.
    if raw.sample.is_some() && (raw.deadband.is_some() || raw.heartbeat_s.is_some()) {
        problems.add::<()>(
            base.to_owned(),
            None,
            "a sample point cannot have deadband or heartbeat_s",
        );
        ok = false;
    }
    let source = match (&raw.expression, &raw.aggregate, &raw.filter, &raw.sample) {
        (Some(e), ..) => validate_expression(base, e, problems),
        (None, Some(a), ..) => validate_aggregate(base, a, problems),
        (None, None, Some(f), _) => validate_filter(base, f, problems),
        (None, None, None, Some(t)) => validate_sample(base, t, problems),
        (None, None, None, None) => match (&raw.script, &raw.oee) {
            (Some(s), _) => validate_script(base, s, problems),
            (None, Some(o)) => validate_oee(base, o, problems),
            (None, None) => None,
        },
    };
    source
        .filter(|_| ok)
        .map(|(text, derived)| (text, Some(derived)))
}

/// `<path>` or `<connection>:<path>`.
fn input_ref(
    here: &str,
    name: &str,
    at: &Spanned<String>,
    problems: &mut Problems,
) -> Option<InputRef> {
    let (connection, path) = match name.split_once(':') {
        Some((id, path)) => (Some(id), path),
        None => (None, name),
    };
    let mut wrong = |why: String| {
        problems.add(here.to_owned(), Some(at), format!("'{name}': {why}"));
    };
    let connection = match connection.map(Segment::new).transpose() {
        Ok(c) => c,
        Err(e) => {
            wrong(e.to_string());
            return None;
        }
    };
    match PointPath::parse(path) {
        Ok(path) => Some(InputRef { connection, path }),
        Err(e) => {
            wrong(e.to_string());
            None
        }
    }
}

fn validate_expression(
    base: &str,
    raw: &Spanned<String>,
    problems: &mut Problems,
) -> Option<(String, Derived)> {
    let here = format!("{base}.expression");
    let (expr, names) = match expression::parse(&raw.value) {
        Ok(parsed) => parsed,
        Err(message) => {
            problems.add(here, Some(raw), message);
            return None;
        }
    };
    let inputs = names
        .iter()
        .map(|n| input_ref(&here, n, raw, problems))
        .collect::<Vec<_>>();
    let inputs = inputs.into_iter().collect::<Option<Vec<_>>>()?;
    Some((raw.value.clone(), Derived::Expression { expr, inputs }))
}

fn validate_script(
    base: &str,
    raw: &RawScript,
    problems: &mut Problems,
) -> Option<(String, Derived)> {
    let base = format!("{base}.script");
    let at = &raw.code;
    let count = raw.inputs.len();
    if count == 0 || count > expression::MAX_INPUTS {
        problems.add::<()>(
            format!("{base}.inputs"),
            None,
            format!(
                "a script has at least one input and at most {}",
                expression::MAX_INPUTS
            ),
        );
        return None;
    }
    let names: Vec<&str> = raw.inputs.keys().map(String::as_str).collect();
    let script = match crate::script::compile(&at.value, &names) {
        Ok(script) => Some(script),
        Err(message) => {
            problems.add(format!("{base}.code"), Some(at), message);
            None
        }
    };
    let inputs: Vec<_> = raw
        .inputs
        .iter()
        .map(|(name, of)| input_ref(&format!("{base}.inputs.{name}"), of, at, problems))
        .collect();
    let inputs = inputs.into_iter().collect::<Option<Vec<_>>>()?;
    Some((
        at.value.clone(),
        Derived::Script {
            script: script?,
            inputs,
        },
    ))
}

fn validate_oee(base: &str, raw: &RawOee, problems: &mut Problems) -> Option<(String, Derived)> {
    let base = format!("{base}.oee");
    let value = match raw.value.value.as_str() {
        "oee" => Some(OeeValue::Oee),
        "availability" => Some(OeeValue::Availability),
        "performance" => Some(OeeValue::Performance),
        "quality" => Some(OeeValue::Quality),
        "run_s" => Some(OeeValue::RunSeconds),
        "down_s" => Some(OeeValue::DownSeconds),
        "stops" => Some(OeeValue::Stops),
        _ => {
            problems.add(
                format!("{base}.value"),
                Some(&raw.value),
                "expected oee, availability, performance, quality, run_s, down_s or stops",
            );
            None
        }
    };
    let ideal = raw.ideal_cycle_s;
    if !(ideal.is_finite() && ideal > 0.0) {
        problems.add::<()>(
            format!("{base}.ideal_cycle_s"),
            None,
            "must be greater than 0",
        );
    }
    let inputs: Vec<_> = [
        ("running", Some(&raw.running)),
        ("total", Some(&raw.total)),
        ("good", raw.good.as_ref()),
        ("reset", raw.reset.as_ref()),
    ]
    .into_iter()
    .filter_map(|(key, of)| {
        of.map(|of| input_ref(&format!("{base}.{key}"), &of.value, of, problems))
    })
    .collect();
    let inputs = inputs.into_iter().collect::<Option<Vec<_>>>()?;
    Some((
        raw.value.value.clone(),
        Derived::Oee {
            inputs,
            good: raw.good.is_some(),
            reset: raw.reset.is_some(),
            ideal_cycle_s: ideal,
            value: value?,
        },
    ))
}

fn validate_aggregate(
    base: &str,
    raw: &RawAggregate,
    problems: &mut Problems,
) -> Option<(String, Derived)> {
    let base = format!("{base}.aggregate");
    let of = input_ref(&format!("{base}.of"), &raw.of.value, &raw.of, problems);
    let function = match raw.function.value.as_str() {
        "min" => Some(AggregateFunction::Min),
        "max" => Some(AggregateFunction::Max),
        "mean" => Some(AggregateFunction::Mean),
        "count" => Some(AggregateFunction::Count),
        "stddev" => Some(AggregateFunction::StdDev),
        "rms" => Some(AggregateFunction::Rms),
        "range" => Some(AggregateFunction::Range),
        "delta" => Some(AggregateFunction::Delta),
        other => {
            problems.add(
                format!("{base}.function"),
                Some(&raw.function),
                format!("unknown function '{other}'; expected min, max, mean, count, stddev, rms, range or delta"),
            );
            None
        }
    };
    let seconds = raw.window_s.value;
    if !(1..=MAX_WINDOW_S).contains(&seconds) {
        problems.add(
            format!("{base}.window_s"),
            Some(&raw.window_s),
            format!("window_s must be 1 to {MAX_WINDOW_S}"),
        );
        return None;
    }
    let text = format!("{}({}, {seconds}s)", raw.function.value, raw.of.value);
    Some((
        text,
        Derived::Aggregate {
            of: of?,
            function: function?,
            window: Duration::from_secs(u64::from(seconds)),
        },
    ))
}

fn validate_filter(
    base: &str,
    raw: &RawFilter,
    problems: &mut Problems,
) -> Option<(String, Derived)> {
    let base = format!("{base}.filter");
    let of = input_ref(&format!("{base}.of"), &raw.of.value, &raw.of, problems);
    let name = raw.function.value.as_str();
    let (samples, tau) = match name {
        "mean" | "median" => (true, false),
        "lowpass" => (false, true),
        "rate" => (false, false),
        other => {
            problems.add(
                format!("{base}.function"),
                Some(&raw.function),
                format!("unknown function '{other}'; expected lowpass, mean, median or rate"),
            );
            return None;
        }
    };
    let mut parameter = |key: &str, given: Option<&Spanned<u32>>, wanted: bool, min, max| {
        let message = match given {
            Some(n) if wanted && (min..=max).contains(&n.value) => return Some(n.value),
            None if !wanted => return Some(0),
            _ if wanted => format!("{name} needs {key} from {min} to {max}"),
            _ => format!("{name} has no {key}"),
        };
        problems.add(format!("{base}.{key}"), given, message);
        None
    };
    let count = parameter("samples", raw.samples.as_ref(), samples, 2, MAX_SAMPLES);
    let seconds = parameter("tau_s", raw.tau_s.as_ref(), tau, 1, MAX_WINDOW_S);
    let (count, seconds) = (u16::try_from(count?).ok()?, seconds?);
    let (function, detail) = match name {
        "mean" => (
            FilterFunction::Mean { samples: count },
            format!(", {count} samples"),
        ),
        "median" => (
            FilterFunction::Median { samples: count },
            format!(", {count} samples"),
        ),
        "lowpass" => (
            FilterFunction::LowPass {
                tau: Duration::from_secs(u64::from(seconds)),
            },
            format!(", {seconds}s"),
        ),
        _ => (FilterFunction::Rate, String::new()),
    };
    let text = format!("{name}({}{detail})", raw.of.value);
    Some((text, Derived::Filter { of: of?, function }))
}

fn validate_sample(
    base: &str,
    raw: &RawSample,
    problems: &mut Problems,
) -> Option<(String, Derived)> {
    let base = format!("{base}.sample");
    let of = input_ref(&format!("{base}.of"), &raw.of.value, &raw.of, problems);
    let on = input_ref(&format!("{base}.on"), &raw.on.value, &raw.on, problems);
    let edge = match raw.edge.as_ref().map(|e| (e, e.value.as_str())) {
        None | Some((_, "rising")) => Some(Edge::Rising),
        Some((_, "falling")) => Some(Edge::Falling),
        Some((_, "change")) => Some(Edge::Change),
        Some((at, other)) => {
            problems.add(
                format!("{base}.edge"),
                Some(at),
                format!("unknown edge '{other}'; expected rising, falling or change"),
            );
            None
        }
    };
    let text = format!("sample({} on {})", raw.of.value, raw.on.value);
    Some((
        text,
        Derived::Sample {
            of: of?,
            on: on?,
            edge: edge?,
        },
    ))
}

/// Every input of a derived point must be a point, here or on another connection, with a number or
/// a bool; a sample takes any type, unchanged. Derived points must not use each other in a circle.
fn check_inputs(
    raw: &[RawConnection],
    connections: &[Option<ConnectionConfig>],
    problems: &mut Problems,
) {
    // Looked up once per input of every derived point: a search would be quadratic.
    let mut points: HashMap<Name<'_>, &PointConfig> = HashMap::new();
    let mut by_id: HashMap<&Segment, &ConnectionConfig> = HashMap::new();
    for c in connections.iter().flatten() {
        by_id.entry(&c.id).or_insert(c);
        for p in &c.points {
            points.entry((&c.id, &p.path)).or_insert(p);
        }
    }
    let listed: HashSet<&str> = raw.iter().map(|r| r.id.value.as_str()).collect();
    for (i, connection) in connections.iter().enumerate() {
        let Some(connection) = connection else {
            continue;
        };
        let mut processors = HashSet::new();
        for p in &connection.points {
            let inputs: &[InputRef] = match &p.derived {
                None => continue,
                Some(
                    Derived::Expression { inputs, .. }
                    | Derived::Script { inputs, .. }
                    | Derived::Oee { inputs, .. },
                ) => inputs,
                Some(Derived::Aggregate { of, .. } | Derived::Filter { of, .. }) => {
                    std::slice::from_ref(of)
                }
                Some(Derived::Sample { on, .. }) => std::slice::from_ref(on),
                Some(Derived::Processor { inputs, .. }) => inputs,
            };
            let mut wrong = |message: String| {
                problems.add::<()>(format!("connections[{i}].points"), None, message);
            };
            // `Err` when the connection is in the file but has problems of its own.
            let find = |input: &InputRef| -> Result<Option<&PointConfig>, ()> {
                let at = match &input.connection {
                    None => Some(connection),
                    Some(id) => by_id.get(id).copied(),
                };
                let Some(at) = at else {
                    let id = input.connection.as_ref().map(Segment::as_str);
                    return if id.is_some_and(|id| listed.contains(id)) {
                        Err(())
                    } else {
                        Ok(None)
                    };
                };
                Ok(points.get(&(&at.id, &input.path)).copied())
            };
            let fits = |t: &DataType| !matches!(t, DataType::String | DataType::Array(_));
            let here = |input: &InputRef| match input.connection {
                None => "this connection has",
                Some(_) => "that connection has",
            };
            if let Some(Derived::Sample { of, .. }) = &p.derived {
                if find(of).is_ok_and(|q| q.is_none_or(|q| q.data_type != p.data_type)) {
                    wrong(format!(
                        "sample point '{}': '{of}' is not a point of the same type that {}",
                        p.path,
                        here(of)
                    ));
                }
            } else if let Some(Derived::Processor { processor, .. }) = &p.derived {
                // A program takes and gives any type; the points only have to be there.
                // Its outputs share the inputs: they are checked once.
                if !processors.insert(processor) {
                    continue;
                }
                for input in inputs {
                    if find(input).is_ok_and(|q| q.is_none()) {
                        wrong(format!(
                            "processor '{processor}': '{input}' is not a point that {}",
                            here(input)
                        ));
                    }
                }
                continue;
            } else if !fits(&p.data_type) {
                wrong(format!(
                    "derived point '{}' must be a number or a bool",
                    p.path
                ));
            }
            for input in inputs {
                if find(input).is_ok_and(|q| q.is_none_or(|q| !fits(&q.data_type))) {
                    wrong(format!(
                        "derived point '{}': '{input}' is not a number or bool point that {}",
                        p.path,
                        here(input)
                    ));
                }
            }
        }
    }
}

/// A point by its connection and path.
/// A script is code that somebody typed, so an administrator says whether this gateway runs any.
fn check_scripts_allowed(
    node: Option<&NodeConfig>,
    connections: &[Option<ConnectionConfig>],
    problems: &mut Problems,
) {
    if node.is_some_and(|n| n.allow_scripts) {
        return;
    }
    for (i, connection) in connections.iter().enumerate() {
        let scripts = connection
            .iter()
            .flat_map(|c| &c.points)
            .any(|p| matches!(p.derived, Some(Derived::Script { .. })));
        if scripts {
            problems.add::<()>(
                format!("connections[{i}].points"),
                None,
                "scripts are off; set node.allow_scripts: true to run them",
            );
        }
    }
}

type Name<'a> = (&'a Segment, &'a PointPath);

/// Refuses derived points that use each other in a circle, over all connections (FR-D13).
fn check_cycles(connections: &[Option<ConnectionConfig>], problems: &mut Problems) {
    let mut uses: HashMap<Name<'_>, Vec<Name<'_>>> = HashMap::new();
    let mut listed: Vec<Name<'_>> = Vec::new();
    for c in connections.iter().flatten() {
        for p in &c.points {
            let inputs: Vec<&InputRef> = match &p.derived {
                None => continue,
                Some(
                    Derived::Expression { inputs, .. }
                    | Derived::Script { inputs, .. }
                    | Derived::Oee { inputs, .. }
                    | Derived::Processor { inputs, .. },
                ) => inputs.iter().collect(),
                Some(Derived::Aggregate { of, .. } | Derived::Filter { of, .. }) => vec![of],
                Some(Derived::Sample { of, on, .. }) => vec![of, on],
            };
            let named = inputs
                .into_iter()
                .map(|i| (i.connection.as_ref().unwrap_or(&c.id), &i.path))
                .collect();
            listed.push((&c.id, &p.path));
            uses.insert((&c.id, &p.path), named);
        }
    }
    // Without recursion: a chain can be as long as there are points.
    let mut done: HashSet<Name<'_>> = HashSet::new();
    for &start in &listed {
        if done.contains(&start) {
            continue;
        }
        let mut path = vec![(start, 0_usize)];
        let mut on_path = HashSet::from([start]);
        while let Some(&(point, next)) = path.last() {
            let Some(&input) = uses.get(&point).and_then(|u| u.get(next)) else {
                path.pop();
                on_path.remove(&point);
                done.insert(point);
                continue;
            };
            if let Some(last) = path.last_mut() {
                last.1 += 1;
            }
            if on_path.contains(&input) {
                let circle: Vec<String> = path
                    .iter()
                    .map(|(name, _)| *name)
                    .skip_while(|name| *name != input)
                    .chain([input])
                    .map(|(c, p)| format!("{c}:{p}"))
                    .collect();
                problems.add::<()>(
                    "connections".to_owned(),
                    None,
                    format!("derived points form a cycle: {}", circle.join(" -> ")),
                );
                return;
            }
            if uses.contains_key(&input) && !done.contains(&input) {
                on_path.insert(input);
                path.push((input, 0));
            }
        }
    }
}

fn window(
    base: &str,
    name: &str,
    every: Option<&Spanned<u32>>,
    duration: Option<&Spanned<u32>>,
    problems: &mut Problems,
) -> Result<Option<FaultWindow>, ()> {
    match (every, duration) {
        (None, None) => Ok(None),
        (Some(e), Some(d)) => {
            if e.value == 0 || d.value == 0 || d.value >= e.value {
                problems.add(
                    format!("{base}.{name}_for_s"),
                    Some(d),
                    format!(
                        "{name}_for_s ({}) must be at least 1 and less than {name}_every_s ({})",
                        d.value, e.value
                    ),
                );
                return Err(());
            }
            Ok(Some(FaultWindow {
                every: Duration::from_secs(u64::from(e.value)),
                duration: Duration::from_secs(u64::from(d.value)),
            }))
        }
        (Some(only), None) | (None, Some(only)) => {
            problems.add(
                format!("{base}.{name}_every_s"),
                Some(only),
                format!("{name}_every_s and {name}_for_s must be set together"),
            );
            Err(())
        }
    }
}

fn validate_sim(base: &str, raw: &RawSim, problems: &mut Problems) -> Option<SimSettings> {
    let disconnect = window(
        base,
        "disconnect",
        raw.disconnect_every_s.as_ref(),
        raw.disconnect_for_s.as_ref(),
        problems,
    );
    let read_timeout = window(
        base,
        "read_timeout",
        raw.read_timeout_every_s.as_ref(),
        raw.read_timeout_for_s.as_ref(),
        problems,
    );
    let defaults = SimSettings::default();
    Some(SimSettings {
        seed: raw.seed.unwrap_or(defaults.seed),
        source_timestamps: raw.source_timestamps.unwrap_or(defaults.source_timestamps),
        disconnect: disconnect.ok()?,
        read_timeout: read_timeout.ok()?,
    })
}
/// Why `client_cert_file` and `client_key_file` cannot be used, if they cannot.
pub(crate) fn client_identity_problem(
    cert: Option<&String>,
    key: Option<&String>,
    plain: bool,
) -> Option<&'static str> {
    match (cert, key) {
        (None, None) => None,
        (Some(_), Some(_)) => plain.then_some("a client certificate needs an mqtts:// URL"),
        _ => Some("client_cert_file and client_key_file go together"),
    }
}
