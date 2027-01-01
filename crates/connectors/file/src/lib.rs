//! File ingestion: reads values that another program writes to a file.
//!
//! Requirements: FR-C08 (file ingestion), FR-C05 (bad quality, never a made-up value), FR-M07
//! (read only: the file is only opened for reading). ADR-0039.
//!
//! With `replay`, the file is a recording (the CSV of the file output) and is played back.
//!
//! A `.csv` file has a header line and data lines; the last complete line is read and a point
//! address is a column name. A `.json` file is one document and a point address is a JSON Pointer.
//! Files live under one directory that the operator of the host chooses, never the configuration.

#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub mod fuzz;
mod replay;
mod source;
mod values;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

use heptgon_connector_sdk::{Capabilities, Connector, ConnectorError, PointSpec, Reading};
use heptgon_core::time::UtcTime;
use heptgon_core::value::DataType;
use tokio::time::timeout;

pub use source::name_ok;
use values::Format;

/// Name of this crate, used in diagnostics and conformance reports.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Connection settings. The connector crate does not depend on the config crate (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOptions {
    /// The only directory that may be read from. Set by the operator, not by the configuration.
    pub root: PathBuf,
    /// Path of the file below `root`, ending in `.csv` or `.json`.
    pub name: String,
    /// Longest wait for one read.
    pub timeout: Duration,
    /// The file is a recording to play back, not a file that is written now.
    pub replay: bool,
}

/// The file connector.
#[derive(Debug)]
pub struct FileConnector {
    options: FileOptions,
    format: Format,
    connected: bool,
    /// The recording and when its playing started.
    playing: Option<(replay::Recording, tokio::time::Instant)>,
    running: Arc<Semaphore>,
}

impl FileConnector {
    /// Builds the connector and checks the name and the addresses.
    ///
    /// # Errors
    /// [`ConnectorError::Config`] naming the problem.
    pub fn new(options: FileOptions, points: &[PointSpec]) -> Result<Self, ConnectorError> {
        let format = Format::of(&options.name)
            .filter(|_| name_ok(&options.name))
            .ok_or_else(|| {
                ConnectorError::Config(
                    "the name is a relative path without '..' that ends in .csv or .json".into(),
                )
            })?;
        if options.replay && format != Format::Csv {
            return Err(ConnectorError::Config(
                "a recording to replay ends in .csv".into(),
            ));
        }
        if let Some(p) = points.iter().find(|p| !format.address_ok(&p.address)) {
            return Err(ConnectorError::Config(format!(
                "point '{}': the address is {}",
                p.id,
                format.address_help()
            )));
        }
        Ok(Self {
            options,
            format,
            connected: false,
            playing: None,
            running: Arc::new(Semaphore::new(1)),
        })
    }

    async fn load(&self) -> Result<(source::Content, Option<UtcTime>), ConnectorError> {
        let format = self.format;
        self.blocking(move |root, name| source::read(root, name, format))
            .await
    }

    async fn blocking<T: Send + 'static>(
        &self,
        read: impl FnOnce(&Path, &str) -> Result<T, ConnectorError> + Send + 'static,
    ) -> Result<T, ConnectorError> {
        let (root, name) = (self.options.root.clone(), self.options.name.clone());
        // A read that hangs cannot be stopped: no second one is started beside it.
        let Ok(running) = Arc::clone(&self.running).try_acquire_owned() else {
            return Err(ConnectorError::Timeout(
                "the file is still being read".into(),
            ));
        };
        let work = tokio::task::spawn_blocking(move || {
            let _running = running;
            read(&root, &name)
        });
        timeout(self.options.timeout, work)
            .await
            .map_err(|_| ConnectorError::Timeout("reading the file took too long".into()))?
            .map_err(|_| ConnectorError::Connect("reading the file failed".into()))?
    }
}

impl Connector for FileConnector {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            browse: false,
            read: true,
            subscribe: false,
            batch: true,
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
            ],
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        self.disconnect().await;
        if self.options.replay {
            let recording = self
                .blocking(|root, name| replay::Recording::parse(&source::recording(root, name)?))
                .await?;
            self.playing = Some((recording, tokio::time::Instant::now()));
        } else {
            self.load().await?;
        }
        self.connected = true;
        Ok(())
    }

    async fn disconnect(&mut self) {
        self.connected = false;
        self.playing = None;
    }

    async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
        if !self.connected {
            return Err(ConnectorError::Connect("not connected".into()));
        }
        if let Some((recording, start)) = &self.playing {
            let elapsed = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
            return Ok(points
                .iter()
                .map(|p| recording.reading(p, elapsed))
                .collect());
        }
        // The time of the file is the source time, so a writer that stopped can be seen.
        let (content, modified) = self.load().await?;
        Ok(points
            .iter()
            .map(|p| content.reading(&p.address, &p.data_type, modified))
            .collect())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod running_tests {
    use super::*;

    #[tokio::test]
    async fn no_second_read_is_started_beside_one_that_hangs() {
        let options = FileOptions {
            root: std::env::temp_dir(),
            name: "absent.json".into(),
            timeout: std::time::Duration::from_secs(1),
            replay: false,
        };
        let file = FileConnector::new(options, &[]).unwrap();
        let _held = Arc::clone(&file.running).try_acquire_owned().unwrap();
        let second = file.load().await.map(drop);
        assert!(
            matches!(second, Err(ConnectorError::Timeout(_))),
            "{second:?}"
        );
    }
}
