//! The plugin side: serves a [`Connector`] to the daemon.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use heptgon_connector_sdk::push::Update;
use heptgon_connector_sdk::{Connector, ConnectorError, Health, PointSpec, Reading};
use heptgon_core::hierarchy::{AssetPath, Hierarchy, Level, PointId, PointPath};
use heptgon_core::time::UtcTime;
use tokio::io::AsyncReadExt;
use tokio::net::UnixStream;
use tokio::sync::{RwLock, mpsc};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status};

use crate::v1::plugin_server::{Plugin, PluginServer};
use crate::{MAX_MESSAGE, PROTOCOL, SOCKET_ENV, input, reading, status, v1};

/// What the daemon sends to configure the plugin.
#[derive(Debug)]
pub struct Setup {
    /// The `settings` of the connection.
    pub settings: BTreeMap<String, String>,
    /// The `secrets` of the connection, resolved.
    pub secrets: BTreeMap<String, String>,
    /// The points. The ids are placeholders: a plugin only needs address, type and interval.
    /// For a processor these are its outputs.
    pub points: Vec<PointSpec>,
    /// Names of the inputs of a processor, empty for a source.
    pub inputs: Vec<String>,
}

/// The connector and its points, once configured.
type State<C> = Arc<RwLock<Option<(C, Vec<PointSpec>)>>>;

struct Service<C, F> {
    name: &'static str,
    version: &'static str,
    subscribe: bool,
    batch: bool,
    build: F,
    state: State<C>,
}

fn specs(points: Vec<v1::Point>) -> Option<Vec<PointSpec>> {
    let hierarchy = Hierarchy::new(&[Level::Asset]).ok()?;
    let asset = AssetPath::parse(&hierarchy, "plugin").ok()?;
    points
        .into_iter()
        .enumerate()
        .map(|(i, p)| {
            Some(PointSpec {
                id: PointId::new(asset.clone(), PointPath::parse(&format!("p{i}")).ok()?),
                address: p.address,
                data_type: p.data_type.parse().ok()?,
                interval: Duration::from_millis(p.interval_ms),
            })
        })
        .collect()
}

fn pick(all: &[PointSpec], wanted: &[u32]) -> Result<Vec<PointSpec>, Status> {
    wanted
        .iter()
        .map(|i| all.get(*i as usize).cloned())
        .collect::<Option<_>>()
        .ok_or_else(|| Status::invalid_argument("unknown point"))
}

fn not_configured() -> Status {
    Status::failed_precondition("not configured")
}

#[tonic::async_trait]
impl<C, F> Plugin for Service<C, F>
where
    C: Connector,
    F: Fn(&Setup) -> Result<C, ConnectorError> + Send + Sync + 'static,
{
    async fn hello(
        &self,
        _: Request<v1::HelloRequest>,
    ) -> Result<Response<v1::HelloReply>, Status> {
        Ok(Response::new(v1::HelloReply {
            protocol: PROTOCOL,
            name: self.name.into(),
            version: self.version.into(),
            subscribe: self.subscribe,
            batch: self.batch,
            process: false,
        }))
    }

    async fn configure(
        &self,
        request: Request<v1::ConfigureRequest>,
    ) -> Result<Response<v1::Empty>, Status> {
        let r = request.into_inner();
        let setup = Setup {
            settings: r.settings.into_iter().collect(),
            secrets: r.secrets.into_iter().collect(),
            points: specs(r.points).ok_or_else(|| Status::invalid_argument("bad point"))?,
            inputs: r.inputs,
        };
        let connector = (self.build)(&setup).map_err(|e| status(&e))?;
        *self.state.write().await = Some((connector, setup.points));
        Ok(Response::new(v1::Empty {}))
    }

    async fn connect(&self, _: Request<v1::Empty>) -> Result<Response<v1::Empty>, Status> {
        let mut state = self.state.write().await;
        let (connector, _) = state.as_mut().ok_or_else(not_configured)?;
        connector.connect().await.map_err(|e| status(&e))?;
        Ok(Response::new(v1::Empty {}))
    }

    async fn disconnect(&self, _: Request<v1::Empty>) -> Result<Response<v1::Empty>, Status> {
        if let Some((connector, _)) = self.state.write().await.as_mut() {
            connector.disconnect().await;
        }
        Ok(Response::new(v1::Empty {}))
    }

    async fn read(
        &self,
        request: Request<v1::ReadRequest>,
    ) -> Result<Response<v1::ReadReply>, Status> {
        let state = self.state.read().await;
        let (connector, all) = state.as_ref().ok_or_else(not_configured)?;
        let points = pick(all, &request.get_ref().points)?;
        let readings = connector.read(&points).await.map_err(|e| status(&e))?;
        Ok(Response::new(v1::ReadReply {
            readings: readings.iter().map(reading).collect(),
        }))
    }

    type SubscribeStream = ReceiverStream<Result<v1::Change, Status>>;

    async fn subscribe(
        &self,
        request: Request<v1::ReadRequest>,
    ) -> Result<Response<Self::SubscribeStream>, Status> {
        let wanted = request.into_inner().points;
        let state = self.state.read().await;
        let (connector, all) = state.as_ref().ok_or_else(not_configured)?;
        let points = pick(all, &wanted)?;
        let mut subscription = connector.subscribe(&points).await.map_err(|e| status(&e))?;
        let (tx, rx) = mpsc::channel(64);
        tokio::spawn(async move {
            loop {
                let update = tokio::select! {
                    u = subscription.recv() => u,
                    () = tx.closed() => return,
                };
                let item = match update {
                    Update::Change { index, reading: r } => match wanted.get(index) {
                        Some(point) => Ok(v1::Change {
                            point: *point,
                            reading: Some(reading(&r)),
                        }),
                        None => continue,
                    },
                    // The plugin protocol has no message for events (experimental, ADR-0041).
                    Update::Alarm(_) => continue,
                    Update::Closed(e) => Err(status(&e)),
                };
                let last = item.is_err();
                if tx.send(item).await.is_err() || last {
                    return;
                }
            }
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn process(
        &self,
        _: Request<v1::ProcessRequest>,
    ) -> Result<Response<v1::ReadReply>, Status> {
        Err(Status::unimplemented("this plugin is not a processor"))
    }

    async fn health(&self, _: Request<v1::Empty>) -> Result<Response<v1::HealthReply>, Status> {
        let state = self.state.read().await;
        let degraded = match state.as_ref().map(|(c, _)| c.health()) {
            Some(Health::Degraded(why)) => why,
            _ => String::new(),
        };
        Ok(Response::new(v1::HealthReply { degraded }))
    }
}

/// Connects to the daemon and serves `build`'s connector until the daemon goes away (its end of
/// the standard input closes). `subscribe` and `batch` are the capabilities of the connector.
///
/// # Errors
/// When the socket variable is missing or the socket cannot be used.
pub async fn serve<C, F>(
    name: &'static str,
    version: &'static str,
    subscribe: bool,
    batch: bool,
    build: F,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    C: Connector,
    F: Fn(&Setup) -> Result<C, ConnectorError> + Send + Sync + 'static,
{
    run(Service {
        name,
        version,
        subscribe,
        batch,
        build,
        state: Arc::default(),
    })
    .await
}

/// A program that computes points from other points (ADR-0046). It has no way to write to a
/// device: it only answers the daemon.
pub trait Process: Send + Sync + 'static {
    /// The outputs from the inputs as they are at `at`, both in the order of the configuration.
    fn process(
        &self,
        inputs: Vec<Reading>,
        at: UtcTime,
    ) -> impl Future<Output = Result<Vec<Reading>, ConnectorError>> + Send;
}

struct Processing<P, F> {
    name: &'static str,
    version: &'static str,
    build: F,
    state: RwLock<Option<P>>,
}

fn not_a_source() -> Status {
    Status::unimplemented("this plugin is a processor")
}

#[tonic::async_trait]
impl<P, F> Plugin for Processing<P, F>
where
    P: Process,
    F: Fn(&Setup) -> Result<P, ConnectorError> + Send + Sync + 'static,
{
    async fn hello(
        &self,
        _: Request<v1::HelloRequest>,
    ) -> Result<Response<v1::HelloReply>, Status> {
        Ok(Response::new(v1::HelloReply {
            protocol: PROTOCOL,
            name: self.name.into(),
            version: self.version.into(),
            subscribe: false,
            batch: false,
            process: true,
        }))
    }

    async fn configure(
        &self,
        request: Request<v1::ConfigureRequest>,
    ) -> Result<Response<v1::Empty>, Status> {
        let r = request.into_inner();
        let setup = Setup {
            settings: r.settings.into_iter().collect(),
            secrets: r.secrets.into_iter().collect(),
            points: specs(r.points).ok_or_else(|| Status::invalid_argument("bad point"))?,
            inputs: r.inputs,
        };
        let processor = (self.build)(&setup).map_err(|e| status(&e))?;
        *self.state.write().await = Some(processor);
        Ok(Response::new(v1::Empty {}))
    }

    async fn connect(&self, _: Request<v1::Empty>) -> Result<Response<v1::Empty>, Status> {
        Ok(Response::new(v1::Empty {}))
    }

    async fn disconnect(&self, _: Request<v1::Empty>) -> Result<Response<v1::Empty>, Status> {
        Ok(Response::new(v1::Empty {}))
    }

    async fn read(&self, _: Request<v1::ReadRequest>) -> Result<Response<v1::ReadReply>, Status> {
        Err(not_a_source())
    }

    type SubscribeStream = ReceiverStream<Result<v1::Change, Status>>;

    async fn subscribe(
        &self,
        _: Request<v1::ReadRequest>,
    ) -> Result<Response<Self::SubscribeStream>, Status> {
        Err(not_a_source())
    }

    async fn process(
        &self,
        request: Request<v1::ProcessRequest>,
    ) -> Result<Response<v1::ReadReply>, Status> {
        let r = request.into_inner();
        let state = self.state.read().await;
        let processor = state.as_ref().ok_or_else(not_configured)?;
        let at = UtcTime::from_unix_nanos(r.unix_nanos.into())
            .map_err(|_| Status::invalid_argument("bad time"))?;
        let inputs = r.inputs.into_iter().map(input).collect();
        let readings = processor
            .process(inputs, at)
            .await
            .map_err(|e| status(&e))?;
        Ok(Response::new(v1::ReadReply {
            readings: readings.iter().map(reading).collect(),
        }))
    }

    async fn health(&self, _: Request<v1::Empty>) -> Result<Response<v1::HealthReply>, Status> {
        Ok(Response::new(v1::HealthReply::default()))
    }
}

/// [`serve`] for a processor.
///
/// # Errors
/// When the socket variable is missing or the socket cannot be used.
pub async fn serve_processor<P, F>(
    name: &'static str,
    version: &'static str,
    build: F,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    P: Process,
    F: Fn(&Setup) -> Result<P, ConnectorError> + Send + Sync + 'static,
{
    run(Processing {
        name,
        version,
        build,
        state: RwLock::new(None),
    })
    .await
}

async fn run(service: impl Plugin) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let path = std::env::var_os(SOCKET_ENV).ok_or("not started by heptgond")?;
    let stream = UnixStream::connect(path).await?;
    // One connection only; the stream of further ones never yields.
    let incoming =
        tokio_stream::once(Ok::<_, std::io::Error>(stream)).chain(tokio_stream::pending());
    let server = tonic::transport::Server::builder()
        .add_service(PluginServer::new(service).max_decoding_message_size(MAX_MESSAGE))
        .serve_with_incoming(incoming);
    let daemon_gone = async {
        let mut stdin = tokio::io::stdin();
        let mut buf = [0u8; 16];
        while matches!(stdin.read(&mut buf).await, Ok(n) if n > 0) {}
    };
    tokio::select! {
        r = server => r?,
        () = daemon_gone => {}
    }
    Ok(())
}
