//! SQL polling of PostgreSQL (FR-C08), run as a plugin so that the database driver stays out of
//! the daemon (ADR-0042).
//!
//! One connection has one fixed query that returns at most one row. A point address is a column
//! name. The query is never built from data.
//!
//! Read only (FR-M07), in layers: the query must start with `select` or `with`, it is prepared
//! (so the server accepts one statement only), it runs in a `READ ONLY` transaction, and a
//! superuser is refused. The operator must still give the user nothing but `SELECT`.

use std::collections::BTreeMap;
use std::pin::pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use heptgon_connector_sdk::{Capabilities, Connector, ConnectorError, PointSpec, Reading};
use heptgon_core::quality::QualityReason;
use heptgon_core::time::UtcTime;
use heptgon_core::value::{DataType, Value};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject as _;
use tokio::sync::Mutex;
use tokio_postgres::config::SslMode;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::{FromSql, Type};
use tokio_postgres::{Client, Config, IsolationLevel, NoTls, Row, Statement};
use tokio_postgres_rustls::MakeRustlsConnect;
use tokio_stream::StreamExt as _;

/// The server ends a longer query. Below the daemon's deadline for a plugin call.
const STATEMENT_TIMEOUT_MS: u32 = 8000;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// A longer text, byte or JSON value is not published: a plugin message holds 1 MiB.
const MAX_CELL: usize = 64 * 1024;
/// Texts, bytes and JSON of one reply together: well below the message limit of the protocol.
const MAX_REPLY: usize = 512 * 1024;
/// A larger row, as text, is not fetched: it would be held in memory whole.
const MAX_ROW: usize = 1 << 20;

/// How to reach the server and what to ask it.
#[derive(Clone)]
pub struct SqlOptions {
    /// Host name, address, or the directory of a Unix socket.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Database name.
    pub database: String,
    /// A user with `SELECT` only.
    pub user: String,
    /// Its password.
    pub password: Option<String>,
    /// One `select` that returns at most one row.
    pub query: String,
    /// TLS with a verified certificate and host name.
    pub tls: bool,
    /// Extra CA certificate (PEM). Without it the system's CAs are used.
    pub ca_file: Option<String>,
}

impl std::fmt::Debug for SqlOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlOptions")
            .field("host", &self.host)
            .field("database", &self.database)
            .finish_non_exhaustive()
    }
}

fn config(why: impl Into<String>) -> ConnectorError {
    ConnectorError::Config(why.into())
}

impl SqlOptions {
    /// From the `settings` and `secrets` of a plugin connection.
    ///
    /// # Errors
    /// A missing, unknown or unusable setting.
    pub fn from_maps(
        settings: &BTreeMap<String, String>,
        secrets: &BTreeMap<String, String>,
    ) -> Result<Self, ConnectorError> {
        const KNOWN: [&str; 7] = [
            "host", "port", "database", "user", "query", "tls", "ca_file",
        ];
        if let Some(k) = settings.keys().find(|k| !KNOWN.contains(&k.as_str())) {
            return Err(config(format!("unknown setting '{k}'")));
        }
        if let Some(k) = secrets.keys().find(|k| *k != "password") {
            return Err(config(format!("unknown secret '{k}'")));
        }
        let need = |k: &str| {
            settings
                .get(k)
                .filter(|v| !v.is_empty())
                .cloned()
                .ok_or_else(|| config(format!("setting '{k}' is missing")))
        };
        let query = need("query")?;
        let first = query
            .trim_start()
            .split(|c: char| !c.is_ascii_alphabetic())
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if first != "select" && first != "with" {
            return Err(config("the query must start with 'select' or 'with'"));
        }
        let tls = match settings.get("tls").map(String::as_str) {
            None | Some("verify") => true,
            Some("off") => false,
            Some(_) => return Err(config("tls must be 'verify' or 'off'")),
        };
        let port = match settings.get("port") {
            None => 5432,
            Some(p) => p.parse().map_err(|_| config("port must be a number"))?,
        };
        Ok(Self {
            host: need("host")?,
            port,
            database: need("database")?,
            user: need("user")?,
            password: secrets.get("password").cloned(),
            query,
            tls,
            ca_file: settings.get("ca_file").cloned(),
        })
    }
}

/// The server's message can quote data, so only its code is passed on.
fn failed(what: &str, e: &tokio_postgres::Error) -> ConnectorError {
    match e.code() {
        Some(c) if *c == SqlState::QUERY_CANCELED => {
            ConnectorError::Timeout(format!("{what}: statement timeout"))
        }
        Some(c) => ConnectorError::Protocol(format!("{what}: SQLSTATE {}", c.code())),
        None => ConnectorError::Connect(format!("{what}: the server cannot be reached")),
    }
}

/// The text of `ca_file`, if it is a regular file of at most 1 MiB: a config check reads it, so
/// a device or a pipe must not block or fill the process.
fn ca_text(path: &std::path::Path) -> Option<Vec<u8>> {
    use std::io::Read as _;
    const MOST: u64 = 1 << 20;
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut text = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(MOST + 1).read_to_end(&mut text).ok()?;
    (text.len() as u64 <= MOST).then_some(text)
}

fn tls_connector(ca_file: Option<&str>) -> Result<MakeRustlsConnect, ConnectorError> {
    let mut roots = rustls::RootCertStore::empty();
    match ca_file {
        Some(path) => {
            let text = ca_text(path.as_ref()).ok_or_else(|| config("ca_file"))?;
            for cert in CertificateDer::pem_slice_iter(&text) {
                roots
                    .add(cert.map_err(|_| config("ca_file"))?)
                    .map_err(|_| config("ca_file"))?;
            }
        }
        None => {
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        }
    }
    // As the other TLS clients here (`rustls`, `ring`).
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|_| config("TLS"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(MakeRustlsConnect::new(client))
}

struct Session {
    client: Client,
    statement: Statement,
    /// The size of what `statement` would return, asked first.
    size: Statement,
}

/// The query for the text size of its largest row, of at most two. A query may end in a
/// semicolon or a comment.
fn size_query(query: &str) -> String {
    let query = query.trim_end().trim_end_matches(';');
    format!(
        "select max(octet_length(heptgon_row::text)) from \
         (select * from (\n{query}\n) as heptgon_query limit 2) as heptgon_row"
    )
}

/// Polls one query.
pub struct SqlConnector {
    options: SqlOptions,
    columns: Vec<String>,
    session: Mutex<Option<Session>>,
}

impl std::fmt::Debug for SqlConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlConnector")
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl SqlConnector {
    /// Keeps the settings; nothing is opened before `connect`.
    #[must_use]
    pub fn new(options: SqlOptions, points: &[PointSpec]) -> Self {
        Self {
            options,
            columns: points.iter().map(|p| p.address.clone()).collect(),
            session: Mutex::new(None),
        }
    }

    async fn open(&self) -> Result<Session, ConnectorError> {
        let o = &self.options;
        let mut c = Config::new();
        c.host(&o.host)
            .port(o.port)
            .dbname(&o.database)
            .user(&o.user)
            .application_name("heptgon")
            .connect_timeout(CONNECT_TIMEOUT)
            .options(format!(
                "-c default_transaction_read_only=on -c statement_timeout={STATEMENT_TIMEOUT_MS}"
            ));
        if let Some(p) = &o.password {
            c.password(p);
        }
        // The connection task ends when the client is dropped or the link fails.
        let client = if o.tls {
            c.ssl_mode(SslMode::Require);
            let (client, connection) = c
                .connect(tls_connector(o.ca_file.as_deref())?)
                .await
                .map_err(|e| failed("connect", &e))?;
            tokio::spawn(connection);
            client
        } else {
            c.ssl_mode(SslMode::Disable);
            let (client, connection) = c.connect(NoTls).await.map_err(|e| failed("connect", &e))?;
            tokio::spawn(connection);
            client
        };
        let superuser: String = client
            .query_one("select current_setting('is_superuser')", &[])
            .await
            .map_err(|e| failed("connect", &e))?
            .try_get(0)
            .map_err(|e| failed("connect", &e))?;
        if superuser != "off" {
            return Err(config(
                "a superuser is refused: use a user with SELECT only",
            ));
        }
        let statement = client
            .prepare(&o.query)
            .await
            .map_err(|e| failed("query", &e))?;
        if !statement.params().is_empty() {
            return Err(config("the query must not have parameters"));
        }
        if let Some(missing) = self
            .columns
            .iter()
            .find(|c| !statement.columns().iter().any(|col| col.name() == *c))
        {
            return Err(config(format!("the query has no column '{missing}'")));
        }
        let size = client
            .prepare(&size_query(&o.query))
            .await
            .map_err(|e| failed("query", &e))?;
        Ok(Session {
            client,
            statement,
            size,
        })
    }
}

/// The only row of the result, if there is one.
async fn one_row(session: &mut Session) -> Result<Option<Row>, ConnectorError> {
    let query = |e: tokio_postgres::Error| failed("query", &e);
    let tx = session
        .client
        .build_transaction()
        .read_only(true)
        // The row that is fetched is the one that was measured.
        .isolation_level(IsolationLevel::RepeatableRead)
        .start()
        .await
        .map_err(query)?;
    let size: Option<i32> = tx
        .query_one(&session.size, &[])
        .await
        .and_then(|r| r.try_get(0))
        .map_err(query)?;
    if size.is_some_and(|bytes| usize::try_from(bytes).is_ok_and(|b| b > MAX_ROW)) {
        tx.rollback().await.map_err(query)?;
        return Err(ConnectorError::Protocol(
            "the row of the query is larger than 1 MiB".into(),
        ));
    }
    let row = {
        let none: [i32; 0] = [];
        let mut rows = pin!(
            tx.query_raw(&session.statement, none)
                .await
                .map_err(query)?
        );
        let first = rows.next().await.transpose().map_err(query)?;
        // Not asked again after the end: the stream would report a closed connection.
        if first.is_some() && rows.next().await.transpose().map_err(query)?.is_some() {
            return Err(ConnectorError::Protocol(
                "the query returned more than one row".into(),
            ));
        }
        first
    };
    // Nothing to keep; a failed or dropped transaction is rolled back too.
    tx.rollback().await.map_err(query)?;
    Ok(row)
}

fn get<'a, T: FromSql<'a>>(row: &'a Row, column: usize) -> Result<Option<T>, QualityReason> {
    row.try_get::<_, Option<T>>(column)
        .map_err(|_| QualityReason::TypeMismatch)
}

fn finite(v: f64) -> Result<(), QualityReason> {
    if v.is_finite() {
        Ok(())
    } else {
        Err(QualityReason::NonFinite)
    }
}

fn short(len: usize) -> Result<(), QualityReason> {
    if len <= MAX_CELL {
        Ok(())
    } else {
        Err(QualityReason::TypeMismatch)
    }
}

fn since_epoch(t: SystemTime) -> Option<UtcTime> {
    let nanos = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i128::try_from(d.as_nanos()).ok()?,
        Err(e) => -i128::try_from(e.duration().as_nanos()).ok()?,
    };
    UtcTime::from_unix_nanos(nanos).ok()
}

fn cell(row: &Row, column: usize) -> Result<Value, QualityReason> {
    let ty = row
        .columns()
        .get(column)
        .ok_or(QualityReason::ConfigError)?
        .type_();
    let value = match *ty {
        Type::BOOL => get::<bool>(row, column)?.map(Value::Bool),
        Type::INT2 => get::<i16>(row, column)?.map(|v| Value::I64(v.into())),
        Type::INT4 => get::<i32>(row, column)?.map(|v| Value::I64(v.into())),
        Type::INT8 => get::<i64>(row, column)?.map(Value::I64),
        Type::FLOAT4 => match get::<f32>(row, column)? {
            Some(v) => {
                finite(v.into())?;
                Some(Value::F32(v))
            }
            None => None,
        },
        Type::FLOAT8 => match get::<f64>(row, column)? {
            Some(v) => {
                finite(v)?;
                Some(Value::F64(v))
            }
            None => None,
        },
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME => {
            match get::<String>(row, column)? {
                Some(v) => {
                    short(v.len())?;
                    Some(Value::String(v))
                }
                None => None,
            }
        }
        Type::BYTEA => match get::<Vec<u8>>(row, column)? {
            Some(v) => {
                short(v.len())?;
                Some(Value::Bytes(v))
            }
            None => None,
        },
        Type::TIMESTAMPTZ => match get::<SystemTime>(row, column)? {
            Some(v) => Some(Value::DateTime(
                since_epoch(v).ok_or(QualityReason::TypeMismatch)?,
            )),
            None => None,
        },
        Type::JSON | Type::JSONB => match get::<serde_json::Value>(row, column)? {
            Some(v) => {
                short(v.to_string().len())?;
                Some(Value::Json(v))
            }
            None => None,
        },
        _ => return Err(QualityReason::TypeMismatch),
    };
    // A NULL.
    value.ok_or(QualityReason::SourceReported)
}

fn reading(row: Option<&Row>, point: &PointSpec) -> Reading {
    let Some(row) = row else {
        return Reading::bad(QualityReason::SourceReported);
    };
    let Some(column) = row.columns().iter().position(|c| c.name() == point.address) else {
        return Reading::bad(QualityReason::ConfigError);
    };
    match cell(row, column).and_then(|v| {
        v.coerce(&point.data_type)
            .map_err(|_| QualityReason::TypeMismatch)
    }) {
        Ok(v) => Reading::good(v, None),
        Err(reason) => Reading::bad(reason),
    }
}

/// The cells that would take the reply over [`MAX_REPLY`] are bad, not the whole read.
fn within_budget(mut readings: Vec<Reading>) -> Vec<Reading> {
    let mut used = 0usize;
    for r in &mut readings {
        let size = match &r.value {
            Some(Value::String(text)) => text.len(),
            Some(Value::Bytes(bytes)) => bytes.len(),
            Some(Value::Json(json)) => json.to_string().len(),
            _ => continue,
        };
        if used + size > MAX_REPLY {
            *r = Reading::bad(QualityReason::TypeMismatch);
        } else {
            used += size;
        }
    }
    readings
}

impl Connector for SqlConnector {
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
                DataType::Bytes,
                DataType::DateTime,
                DataType::Json,
            ],
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        self.disconnect().await;
        let session = self.open().await?;
        *self.session.get_mut() = Some(session);
        Ok(())
    }

    async fn disconnect(&mut self) {
        *self.session.get_mut() = None;
    }

    async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
        let mut session = self.session.lock().await;
        let session = session
            .as_mut()
            .ok_or_else(|| ConnectorError::Connect("not connected".into()))?;
        let row = one_row(session).await?;
        let readings = points.iter().map(|p| reading(row.as_ref(), p)).collect();
        Ok(within_budget(readings))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn a_reply_of_many_large_cells_stays_within_the_message() {
        let cell = || Reading::good(Value::String("x".repeat(MAX_CELL)), None);
        let cells = within_budget((0..20).map(|_| cell()).collect());
        let good = cells.iter().filter(|r| r.value.is_some()).count();
        assert_eq!(good, MAX_REPLY / MAX_CELL);
    }

    fn settings(extra: &[(&str, &str)]) -> BTreeMap<String, String> {
        [
            ("host", "db"),
            ("database", "plant"),
            ("user", "reader"),
            ("query", "select 1 as a"),
        ]
        .iter()
        .chain(extra)
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
    }

    #[test]
    fn only_a_select_is_accepted_and_tls_is_on_unless_it_is_turned_off() {
        let none = BTreeMap::new();
        let o = SqlOptions::from_maps(&settings(&[]), &none).unwrap();
        assert!(o.tls);
        assert_eq!(o.port, 5432);
        assert!(
            !SqlOptions::from_maps(&settings(&[("tls", "off")]), &none)
                .unwrap()
                .tls
        );
        for ok in [
            "  SELECT 1",
            "with x as (select 1) select * from x",
            "select\n1",
        ] {
            SqlOptions::from_maps(&settings(&[("query", ok)]), &none).unwrap();
        }
        for bad in [
            "delete from t",
            "copy t to program 'x'",
            "-- c\nselect 1",
            "selecting",
            "",
        ] {
            assert!(
                SqlOptions::from_maps(&settings(&[("query", bad)]), &none).is_err(),
                "{bad}"
            );
        }
        for (k, v) in [("tls", "no"), ("port", "x"), ("passwrod", "y")] {
            assert!(
                SqlOptions::from_maps(&settings(&[(k, v)]), &none).is_err(),
                "{k}"
            );
        }
    }

    #[test]
    fn the_password_is_not_shown() {
        let secrets = [("password".to_owned(), "hunter2".to_owned())].into();
        let o = SqlOptions::from_maps(&settings(&[]), &secrets).unwrap();
        assert!(!format!("{o:?}").contains("hunter2"));
    }
}
