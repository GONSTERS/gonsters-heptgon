//! Sample plugin (FR-C07): the simulator behind the plugin protocol. Point addresses are those of
//! the `sim` connector.
//!
//! Settings: `seed`, and for tests `fault` = `exit`, `hang` or `short` (on every read), or `mute`
//! (a subscription without changes from a plugin that answers nothing else any more).

use std::time::Duration;

use heptgon_connector_sdk::push::{self, Subscription};
use heptgon_connector_sdk::{Capabilities, Connector, ConnectorError, Health, PointSpec, Reading};
use heptgon_connector_sim::{SimConnector, SimOptions};

struct Sample {
    sim: SimConnector,
    fault: Option<String>,
}

impl Connector for Sample {
    fn capabilities(&self) -> Capabilities {
        self.sim.capabilities()
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        self.sim.connect().await
    }

    async fn disconnect(&mut self) {
        self.sim.disconnect().await;
    }

    async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
        match self.fault.as_deref() {
            Some("exit") => std::process::exit(1),
            Some("hang") => tokio::time::sleep(Duration::from_secs(3600)).await,
            Some("short") => return Ok(Vec::new()),
            _ => {}
        }
        self.sim.read(points).await
    }

    async fn subscribe(&self, points: &[PointSpec]) -> Result<Subscription, ConnectorError> {
        if self.fault.as_deref() != Some("mute") {
            return Err(ConnectorError::Unsupported("subscribe".into()));
        }
        let (tx, subscription) = push::channel(points.len());
        tokio::spawn(async move {
            let _open = tx;
            std::future::pending::<()>().await;
        });
        Ok(subscription)
    }

    fn health(&self) -> Health {
        if self.fault.as_deref() == Some("mute") {
            std::thread::sleep(Duration::from_secs(3600));
        }
        Health::Healthy
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    heptgon_plugin_proto::serve("sample", env!("CARGO_PKG_VERSION"), false, true, |setup| {
        let mut options = SimOptions::default();
        if let Some(seed) = setup.settings.get("seed") {
            options.seed = seed
                .parse()
                .map_err(|_| ConnectorError::Config("seed must be a number".into()))?;
        }
        Ok(Sample {
            sim: SimConnector::new(options, &setup.points)?,
            fault: setup.settings.get("fault").cloned(),
        })
    })
    .await
}
