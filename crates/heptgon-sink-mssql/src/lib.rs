//! Microsoft SQL Server and Azure SQL: the data messages of the JSON sink as rows.
//!
//! A transport for `heptgon_sink_json::sink::run`, like the PostgreSQL output. Metadata, status
//! and events are acknowledged and left out. The output only inserts into the table it is given;
//! it creates nothing. A batch goes as one JSON parameter, so its size is not bound by the
//! server's limit on parameters. A replayed sample meets the unique index, which the table has
//! with `IGNORE_DUP_KEY = ON`.

use std::collections::VecDeque;
use std::time::Duration;

use heptgon_mqtt::client::{Events, LinkError, LinkEvent, Password, Publisher, TlsSettings};
use heptgon_mqtt::message::Message;
pub use heptgon_sink_json::row::table_name_ok;
use heptgon_sink_json::row::{Row, RowValue, row};
use serde_json::{Value, json};
use tiberius::error::Error;
use tiberius::{AuthMethod, Client, Config, EncryptionLevel};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

const QUEUE: usize = 1024;
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_LAST: Duration = Duration::from_secs(60);
/// A statement also ends near this size: a large one can time out again and again.
const MAX_BATCH_BYTES: usize = 512 * 1024;

type Connection = Client<Compat<TcpStream>>;

/// Where and how to insert.
#[derive(Debug, Clone)]
pub struct Options {
    /// Server name or address.
    pub host: String,
    /// Server port.
    pub port: u16,
    /// Database name.
    pub database: String,
    /// `table` or `schema.table`, lower case.
    pub table: String,
    /// Login. It needs `INSERT` on the table and nothing else.
    pub username: String,
    /// Its password.
    pub password: Option<Password>,
    /// `Some`: TLS is required. Its CA certificates are trusted in addition to the system's.
    /// A client certificate cannot be used.
    pub tls: Option<TlsSettings>,
    /// Most rows in one statement.
    pub batch_max: usize,
    /// Time for the connection and for one statement.
    pub timeout: Duration,
}

/// Why the options cannot be used. Never holds a secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SettingsError(String);

struct Target {
    config: Config,
    statement: String,
    timeout: Duration,
}

fn target(o: Options) -> Result<Target, SettingsError> {
    if !table_name_ok(&o.table) {
        return Err(SettingsError("the table name is not usable".into()));
    }
    let mut config = Config::new();
    config.host(&o.host);
    config.port(o.port);
    config.database(&o.database);
    config.application_name("heptgon");
    config.authentication(AuthMethod::sql_server(
        &o.username,
        o.password.as_ref().map_or("", Password::expose),
    ));
    match &o.tls {
        None => config.encryption(EncryptionLevel::NotSupported),
        Some(settings) => {
            if settings.identity.is_some() {
                return Err(SettingsError(
                    "a client certificate is not supported for SQL Server".into(),
                ));
            }
            // Reads the certificates now, so that a bad file is found before the start.
            heptgon_sink_http::client_config(settings).map_err(|e| SettingsError(e.to_string()))?;
            config.encryption(EncryptionLevel::Required);
            if let Some(pem) = &settings.ca_pem {
                config.trust_cert_ca_bundle(pem.clone());
            }
        }
    }
    let table = o.table.replace('.', "].[");
    let statement = format!(
        "insert into [{table}] (time, asset, point, value, value_bool, value_text, quality, seq, epoch) \
         select dateadd(millisecond, cast(t % 86400000 as int), \
         dateadd(day, cast(t / 86400000 as int), cast('19700101' as datetime2(3)))), \
         a, p, v, b, s, q, n, e from openjson(@P1) with (t bigint '$.t', a nvarchar(max) '$.a', \
         p nvarchar(max) '$.p', v float '$.v', b bit '$.b', s nvarchar(max) '$.s', \
         q nvarchar(max) '$.q', n bigint '$.n', e nvarchar(max) '$.e')"
    );
    Ok(Target {
        config,
        statement,
        timeout: o.timeout,
    })
}

/// Checks the options without opening anything.
///
/// # Errors
/// Says which setting cannot be used.
pub fn check(options: Options) -> Result<(), SettingsError> {
    target(options).map(drop)
}

/// The server's message can quote data, so only its number is passed on.
fn reason(what: &str, e: &Error) -> String {
    match e {
        Error::Tls(_) => format!("{what}: the certificate or the TLS handshake was refused"),
        _ => match e.code() {
            Some(code) => format!("{what}: SQL Server error {code}"),
            None => format!("{what}: the server cannot be reached"),
        },
    }
}

/// `true` if the row itself is refused (a data or constraint error): sending it again would never
/// work.
fn refuses_data(code: Option<u32>) -> bool {
    matches!(
        code,
        Some(220 | 232 | 245 | 515 | 547 | 2601 | 2627 | 2628 | 8114 | 8115 | 8152)
    )
}

async fn dial(config: &Config) -> Result<Connection, Error> {
    let tcp = TcpStream::connect(config.get_addr()).await?;
    tcp.set_nodelay(true)?;
    Client::connect(config.clone(), tcp.compat_write()).await
}

async fn open(target: &Target) -> Result<Connection, String> {
    let outcome = match dial(&target.config).await {
        // Azure SQL can send the client on to the node that holds the database.
        Err(Error::Routing { host, port }) => {
            let mut config = target.config.clone();
            config.host(host);
            config.port(port);
            dial(&config).await
        }
        other => other,
    };
    outcome.map_err(|e| reason("connect", &e))
}

enum Item {
    Message(Option<Row>, Option<u64>),
    Stop,
}

/// Puts messages into the next statement.
#[derive(Clone)]
pub struct MssqlPublisher {
    tx: mpsc::Sender<Item>,
}

impl MssqlPublisher {
    async fn put(&self, item: Item) -> Result<(), LinkError> {
        self.tx.send(item).await.map_err(|_| LinkError::Closed)
    }
}

impl Publisher for MssqlPublisher {
    async fn publish(&self, m: &Message) -> Result<(), LinkError> {
        self.put(Item::Message(row(&m.topic, &m.payload), None))
            .await
    }

    async fn publish_tracked(&self, m: &Message, token: u64) -> Result<(), LinkError> {
        self.put(Item::Message(row(&m.topic, &m.payload), Some(token)))
            .await
    }

    async fn disconnect(&self) -> Result<(), LinkError> {
        self.put(Item::Stop).await
    }
}

type Batch = Vec<(Option<Row>, Option<u64>)>;

/// The rows of a batch as the parameter of the statement; `None` if it has none.
fn parameter(batch: &Batch) -> Option<String> {
    let rows: Vec<Value> = batch
        .iter()
        .filter_map(|(row, _)| row.as_ref())
        .map(|r| {
            let (number, flag, text) = match &r.value {
                RowValue::Number(n) => (Some(*n), None, None),
                RowValue::Bool(b) => (None, Some(*b), None),
                RowValue::Text(s) => (None, None, Some(s.as_str())),
                RowValue::Null => (None, None, None),
            };
            json!({
                "t": r.ts_ms, "a": r.asset, "p": r.point, "v": number, "b": flag, "s": text,
                "q": r.quality, "n": r.seq, "e": r.epoch,
            })
        })
        .collect();
    (!rows.is_empty()).then(|| Value::Array(rows).to_string())
}

async fn insert(
    client: &mut Connection,
    statement: &str,
    batch: &Batch,
) -> Result<(), tiberius::error::Error> {
    let Some(rows) = parameter(batch) else {
        return Ok(());
    };
    client.execute(statement, &[&rows]).await.map(drop)
}

/// Runs the statements. Nothing goes out unless [`Events::next`] is being polled.
pub struct MssqlEvents {
    rx: mpsc::Receiver<Item>,
    target: Target,
    batch_max: usize,
    client: Option<Connection>,
    ready: VecDeque<LinkEvent>,
    work: VecDeque<Batch>,
    wait: Duration,
    stopped: bool,
}

/// A transport and its event stream.
///
/// # Errors
/// The options cannot be used.
pub fn connect(options: Options) -> Result<(MssqlPublisher, MssqlEvents), SettingsError> {
    let batch_max = options.batch_max.max(1);
    let (tx, rx) = mpsc::channel(QUEUE);
    let events = MssqlEvents {
        rx,
        target: target(options)?,
        batch_max,
        client: None,
        ready: VecDeque::new(),
        work: VecDeque::new(),
        wait: Duration::ZERO,
        stopped: false,
    };
    Ok((MssqlPublisher { tx }, events))
}

impl MssqlEvents {
    async fn gather(&mut self) {
        let Some(first) = self.rx.recv().await else {
            self.stopped = true;
            return;
        };
        let mut batch = Batch::new();
        let mut bytes = 0;
        let mut next = Some(first);
        while let Some(item) = next.take() {
            match item {
                Item::Message(row, token) => {
                    bytes += row.as_ref().map_or(0, Row::size);
                    batch.push((row, token));
                }
                Item::Stop => {
                    self.stopped = true;
                    break;
                }
            }
            if batch.len() < self.batch_max && bytes < MAX_BATCH_BYTES {
                next = self.rx.try_recv().ok();
            }
        }
        if !batch.is_empty() {
            self.work.push_back(batch);
        }
    }

    fn lost(&mut self, reason: String) {
        self.client = None;
        self.work.clear();
        self.wait = (self.wait * 2).clamp(RETRY_FIRST, RETRY_LAST);
        self.ready.push_back(LinkEvent::Disconnected { reason });
    }

    async fn send(&mut self, mut batch: Batch) {
        let Some(client) = &mut self.client else {
            return;
        };
        let outcome = timeout(
            self.target.timeout,
            insert(client, &self.target.statement, &batch),
        )
        .await;
        let tokens = |batch: &Batch| batch.iter().filter_map(|(_, t)| *t).collect::<Vec<_>>();
        match outcome {
            Ok(Ok(())) => {
                self.wait = Duration::ZERO;
                self.ready.extend(
                    tokens(&batch)
                        .into_iter()
                        .map(|token| LinkEvent::Delivered { token }),
                );
            }
            Ok(Err(e)) if refuses_data(e.code()) && batch.len() > 1 => {
                let rest = batch.split_off(batch.len() / 2);
                self.work.push_front(rest);
                self.work.push_front(batch);
            }
            Ok(Err(e)) if refuses_data(e.code()) => {
                self.ready.extend(
                    tokens(&batch)
                        .into_iter()
                        .map(|token| LinkEvent::Rejected { token }),
                );
            }
            Ok(Err(e)) => self.lost(reason("insert", &e)),
            Err(_) => self.lost("insert: no answer in time".into()),
        }
    }
}

impl Events for MssqlEvents {
    async fn next(&mut self) -> LinkEvent {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return event;
            }
            if let Some(batch) = self.work.pop_front() {
                self.send(batch).await;
                continue;
            }
            if self.stopped {
                self.stopped = false;
                self.rx.close();
                self.ready.push_back(LinkEvent::Disconnected {
                    reason: "stopped".into(),
                });
                continue;
            }
            if self.rx.is_closed() && self.rx.is_empty() {
                std::future::pending::<()>().await;
            }
            if self.client.is_some() {
                self.gather().await;
                continue;
            }
            tokio::time::sleep(self.wait).await;
            match timeout(self.target.timeout, open(&self.target)).await {
                Ok(Ok(client)) => {
                    // What was queued for the lost link is sent again by the sink.
                    while let Ok(item) = self.rx.try_recv() {
                        self.stopped |= matches!(item, Item::Stop);
                    }
                    self.client = Some(client);
                    return LinkEvent::Connected {
                        session_present: false,
                    };
                }
                Ok(Err(why)) => self.lost(why),
                Err(_) => self.lost("connect: no answer in time".into()),
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use heptgon_mqtt::client::ClientIdentity;

    fn options(tls: Option<TlsSettings>) -> Options {
        Options {
            host: "127.0.0.1".into(),
            port: 1433,
            database: "d".into(),
            table: "dbo.samples".into(),
            username: "u".into(),
            password: Some(Password::new("not-in-the-statement".into())),
            tls,
            batch_max: 100,
            timeout: Duration::from_secs(1),
        }
    }

    #[test]
    fn the_table_name_is_bracketed_and_checked() {
        let target = target(options(None)).unwrap();
        assert!(
            target
                .statement
                .starts_with("insert into [dbo].[samples] (")
        );
        assert!(!target.statement.contains("not-in-the-statement"));
        let mut bad = options(None);
        bad.table = "x] ; drop table y --".into();
        assert!(check(bad).is_err());
    }

    #[test]
    fn a_client_certificate_and_a_bad_ca_are_refused_before_the_start() {
        check(options(Some(TlsSettings::default()))).unwrap();
        assert!(
            check(options(Some(TlsSettings {
                ca_pem: Some(b"not a certificate".to_vec()),
                identity: None,
            })))
            .is_err()
        );
        assert!(
            check(options(Some(TlsSettings {
                ca_pem: None,
                identity: Some(ClientIdentity {
                    cert_pem: vec![],
                    key_pem: vec![],
                }),
            })))
            .is_err()
        );
    }

    #[test]
    fn a_batch_is_one_json_parameter() {
        let row = |value| Row {
            ts_ms: 5,
            asset: "e/s".into(),
            point: "p".into(),
            value,
            quality: "good".into(),
            seq: 7,
            epoch: "ab".into(),
        };
        let batch: Batch = vec![
            (Some(row(RowValue::Number(2.5))), Some(1)),
            (None, Some(2)),
            (Some(row(RowValue::Text("o\"n".into()))), Some(3)),
        ];
        let sent: Value = serde_json::from_str(&parameter(&batch).unwrap()).unwrap();
        assert_eq!(
            sent,
            json!([
                {"t":5,"a":"e/s","p":"p","v":2.5,"b":null,"s":null,"q":"good","n":7,"e":"ab"},
                {"t":5,"a":"e/s","p":"p","v":null,"b":null,"s":"o\"n","q":"good","n":7,"e":"ab"},
            ])
        );
        assert_eq!(parameter(&vec![(None, Some(1))]), None);
    }

    #[test]
    fn only_data_errors_drop_a_row() {
        for data in [515, 547, 2628, 8115] {
            assert!(refuses_data(Some(data)), "{data}");
        }
        // No such table, no permission, login failed, disk full.
        for keeps in [208, 229, 18456, 1105] {
            assert!(!refuses_data(Some(keeps)), "{keeps}");
        }
        assert!(!refuses_data(None));
    }
}
