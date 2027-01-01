//! A read-only OPC UA server over the messages of JSON UNS (FR-S07, ADR-0061).
//!
//! A transport for `heptgon_sink_json::sink::run`: each data topic is a variable, its levels are
//! folders, and a message sets its value, quality and time. Variables have the access level
//! "current read" and there are no methods of our own, so a client can read, browse and subscribe
//! and nothing else (FR-M07). Only `Basic256Sha256` with signing and encryption, and only a user
//! name and password.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use heptgon_mqtt::client::{Events, LinkError, LinkEvent, Password, Publisher};
use heptgon_mqtt::message::Message;
use opcua::server::address_space::{AccessLevel, VariableBuilder};
use opcua::server::diagnostics::NamespaceMetadata;
use opcua::server::node_manager::memory::{SimpleNodeManager, simple_node_manager};
use opcua::server::{ServerBuilder, ServerEndpoint, ServerHandle, ServerUserToken};
use opcua::types::{
    DataTypeId, DataValue, DateTime, NodeId, ObjectId, StatusCode, UAString, Variant,
};
use serde_json::Value;
use tokio::sync::mpsc;

const QUEUE: usize = 1024;
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_LAST: Duration = Duration::from_secs(60);
/// The namespace of the nodes.
pub const NAMESPACE: &str = "urn:heptgon:uns";

/// Where to listen and who may read.
#[derive(Debug, Clone)]
pub struct Options {
    /// The address to listen on, also the one the endpoints name.
    pub host: String,
    /// Port, usually 4840.
    pub port: u16,
    /// The only user.
    pub username: String,
    /// Its password.
    pub password: Password,
    /// Server certificate, PEM or DER.
    pub certificate: PathBuf,
    /// Its RSA private key, PEM.
    pub private_key: PathBuf,
    /// Where the server keeps the certificates of the clients it has seen.
    pub pki_dir: PathBuf,
    /// Has to be a URI of the certificate: clients check it.
    pub application_uri: String,
    /// Most messages applied together.
    pub batch_max: usize,
}

/// Why the options cannot be used. Never holds a secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SettingsError(String);

/// Checks the options without opening anything.
///
/// # Errors
/// Says which setting cannot be used.
pub fn check(o: &Options) -> Result<(), SettingsError> {
    let bad = |why: &str| Err(SettingsError(why.to_owned()));
    if o.username.is_empty() || o.password.expose().is_empty() {
        return bad("a user name and a password are needed");
    }
    let read = |path: &Path| {
        std::fs::read(path)
            .map_err(|e| SettingsError(format!("cannot read {}: {}", path.display(), e.kind())))
    };
    let bytes = read(&o.certificate)?;
    let Ok(certificate) =
        opcua::crypto::X509::from_pem(&bytes).or_else(|_| opcua::crypto::X509::from_der(&bytes))
    else {
        return bad("the server certificate is not a certificate");
    };
    // Clients refuse a server whose certificate names another application.
    if certificate
        .is_application_uri_valid(&o.application_uri)
        .is_err()
    {
        return Err(SettingsError(format!(
            "the server certificate has no URI `{}` in its subject alternative names",
            o.application_uri
        )));
    }
    if opcua::crypto::PrivateKey::from_pem(&read(&o.private_key)?).is_err() {
        return bad("the server key is not an RSA private key in PEM");
    }
    Ok(())
}

enum Item {
    Message(String, Vec<u8>, Option<u64>),
    Stop,
}

/// Hands messages to the server.
#[derive(Clone)]
pub struct OpcUaPublisher {
    tx: mpsc::Sender<Item>,
}

impl OpcUaPublisher {
    async fn put(&self, item: Item) -> Result<(), LinkError> {
        self.tx.send(item).await.map_err(|_| LinkError::Closed)
    }
}

impl Publisher for OpcUaPublisher {
    async fn publish(&self, m: &Message) -> Result<(), LinkError> {
        self.put(Item::Message(m.topic.clone(), m.payload.clone(), None))
            .await
    }

    async fn publish_tracked(&self, m: &Message, token: u64) -> Result<(), LinkError> {
        self.put(Item::Message(
            m.topic.clone(),
            m.payload.clone(),
            Some(token),
        ))
        .await
    }

    async fn disconnect(&self) -> Result<(), LinkError> {
        self.put(Item::Stop).await
    }
}

/// The folders and variables that exist, and the time of each value.
#[derive(Default)]
struct Tree {
    folders: HashSet<String>,
    times: HashMap<String, i64>,
}

struct Running {
    handle: ServerHandle,
    nodes: Arc<SimpleNodeManager>,
    namespace: u16,
    task: tokio::task::JoinHandle<Result<(), String>>,
}

/// Runs the server. Nothing is served unless [`Events::next`] is being polled.
pub struct OpcUaEvents {
    rx: mpsc::Receiver<Item>,
    options: Options,
    server: Option<Running>,
    tree: Tree,
    ready: VecDeque<LinkEvent>,
    wait: Duration,
    stopped: bool,
}

/// A transport and its event stream.
///
/// # Errors
/// The options cannot be used.
pub fn connect(options: Options) -> Result<(OpcUaPublisher, OpcUaEvents), SettingsError> {
    check(&options)?;
    let (tx, rx) = mpsc::channel(QUEUE);
    let events = OpcUaEvents {
        rx,
        options,
        server: None,
        tree: Tree::default(),
        ready: VecDeque::new(),
        wait: Duration::ZERO,
        stopped: false,
    };
    Ok((OpcUaPublisher { tx }, events))
}

async fn start(o: &Options) -> Result<Running, String> {
    // Bound here, so that a port in use is an error of this call.
    let listener = tokio::net::TcpListener::bind((o.host.as_str(), o.port))
        .await
        .map_err(|e| format!("cannot listen: {}", e.kind()))?;
    let user = "reader".to_owned();
    let namespace = NamespaceMetadata {
        namespace_uri: NAMESPACE.to_owned(),
        ..NamespaceMetadata::default()
    };
    let (server, handle) = ServerBuilder::new()
        .application_name("Heptgon")
        .application_uri(o.application_uri.clone())
        .product_uri("urn:heptgon")
        .create_sample_keypair(false)
        .certificate_path(&o.certificate)
        .private_key_path(&o.private_key)
        .pki_dir(&o.pki_dir)
        // The password says who it is; the certificate only encrypts.
        .trust_client_certs(true)
        .host(o.host.clone())
        .port(o.port)
        .discovery_urls(vec!["/".to_owned()])
        .add_user_token(
            user.clone(),
            ServerUserToken::user_pass(o.username.as_str(), o.password.expose()),
        )
        .add_endpoint(
            "secure",
            ServerEndpoint::new_basic256sha256_sign_encrypt("/", &[user]),
        )
        .with_node_manager(simple_node_manager(namespace, "heptgon"))
        .build()
        .map_err(|_| "the server settings are not valid".to_owned())?;
    let nodes = handle
        .node_managers()
        .get_of_type::<SimpleNodeManager>()
        .ok_or("the server has no node manager")?;
    let namespace = handle
        .get_namespace_index(NAMESPACE)
        .ok_or("the server has no namespace")?;
    let task = tokio::spawn(server.run_with(listener));
    Ok(Running {
        handle,
        nodes,
        namespace,
        task,
    })
}

/// The levels of a data topic, the `data` level left out. `None` for other topics.
fn levels(topic: &str) -> Option<Vec<&str>> {
    let (asset, point) = topic.split_once("/data/")?;
    Some(asset.split('/').chain(point.split('/')).collect())
}

fn variant(v: &Value) -> Variant {
    match v {
        Value::Null => Variant::Empty,
        Value::Bool(b) => Variant::Boolean(*b),
        Value::Number(n) => n
            .as_i64()
            .map(Variant::Int64)
            .or_else(|| n.as_u64().map(Variant::UInt64))
            .or_else(|| n.as_f64().map(Variant::Double))
            .unwrap_or(Variant::Empty),
        Value::String(s) => Variant::String(UAString::from(s.as_str())),
        // Arrays and the rest go as their JSON text.
        other => Variant::String(UAString::from(other.to_string())),
    }
}

/// Sets the variable of one message. Other topics, and payloads that are not ours, change nothing.
fn apply(server: &Running, tree: &mut Tree, topic: &str, payload: &[u8]) {
    let (Some(levels), Ok(message)) = (levels(topic), serde_json::from_slice::<Value>(payload))
    else {
        return;
    };
    let Some(time) = message["ts"]
        .as_str()
        .and_then(|ts| DateTime::parse_from_rfc3339(ts).ok())
    else {
        return;
    };
    // A replayed value never overwrites a newer one.
    if tree.times.get(topic).is_some_and(|t| *t > time.ticks()) {
        return;
    }
    let node = NodeId::new(server.namespace, topic);
    if !tree.times.contains_key(topic) {
        let mut space = server.nodes.address_space().write();
        let mut parent = NodeId::from(ObjectId::ObjectsFolder);
        let mut path = String::new();
        let (name, folders) = levels.split_last().map_or(("", &[][..]), |(n, f)| (*n, f));
        for level in folders {
            path.push_str(level);
            path.push('/');
            let folder = NodeId::new(server.namespace, path.as_str());
            if tree.folders.insert(path.clone()) {
                space.add_folder(&folder, *level, *level, &parent);
            }
            parent = folder;
        }
        VariableBuilder::new(&node, name, name)
            .data_type(DataTypeId::BaseDataType)
            .access_level(AccessLevel::CURRENT_READ)
            .user_access_level(AccessLevel::CURRENT_READ)
            .organized_by(&parent)
            .insert(&mut *space);
    }
    tree.times.insert(topic.to_owned(), time.ticks());
    let status = match message["q"].as_str() {
        Some("good") => StatusCode::Good,
        Some("uncertain") => StatusCode::Uncertain,
        _ => StatusCode::Bad,
    };
    let value = DataValue {
        value: Some(variant(&message["v"])),
        status: Some(status),
        source_timestamp: Some(time),
        server_timestamp: Some(DateTime::now()),
        ..DataValue::default()
    };
    // The node was just made or is known.
    let _ = server
        .nodes
        .set_value(server.handle.subscriptions(), &node, None, value);
}

impl OpcUaEvents {
    fn lost(&mut self, reason: String) {
        self.server = None;
        self.tree = Tree::default();
        self.wait = (self.wait * 2).clamp(RETRY_FIRST, RETRY_LAST);
        self.ready.push_back(LinkEvent::Disconnected { reason });
    }

    fn take(&mut self, first: Item) {
        let mut next = Some(first);
        let mut taken = 0;
        while let Some(item) = next.take() {
            match item {
                Item::Message(topic, payload, token) => {
                    let Some(server) = &self.server else { return };
                    apply(server, &mut self.tree, &topic, &payload);
                    self.ready
                        .extend(token.map(|token| LinkEvent::Delivered { token }));
                }
                Item::Stop => {
                    self.stopped = true;
                    break;
                }
            }
            taken += 1;
            if taken < self.options.batch_max {
                next = self.rx.try_recv().ok();
            }
        }
    }
}

impl Events for OpcUaEvents {
    async fn next(&mut self) -> LinkEvent {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return event;
            }
            if self.stopped {
                self.stopped = false;
                if let Some(server) = self.server.take() {
                    server.handle.cancel();
                }
                self.rx.close();
                return LinkEvent::Disconnected {
                    reason: "stopped".into(),
                };
            }
            if self.rx.is_closed() && self.rx.is_empty() {
                std::future::pending::<()>().await;
            }
            if let Some(server) = &mut self.server {
                tokio::select! {
                    item = self.rx.recv() => match item {
                        Some(item) => self.take(item),
                        None => self.stopped = true,
                    },
                    _ = &mut server.task => self.lost("the server stopped".into()),
                }
                continue;
            }
            tokio::time::sleep(self.wait).await;
            match start(&self.options).await {
                Ok(server) => {
                    // What was queued for a server that is gone is sent again by the sink.
                    while let Ok(item) = self.rx.try_recv() {
                        self.stopped |= matches!(item, Item::Stop);
                    }
                    self.server = Some(server);
                    self.wait = Duration::ZERO;
                    return LinkEvent::Connected {
                        session_present: false,
                    };
                }
                Err(why) => self.lost(why),
            }
        }
    }
}

impl Drop for OpcUaEvents {
    fn drop(&mut self) {
        if let Some(server) = &self.server {
            server.handle.cancel();
        }
    }
}
