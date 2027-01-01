//! Files: the data messages of the JSON sink as CSV or Parquet, in a folder or in S3.
//!
//! A transport for `heptgon_sink_json::sink::run`. A sample is acknowledged once it is written
//! and synced to a spool file on the gateway. After [`Options::rotate`] the spool file is made
//! into a CSV or Parquet file and stored. While that fails, the file is kept and tried again,
//! the output counts as disconnected, and its queue fills as it does when a server is away.

mod render;
mod s3;

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use heptgon_core::time::UtcTime;
use heptgon_mqtt::client::{Events, LinkError, LinkEvent, Publisher};
use heptgon_mqtt::message::Message;
use heptgon_sink_json::row::row;
use rustls::pki_types::ServerName;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout_at};
use tokio_rustls::TlsConnector;

pub use s3::S3;

const QUEUE: usize = 1024;
const BATCH_MAX: usize = 1000;
/// A spool file also ends at this size.
const PART_BYTES: u64 = 32 * 1024 * 1024;
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_LAST: Duration = Duration::from_secs(60);
const PUT_LIMIT: Duration = Duration::from_secs(120);
/// The spool file that is being written.
const OPEN: &str = "open.jsonl";

/// What the finished files are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Format {
    /// Comma separated values with a header line.
    #[default]
    Csv,
    /// Apache Parquet with Snappy compression.
    Parquet,
}

/// Where the finished files go.
#[derive(Debug, Clone)]
pub enum Destination {
    /// A folder of this computer, or a share mounted on it.
    Folder(PathBuf),
    /// A bucket of S3 or a server with the same API.
    S3(S3),
}

/// What to write and where.
#[derive(Debug, Clone)]
pub struct Options {
    /// Folder of the spool. It belongs to this output alone.
    pub spool: PathBuf,
    /// First part of every file name.
    pub name: String,
    /// Where the finished files go.
    pub destination: Destination,
    /// Their format.
    pub format: Format,
    /// A file is finished this long after its first sample.
    pub rotate: Duration,
}

/// Why the options cannot be used. Never holds a secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SettingsError(String);

enum Item {
    Message(Option<render::Line>, Option<u64>),
    Stop,
}

/// Puts messages into the spool.
#[derive(Clone)]
pub struct FilePublisher {
    tx: mpsc::Sender<Item>,
}

impl FilePublisher {
    async fn put(&self, item: Item) -> Result<(), LinkError> {
        self.tx.send(item).await.map_err(|_| LinkError::Closed)
    }

    async fn message(&self, m: &Message, token: Option<u64>) -> Result<(), LinkError> {
        let line = row(&m.topic, &m.payload).map(render::Line::from);
        self.put(Item::Message(line, token)).await
    }
}

impl Publisher for FilePublisher {
    async fn publish(&self, m: &Message) -> Result<(), LinkError> {
        self.message(m, None).await
    }

    async fn publish_tracked(&self, m: &Message, token: u64) -> Result<(), LinkError> {
        self.message(m, Some(token)).await
    }

    async fn disconnect(&self) -> Result<(), LinkError> {
        self.put(Item::Stop).await
    }
}

/// Writes and ships. Nothing happens unless [`Events::next`] is being polled.
pub struct FileEvents {
    rx: mpsc::Receiver<Item>,
    options: Options,
    tls: Option<(TlsConnector, ServerName<'static>)>,
    open: Option<(File, Instant, u64)>,
    ready: VecDeque<LinkEvent>,
    connected: bool,
    stopped: bool,
    /// Not before this, and how long the last wait was.
    retry: Option<Instant>,
    wait: Duration,
}

/// Checks the options without writing anything.
///
/// # Errors
/// Says which setting cannot be used.
pub fn check(options: &Options) -> Result<(), SettingsError> {
    match &options.destination {
        Destination::Folder(path) if !path.is_absolute() => {
            Err(SettingsError("the folder must be an absolute path".into()))
        }
        Destination::Folder(_) => Ok(()),
        Destination::S3(s3) => s3::connector(s3).map(drop).map_err(SettingsError),
    }
}

/// A transport and its event stream.
///
/// # Errors
/// The options cannot be used, or the spool folder cannot be made.
pub fn connect(options: Options) -> Result<(FilePublisher, FileEvents), SettingsError> {
    check(&options)?;
    let tls = match &options.destination {
        Destination::S3(s3) => s3::connector(s3).map_err(SettingsError)?,
        Destination::Folder(_) => None,
    };
    let failed = |e: io::Error| SettingsError(format!("spool folder: {}", e.kind()));
    fs::create_dir_all(&options.spool).map_err(failed)?;
    let (tx, rx) = mpsc::channel(QUEUE);
    let events = FileEvents {
        rx,
        options,
        tls,
        open: None,
        ready: VecDeque::new(),
        connected: false,
        stopped: false,
        retry: None,
        wait: Duration::ZERO,
    };
    // What a run before this one left open is finished now.
    events.close_part().map_err(failed)?;
    Ok((FilePublisher { tx }, events))
}

/// The finished spool files, oldest first.
fn parts(spool: &Path) -> io::Result<Vec<PathBuf>> {
    let mut ready = Vec::new();
    for entry in fs::read_dir(spool)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "ready") {
            ready.push(path);
        }
    }
    ready.sort();
    Ok(ready)
}

impl FileEvents {
    /// Ends the open spool file, if there is one.
    fn close_part(&self) -> io::Result<()> {
        let open = self.options.spool.join(OPEN);
        if !open.exists() {
            return Ok(());
        }
        let stamp = s3::compact(UtcTime::now());
        let nanos = UtcTime::now().unix_nanos().rem_euclid(1_000_000_000);
        let ready = format!("{}-{stamp}-{nanos:09}.ready", self.options.name);
        fs::rename(open, self.options.spool.join(ready))
    }

    fn append(&mut self, lines: &[u8]) -> io::Result<()> {
        if self.open.is_none() {
            let path = self.options.spool.join(OPEN);
            let file = OpenOptions::new().create(true).append(true).open(path)?;
            let size = file.metadata()?.len();
            // The new name has to survive a power loss too.
            File::open(&self.options.spool)?.sync_all()?;
            self.open = Some((file, Instant::now() + self.options.rotate, size));
        }
        if let Some((file, _, size)) = &mut self.open {
            file.write_all(lines)?;
            file.sync_data()?;
            *size += lines.len() as u64;
        }
        Ok(())
    }

    fn rotate_if_due(&mut self) -> io::Result<()> {
        let due = self
            .open
            .as_ref()
            .is_some_and(|(_, end, size)| *end <= Instant::now() || *size >= PART_BYTES);
        if due {
            self.open = None;
            self.close_part()?;
        }
        Ok(())
    }

    /// Makes the file from a finished spool file and stores it.
    async fn ship(&self, part: &Path) -> Result<(), String> {
        let extension = match self.options.format {
            Format::Csv => "csv",
            Format::Parquet => "parquet",
        };
        let stem = part.file_stem().and_then(|s| s.to_str()).unwrap_or("data");
        let name = format!("{stem}.{extension}");
        let format = self.options.format;
        let (from, made) = (
            part.to_owned(),
            match &self.options.destination {
                // Made next to its final place, under a name that readers leave alone.
                Destination::Folder(folder) => folder.join(format!(".{name}.part")),
                Destination::S3(_) => part.with_extension("upload"),
            },
        );
        let to = made.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(folder) = to.parent() {
                fs::create_dir_all(folder)?;
            }
            match format {
                Format::Csv => render::csv(&from, &to),
                Format::Parquet => render::parquet(&from, &to),
            }
        })
        .await
        .map_err(|_| "the file could not be made".to_owned())?
        .map_err(|e| format!("cannot write the file: {}", e.kind()))?;
        let failed = |e: io::Error| format!("cannot store the file: {}", e.kind());
        match &self.options.destination {
            Destination::Folder(folder) => {
                fs::rename(&made, folder.join(&name)).map_err(failed)?;
            }
            Destination::S3(s3) => {
                let body = fs::read(&made).map_err(failed)?;
                s3::put(s3, self.tls.as_ref(), &name, body, PUT_LIMIT).await?;
                fs::remove_file(&made).map_err(failed)?;
            }
        }
        fs::remove_file(part).map_err(failed)
    }

    fn lost(&mut self, reason: String) {
        self.wait = (self.wait * 2).clamp(RETRY_FIRST, RETRY_LAST);
        self.retry = Some(Instant::now() + self.wait);
        self.connected = false;
        self.ready.push_back(LinkEvent::Disconnected { reason });
    }

    /// Stores what is finished, one after the other, until something fails.
    async fn ship_ready(&mut self) {
        let Ok(ready) = parts(&self.options.spool) else {
            return self.lost("the spool folder cannot be read".into());
        };
        for part in ready {
            if let Err(why) = self.ship(&part).await {
                return self.lost(why);
            }
        }
        self.retry = None;
        self.wait = Duration::ZERO;
    }

    /// Takes what is waiting, writes it, and reports it as delivered.
    async fn take(&mut self, first: Item) {
        let mut lines = Vec::new();
        let mut tokens = Vec::new();
        let mut next = Some(first);
        let mut count = 0;
        while let Some(item) = next.take() {
            match item {
                Item::Message(line, token) => {
                    if let Some(line) = line
                        && serde_json::to_writer(&mut lines, &line).is_ok()
                    {
                        lines.push(b'\n');
                    }
                    tokens.extend(token);
                    count += 1;
                }
                Item::Stop => {
                    self.stopped = true;
                    break;
                }
            }
            if count < BATCH_MAX {
                next = self.rx.try_recv().ok();
            }
        }
        if !lines.is_empty()
            && let Err(e) = self.append(&lines)
        {
            // Not acknowledged: the sink sends them again. The half line is left out later.
            self.open = None;
            let _ = self.close_part();
            return self.lost(format!("cannot write the spool: {}", e.kind()));
        }
        self.ready.extend(
            tokens
                .into_iter()
                .map(|token| LinkEvent::Delivered { token }),
        );
    }
}

impl Events for FileEvents {
    async fn next(&mut self) -> LinkEvent {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return event;
            }
            if self.stopped {
                self.stopped = false;
                self.connected = false;
                self.rx.close();
                return LinkEvent::Disconnected {
                    reason: "stopped".into(),
                };
            }
            if self.rx.is_closed() && self.rx.is_empty() {
                std::future::pending::<()>().await;
            }
            if let Some(at) = self.retry
                && at > Instant::now()
            {
                // What was queued for the lost link is sent again by the sink.
                match timeout_at(at, self.rx.recv()).await {
                    Ok(Some(Item::Message(..))) | Err(_) => {}
                    Ok(Some(Item::Stop) | None) => self.stopped = true,
                }
                continue;
            }
            if let Err(e) = self.rotate_if_due() {
                self.lost(format!("cannot close a spool file: {}", e.kind()));
                continue;
            }
            self.ship_ready().await;
            if !self.ready.is_empty() {
                continue;
            }
            if !self.connected {
                self.connected = true;
                while let Ok(item) = self.rx.try_recv() {
                    self.stopped |= matches!(item, Item::Stop);
                }
                return LinkEvent::Connected {
                    session_present: false,
                };
            }
            let wake = self
                .open
                .as_ref()
                .map_or_else(|| Instant::now() + RETRY_LAST, |(_, end, _)| *end);
            match timeout_at(wake, self.rx.recv()).await {
                Ok(Some(item)) => self.take(item).await,
                Ok(None) => self.stopped = true,
                Err(_) => {}
            }
        }
    }
}
