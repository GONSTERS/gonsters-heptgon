//! Runs a plugin program and presents it as a [`Connector`].
//!
//! Requirements: FR-C07 (manifest, supervision), FR-C05 (a dead or hanging plugin makes only its
//! own points bad), FR-M07 (the protocol has no write call). ADR-0041.
//!
//! **Trust:** a plugin is a program the operator installs. It runs as the daemon user and is not
//! sandboxed. The daemon only runs a file from the plugin directory that no one else can change.
//! Every connect starts a new process, so restart and backoff are those of the supervisor.

use std::collections::{BTreeMap, HashMap};
use std::io::Read as _;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use heptgon_connector_sdk::push::{self, Subscription};
use heptgon_connector_sdk::{Capabilities, Connector, ConnectorError, PointSpec, Reading};
use heptgon_core::hierarchy::PointId;
use heptgon_core::value::DataType;
use heptgon_plugin_proto::v1::plugin_client::PluginClient;
use heptgon_plugin_proto::{MAX_MESSAGE, PROTOCOL, SOCKET_ENV, error, to_reading, v1};
use hyper_util::rt::TokioIo;
use sha2::{Digest, Sha256};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tonic::Request;
use tonic::transport::{Channel, Endpoint};

/// Larger plugin programs are not hashed.
const MAX_PROGRAM: u64 = 256 << 20;

/// How to run one plugin.
#[derive(Clone)]
pub struct PluginOptions {
    /// Absolute path of the program.
    pub path: PathBuf,
    /// The only directory programs are run from.
    pub plugin_dir: PathBuf,
    /// Expected SHA-256 of the program, lower case hex.
    pub sha256: Option<String>,
    /// Passed to the plugin.
    pub settings: BTreeMap<String, String>,
    /// Resolved secrets, passed to the plugin over the socket only.
    pub secrets: BTreeMap<String, String>,
    /// Deadline of every call, and for the plugin to connect.
    pub timeout: Duration,
}

impl std::fmt::Debug for PluginOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginOptions")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

struct Session {
    client: PluginClient<Channel>,
    child: Child,
    /// Closing it tells the plugin that the daemon is gone.
    _stdin: Option<ChildStdin>,
    subscribe: bool,
    batch: bool,
    process: bool,
    stream: Mutex<Option<JoinHandle<()>>>,
}

/// A connector backed by a plugin process.
pub struct PluginConnector {
    options: PluginOptions,
    points: Vec<PointSpec>,
    index: HashMap<PointId, u32>,
    /// Names of the inputs of a processor.
    inputs: Vec<String>,
    session: Option<Session>,
}

impl std::fmt::Debug for PluginConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginConnector")
            .field("path", &self.options.path)
            .field("connected", &self.session.is_some())
            .finish_non_exhaustive()
    }
}

/// A directory only this user can enter, removed when dropped.
struct SocketDir(PathBuf);

impl SocketDir {
    fn new() -> std::io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // Short: a socket path may hold about 100 bytes.
        let base =
            std::env::var_os("RUNTIME_DIRECTORY").map_or_else(std::env::temp_dir, PathBuf::from);
        let nanos = std::time::UNIX_EPOCH
            .elapsed()
            .map_or(0, |d| d.subsec_nanos());
        let path = base.join(format!(
            "hp-{}-{}-{nanos:x}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        // Fails if it exists, so nothing prepared by another user is used.
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for SocketDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn refuse(why: impl std::fmt::Display) -> ConnectorError {
    ConnectorError::Config(format!("plugin refused: {why}"))
}

/// The checks before a program is run: inside the plugin directory, a regular file, owned by
/// root or this user, not writable by group or others (nor its directory), and the pinned hash.
fn check_program(options: &PluginOptions) -> Result<PathBuf, ConnectorError> {
    let dir = options
        .plugin_dir
        .canonicalize()
        .map_err(|e| refuse(format!("plugin directory: {}", e.kind())))?;
    let path = options
        .path
        .canonicalize()
        .map_err(|e| refuse(format!("program: {}", e.kind())))?;
    if !path.starts_with(&dir) {
        return Err(refuse(format!("not inside {}", dir.display())));
    }
    let own = std::fs::metadata("/proc/self")
        .map_err(|e| refuse(e.kind()))?
        .uid();
    let program = std::fs::metadata(&path).map_err(|e| refuse(e.kind()))?;
    if !program.is_file() {
        return Err(refuse("not a regular file"));
    }
    let mut checked = vec![program.clone()];
    for parent in path.ancestors().skip(1) {
        checked.push(std::fs::metadata(parent).map_err(|e| refuse(e.kind()))?);
        if parent == dir {
            break;
        }
    }
    for m in checked {
        if m.uid() != 0 && m.uid() != own {
            return Err(refuse("owned by another user"));
        }
        if m.permissions().mode() & 0o022 != 0 {
            return Err(refuse("writable by group or others"));
        }
    }
    if let Some(pin) = &options.sha256 {
        if program.len() > MAX_PROGRAM {
            return Err(refuse("too large to hash"));
        }
        let mut file = std::fs::File::open(&path).map_err(|e| refuse(e.kind()))?;
        let mut hash = Sha256::new();
        let mut buf = vec![0; 64 * 1024];
        loop {
            let n = file.read(&mut buf).map_err(|e| refuse(e.kind()))?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
        }
        let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if got != *pin {
            return Err(refuse("SHA-256 does not match"));
        }
    }
    Ok(path)
}

impl PluginConnector {
    /// Keeps the settings; nothing runs before `connect`.
    #[must_use]
    pub fn new(options: PluginOptions, points: &[PointSpec]) -> Self {
        let index = points.iter().map(|p| p.id.clone()).zip(0..).collect();
        Self {
            options,
            points: points.to_vec(),
            index,
            inputs: Vec::new(),
            session: None,
        }
    }

    fn request<T>(&self, message: T) -> Request<T> {
        let mut r = Request::new(message);
        r.set_timeout(self.options.timeout);
        r
    }

    fn indices(&self, points: &[PointSpec]) -> Result<Vec<u32>, ConnectorError> {
        points
            .iter()
            .map(|p| self.index.get(&p.id).copied())
            .collect::<Option<_>>()
            .ok_or_else(|| ConnectorError::Config("unknown point".into()))
    }

    /// Starts the program and waits for it to open the socket.
    async fn start(&self) -> Result<(Child, Option<ChildStdin>, UnixStream), ConnectorError> {
        let program = check_program(&self.options)?;
        let io = |what: &str, e: std::io::Error| {
            ConnectorError::Connect(format!("plugin {what}: {}", e.kind()))
        };
        let dir = SocketDir::new().map_err(|e| io("socket directory", e))?;
        let socket = dir.0.join("s");
        let listener = UnixListener::bind(&socket).map_err(|e| io("socket", e))?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| io("socket", e))?;
        let mut child = Command::new(&program)
            .env_clear()
            .env(SOCKET_ENV, &socket)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| io("start", e))?;
        // `wait` would close it, and the plugin would leave.
        let stdin = child.stdin.take();
        let accept = async {
            tokio::select! {
                r = listener.accept() => r.map(|(s, _)| s).map_err(|e| io("accept", e)),
                _ = child.wait() => Err(ConnectorError::Connect("plugin exited at start".into())),
            }
        };
        let stream = timeout(self.options.timeout, accept)
            .await
            .map_err(|_| ConnectorError::Timeout("plugin did not connect".into()))??;
        // Another process of this user must not take the plugin's place.
        let peer = stream.peer_cred().map_err(|e| io("peer", e))?.pid();
        if peer.and_then(|p| u32::try_from(p).ok()) != child.id() {
            return Err(ConnectorError::Connect(
                "another process connected to the plugin socket".into(),
            ));
        }
        Ok((child, stdin, stream))
    }

    async fn open(&self) -> Result<Session, ConnectorError> {
        let (child, stdin, stream) = self.start().await?;
        let stream = Arc::new(Mutex::new(Some(stream)));
        let connector = tower::service_fn(move |_| {
            let stream = Arc::clone(&stream);
            async move {
                stream
                    .lock()
                    .await
                    .take()
                    .map(TokioIo::new)
                    .ok_or_else(|| std::io::Error::other("the plugin connection ended"))
            }
        });
        let channel = Endpoint::from_static("http://plugin")
            .connect_with_connector(connector)
            .await
            .map_err(|_| ConnectorError::Connect("plugin handshake failed".into()))?;
        let mut client = PluginClient::new(channel).max_decoding_message_size(MAX_MESSAGE);
        let hello = client
            .hello(self.request(v1::HelloRequest { protocol: PROTOCOL }))
            .await
            .map_err(|s| error(&s))?
            .into_inner();
        if hello.protocol != PROTOCOL {
            return Err(refuse(format!(
                "protocol version {} (this daemon speaks {PROTOCOL})",
                hello.protocol
            )));
        }
        let points = self
            .points
            .iter()
            .map(|p| v1::Point {
                data_type: p.data_type.to_string(),
                address: p.address.clone(),
                interval_ms: u64::try_from(p.interval.as_millis()).unwrap_or(u64::MAX),
            })
            .collect();
        let configure = v1::ConfigureRequest {
            settings: self.options.settings.clone().into_iter().collect(),
            secrets: self.options.secrets.clone().into_iter().collect(),
            points,
            inputs: self.inputs.clone(),
        };
        client
            .configure(self.request(configure))
            .await
            .map_err(|s| error(&s))?;
        client
            .connect(self.request(v1::Empty {}))
            .await
            .map_err(|s| error(&s))?;
        Ok(Session {
            client,
            child,
            _stdin: stdin,
            subscribe: hello.subscribe,
            batch: hello.batch,
            process: hello.process,
            stream: Mutex::new(None),
        })
    }

    fn session(&self) -> Result<&Session, ConnectorError> {
        self.session
            .as_ref()
            .ok_or_else(|| ConnectorError::Connect("not connected".into()))
    }
}

impl Connector for PluginConnector {
    fn capabilities(&self) -> Capabilities {
        // Known once the plugin has said hello.
        Capabilities {
            browse: false,
            read: true,
            subscribe: self.session.as_ref().is_some_and(|s| s.subscribe),
            batch: self.session.as_ref().is_some_and(|s| s.batch),
            data_types: vec![
                DataType::Bool,
                DataType::Int8,
                DataType::Int16,
                DataType::Int32,
                DataType::Int64,
                DataType::UInt8,
                DataType::UInt16,
                DataType::UInt32,
                DataType::UInt64,
                DataType::Float32,
                DataType::Float64,
                DataType::String,
                DataType::Bytes,
                DataType::DateTime,
                DataType::Json,
            ],
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        self.disconnect().await;
        // A failed start drops the child, which kills it.
        let session = timeout(self.options.timeout.saturating_mul(3), self.open())
            .await
            .map_err(|_| ConnectorError::Timeout("plugin did not start".into()))??;
        self.session = Some(session);
        Ok(())
    }

    async fn disconnect(&mut self) {
        let Some(mut s) = self.session.take() else {
            return;
        };
        let request = self.request(v1::Empty {});
        let _ = timeout(self.options.timeout, s.client.disconnect(request)).await;
        if let Some(task) = s.stream.lock().await.take() {
            task.abort();
        }
        let _ = s.child.kill().await;
    }

    async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
        let mut client = self.session()?.client.clone();
        let request = v1::ReadRequest {
            points: self.indices(points)?,
        };
        let reply = timeout(self.options.timeout, client.read(self.request(request)))
            .await
            .map_err(|_| ConnectorError::Timeout("plugin read".into()))?
            .map_err(|s| error(&s))?
            .into_inner();
        if reply.readings.len() != points.len() {
            return Err(ConnectorError::Protocol(
                "the plugin answered for another number of points".into(),
            ));
        }
        Ok(reply
            .readings
            .into_iter()
            .zip(points)
            .map(|(r, p)| to_reading(r, &p.data_type))
            .collect())
    }

    async fn subscribe(&self, points: &[PointSpec]) -> Result<Subscription, ConnectorError> {
        let session = self.session()?;
        let mut client = session.client.clone();
        let wanted = self.indices(points)?;
        let local: HashMap<u32, (usize, DataType)> = wanted
            .iter()
            .zip(points)
            .enumerate()
            .map(|(i, (w, p))| (*w, (i, p.data_type.clone())))
            .collect();
        // No deadline on the request: it would end the stream.
        let request = Request::new(v1::ReadRequest { points: wanted });
        let mut stream = timeout(self.options.timeout, client.subscribe(request))
            .await
            .map_err(|_| ConnectorError::Timeout("plugin subscribe".into()))?
            .map_err(|s| error(&s))?
            .into_inner();
        let (tx, subscription) = push::channel(points.len());
        // A plugin that hangs sends no change and no error: ask it, or its last values stay good.
        let mut prober = session.client.clone();
        let limit = self.options.timeout;
        let task = tokio::spawn(async move {
            let mut probe = tokio::time::interval(limit);
            let end = loop {
                let message = tokio::select! {
                    message = stream.message() => message,
                    _ = probe.tick() => {
                        match timeout(limit, prober.health(Request::new(v1::Empty {}))).await {
                            Ok(Ok(_)) => continue,
                            Ok(Err(s)) => break error(&s),
                            Err(_) => break ConnectorError::Timeout("plugin health".into()),
                        }
                    }
                };
                match message {
                    Ok(Some(change)) => {
                        if let (Some((index, ty)), Some(r)) =
                            (local.get(&change.point), change.reading)
                        {
                            tx.send(*index, to_reading(r, ty));
                        }
                    }
                    Ok(None) => break ConnectorError::Connect("the plugin ended".into()),
                    Err(s) => break error(&s),
                }
            };
            tx.close(end);
        });
        if let Some(old) = session.stream.lock().await.replace(task) {
            old.abort();
        }
        Ok(subscription)
    }
}

mod processor;

pub use processor::{Processor, Step};

/// The default plugin directory, or `HEPTGON_PLUGIN_DIR`.
#[must_use]
pub fn plugin_dir() -> PathBuf {
    std::env::var_os("HEPTGON_PLUGIN_DIR").map_or_else(
        || Path::new("/usr/lib/heptgon/plugins").to_path_buf(),
        PathBuf::from,
    )
}
