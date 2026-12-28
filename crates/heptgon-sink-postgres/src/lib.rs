//! PostgreSQL and TimescaleDB: the data messages of the JSON sink as rows.
//!
//! A transport for `heptgon_sink_json::sink::run`, like the HTTPS push. Metadata, status and
//! events are acknowledged and left out. The output only inserts into the table it is given; it
//! creates nothing. A replayed sample meets the unique key and is ignored.

use std::collections::VecDeque;
use std::time::Duration;

use heptgon_mqtt::client::{Events, LinkError, LinkEvent, Password, Publisher, TlsSettings};
use heptgon_mqtt::message::Message;
use heptgon_sink_json::row::{Row, RowValue, row};
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_postgres::config::SslMode;
use tokio_postgres::error::SqlState;
use tokio_postgres::{Client, Config, NoTls};
use tokio_postgres_rustls::MakeRustlsConnect;

const QUEUE: usize = 1024;
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_LAST: Duration = Duration::from_secs(60);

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
    /// Login role. It needs `INSERT` on the table and nothing else.
    pub username: String,
    /// Its password.
    pub password: Option<Password>,
    /// `Some`: TLS is required.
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

/// `true` for `table` or `schema.table` of lower case letters, digits and `_`. Only such a name
/// is put into the statement.
#[must_use]
pub fn table_name_ok(name: &str) -> bool {
    let part = |p: &str| {
        (1..=63).contains(&p.len())
            && p.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            && !p.starts_with(|c: char| c.is_ascii_digit())
    };
    let parts: Vec<_> = name.split('.').collect();
    parts.len() <= 2 && parts.iter().all(|p| part(p))
}

struct Target {
    config: Config,
    tls: Option<MakeRustlsConnect>,
    statement: String,
    timeout: Duration,
}

fn target(o: Options) -> Result<Target, SettingsError> {
    if !table_name_ok(&o.table) {
        return Err(SettingsError("the table name is not usable".into()));
    }
    let tls = match &o.tls {
        None => None,
        Some(settings) => Some(MakeRustlsConnect::new(
            heptgon_sink_http::client_config(settings).map_err(|e| SettingsError(e.to_string()))?,
        )),
    };
    let mut config = Config::new();
    config
        .host(&o.host)
        .port(o.port)
        .dbname(&o.database)
        .user(&o.username)
        .application_name("heptgon")
        .connect_timeout(o.timeout)
        .ssl_mode(if tls.is_some() {
            SslMode::Require
        } else {
            SslMode::Disable
        });
    if let Some(password) = &o.password {
        config.password(password.expose());
    }
    let statement = format!(
        "insert into {} (time, asset, point, value, value_bool, value_text, quality, seq, epoch) \
         select 'epoch'::timestamptz + t * interval '1 millisecond', a, p, v, b, s, q, n, e \
         from unnest($1::int8[], $2::text[], $3::text[], $4::float8[], $5::bool[], $6::text[], \
         $7::text[], $8::int8[], $9::text[]) as u(t, a, p, v, b, s, q, n, e) \
         on conflict do nothing",
        o.table
    );
    Ok(Target {
        config,
        tls,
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

/// The server's message can quote data, so only its code is passed on.
fn reason(what: &str, e: &tokio_postgres::Error) -> String {
    match e.code() {
        Some(code) => format!("{what}: SQLSTATE {}", code.code()),
        None => format!("{what}: the server cannot be reached"),
    }
}

/// `true` if the row itself is refused (SQLSTATE classes 22 and 23, a data or constraint error):
/// sending it again would never work.
fn refuses_data(code: Option<&SqlState>) -> bool {
    code.is_some_and(|c| c.code().starts_with("22") || c.code().starts_with("23"))
}

async fn open(target: &Target) -> Result<Client, String> {
    let failed = |e: tokio_postgres::Error| reason("connect", &e);
    match &target.tls {
        Some(tls) => {
            let (client, connection) = target.config.connect(tls.clone()).await.map_err(failed)?;
            tokio::spawn(connection);
            Ok(client)
        }
        None => {
            let (client, connection) = target.config.connect(NoTls).await.map_err(failed)?;
            tokio::spawn(connection);
            Ok(client)
        }
    }
}

enum Item {
    Message(Option<Row>, Option<u64>),
    Stop,
}

/// Puts messages into the next statement.
#[derive(Clone)]
pub struct PostgresPublisher {
    tx: mpsc::Sender<Item>,
}

impl PostgresPublisher {
    async fn put(&self, item: Item) -> Result<(), LinkError> {
        self.tx.send(item).await.map_err(|_| LinkError::Closed)
    }
}

impl Publisher for PostgresPublisher {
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

async fn insert(
    client: &Client,
    statement: &str,
    batch: &Batch,
) -> Result<(), tokio_postgres::Error> {
    let rows: Vec<&Row> = batch.iter().filter_map(|(r, _)| r.as_ref()).collect();
    if rows.is_empty() {
        return Ok(());
    }
    let times: Vec<i64> = rows.iter().map(|r| r.ts_ms).collect();
    let assets: Vec<&str> = rows.iter().map(|r| r.asset.as_str()).collect();
    let points: Vec<&str> = rows.iter().map(|r| r.point.as_str()).collect();
    let numbers: Vec<Option<f64>> = rows
        .iter()
        .map(|r| match r.value {
            RowValue::Number(n) => Some(n),
            _ => None,
        })
        .collect();
    let bools: Vec<Option<bool>> = rows
        .iter()
        .map(|r| match r.value {
            RowValue::Bool(b) => Some(b),
            _ => None,
        })
        .collect();
    let texts: Vec<Option<&str>> = rows
        .iter()
        .map(|r| match &r.value {
            RowValue::Text(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    let qualities: Vec<&str> = rows.iter().map(|r| r.quality.as_str()).collect();
    let seqs: Vec<i64> = rows.iter().map(|r| r.seq).collect();
    let epochs: Vec<&str> = rows.iter().map(|r| r.epoch.as_str()).collect();
    client
        .execute(
            statement,
            &[
                &times, &assets, &points, &numbers, &bools, &texts, &qualities, &seqs, &epochs,
            ],
        )
        .await
        .map(drop)
}

/// Runs the statements. Nothing goes out unless [`Events::next`] is being polled.
pub struct PostgresEvents {
    rx: mpsc::Receiver<Item>,
    target: Target,
    batch_max: usize,
    client: Option<Client>,
    ready: VecDeque<LinkEvent>,
    work: VecDeque<Batch>,
    wait: Duration,
    stopped: bool,
}

/// A transport and its event stream.
///
/// # Errors
/// The options cannot be used.
pub fn connect(options: Options) -> Result<(PostgresPublisher, PostgresEvents), SettingsError> {
    let batch_max = options.batch_max.max(1);
    let (tx, rx) = mpsc::channel(QUEUE);
    let events = PostgresEvents {
        rx,
        target: target(options)?,
        batch_max,
        client: None,
        ready: VecDeque::new(),
        work: VecDeque::new(),
        wait: Duration::ZERO,
        stopped: false,
    };
    Ok((PostgresPublisher { tx }, events))
}

impl PostgresEvents {
    async fn gather(&mut self) {
        let Some(first) = self.rx.recv().await else {
            self.stopped = true;
            return;
        };
        let mut batch = Batch::new();
        let mut next = Some(first);
        while let Some(item) = next.take() {
            match item {
                Item::Message(row, token) => batch.push((row, token)),
                Item::Stop => {
                    self.stopped = true;
                    break;
                }
            }
            if batch.len() < self.batch_max {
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
        let Some(client) = &self.client else {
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

impl Events for PostgresEvents {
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

    #[test]
    fn only_plain_table_names_reach_the_statement() {
        for good in ["samples", "plant.heptgon_samples", "_x1"] {
            assert!(table_name_ok(good), "{good}");
        }
        for bad in [
            "",
            "1x",
            "Samples",
            "a.b.c",
            "x; drop table y",
            "\"x\"",
            "a.",
            "x y",
        ] {
            assert!(!table_name_ok(bad), "{bad}");
        }
    }

    #[test]
    fn only_data_errors_drop_a_row() {
        assert!(refuses_data(Some(&SqlState::NOT_NULL_VIOLATION)));
        assert!(refuses_data(Some(&SqlState::NUMERIC_VALUE_OUT_OF_RANGE)));
        for keeps in [
            SqlState::UNDEFINED_TABLE,
            SqlState::INSUFFICIENT_PRIVILEGE,
            SqlState::INVALID_PASSWORD,
            SqlState::DISK_FULL,
        ] {
            assert!(!refuses_data(Some(&keeps)), "{}", keeps.code());
        }
        assert!(!refuses_data(None));
    }
}
