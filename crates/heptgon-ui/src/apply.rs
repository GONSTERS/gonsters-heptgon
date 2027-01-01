//! Check and apply a config (FR-U05, FR-U09, ADR-0031): check, refuse, write, reload, and put the
//! old text back if the reload does not work.
//!
//! Nothing here logs a text, a part of it or a reason of the daemon.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use heptgon_api::{ConfigCheck, DiagnosticReport, ReloadResult, valid_secret_name};
use heptgon_config::model::{HttpCredentials, OpcUaAuth, SnmpSecurity};
use heptgon_config::{Config, ConfigError, MAX_CONFIG_BYTES, allows_scripts, secret_references};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::Semaphore;
use tokio::task;
use tokio::time::{Instant, sleep, timeout};

use crate::daemon::{Answer, DaemonClient, DaemonError};
use crate::store::{Store, StoreError, Version};

/// For the page that shows the file, which does not wait longer for a daemon that hangs.
const COMPARE_LIMIT: Duration = Duration::from_secs(5);
/// How long another reload is waited for.
pub(crate) const BUSY_WAIT: Duration = Duration::from_secs(30);

/// Why a check or an apply was not done.
pub(crate) enum Refused {
    NotManaged,
    Changed,
    TooLarge,
    /// The file on disk cannot be read; the reason is a word for the page.
    Unreadable(&'static str),
    /// The secret references of the file on disk cannot be known.
    FileUnparsable,
    NewSecretReference(Vec<String>),
    /// The text turns on `node.allow_scripts`, which only an administrator does, in the file.
    ScriptsAdmin,
    /// Why a proposal cannot be applied or rejected.
    Proposal(&'static str),
    /// What the check says against the text.
    Invalid(Box<ConfigCheck>),
    Daemon(DaemonError),
    Internal(String),
    /// The reload did not work.
    Reload {
        reason: String,
        diagnostics: Vec<DiagnosticReport>,
        /// The old text is in the file again.
        restored: bool,
        /// And the daemon runs it.
        reloaded: bool,
        /// The daemon failed while it changed things, so what runs is not certain.
        restart_needed: bool,
    },
    /// The daemon read another text than the one written here.
    NotApplied {
        /// The old text is in the file again. If not, the file was changed by somebody else.
        restored: bool,
        result: Box<ReloadResult>,
    },
}

impl Refused {
    /// The `code` of the answer and the result in the audit trail.
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::NotManaged => "not_managed",
            Self::Changed => "changed",
            Self::TooLarge => "too_large",
            Self::Unreadable(_) => "file_unreadable",
            Self::FileUnparsable => "file_unparsable",
            Self::NewSecretReference(_) => "new_secret_reference",
            Self::ScriptsAdmin => "scripts_admin",
            Self::Proposal(code) => code,
            Self::Invalid(_) => "invalid",
            Self::Daemon(DaemonError::Unreachable) => "daemon_unreachable",
            Self::Daemon(DaemonError::Refused) => "daemon_refused",
            Self::Daemon(DaemonError::Invalid) => "daemon_invalid",
            Self::Internal(_) => "internal",
            Self::Reload { restored: true, .. } => "reload_failed",
            Self::Reload { .. } => "restore_failed",
            Self::NotApplied { .. } => "not_applied",
        }
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::Proposal("no_proposal") => StatusCode::NOT_FOUND,
            Self::NotManaged
            | Self::Changed
            | Self::Proposal(_)
            | Self::Unreadable(_)
            | Self::NotApplied { .. } => StatusCode::CONFLICT,
            Self::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Daemon(_) => StatusCode::BAD_GATEWAY,
            Self::Internal(_)
            | Self::Reload {
                restored: false, ..
            } => StatusCode::INTERNAL_SERVER_ERROR,
            _ => StatusCode::UNPROCESSABLE_ENTITY,
        };
        let mut body = json!({ "code": self.code() });
        match self {
            Self::Unreadable(reason) => body["reason"] = json!(reason),
            Self::NewSecretReference(references) => body["references"] = json!(references),
            Self::Invalid(check) => body["check"] = json!(check),
            Self::Internal(cause) => tracing::error!("request failed: {cause}"),
            Self::Reload {
                reason,
                diagnostics,
                restored,
                reloaded,
                restart_needed,
            } => {
                body["restart_needed"] = json!(restart_needed);
                body["reason"] = json!(reason);
                body["diagnostics"] = json!(diagnostics);
                body["restored"] = json!(restored);
                body["reloaded"] = json!(reloaded);
            }
            Self::NotApplied { restored, result } => {
                body["restored"] = json!(restored);
                body["result"] = json!(result);
            }
            _ => {}
        }
        (status, Json(body)).into_response()
    }
}

impl From<StoreError> for Refused {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Changed => Self::Changed,
            StoreError::NotManaged => Self::NotManaged,
            StoreError::TooLarge => Self::TooLarge,
            StoreError::Io(e) => Self::Internal(e.to_string()),
        }
    }
}

/// The store blocks on files.
pub(crate) async fn blocking<T: Send + 'static>(
    store: &Arc<Store>,
    work: impl FnOnce(&Store) -> T + Send + 'static,
) -> Result<T, Refused> {
    let store = Arc::clone(store);
    let done = task::spawn_blocking(move || work(&store)).await;
    done.map_err(|e| Refused::Internal(e.to_string()))
}

/// Why `current` failed, as a word for the page.
fn reason(error: &StoreError) -> &'static str {
    use std::io::ErrorKind;
    match error {
        StoreError::TooLarge => "too_large",
        StoreError::Io(e) => match e.kind() {
            ErrorKind::NotFound => "missing",
            ErrorKind::InvalidData => "not_utf8",
            ErrorKind::InvalidInput | ErrorKind::IsADirectory => "not_regular",
            _ => "io",
        },
        StoreError::Changed | StoreError::NotManaged => "io",
    }
}

/// The text on disk and its SHA-256.
pub(crate) async fn current(store: &Arc<Store>) -> Result<(String, String), Refused> {
    let read = blocking(store, Store::current).await?;
    read.map_err(|e| Refused::Unreadable(reason(&e)))
}

/// The answer of the daemon's secret store.
#[derive(Deserialize)]
struct Stored {
    dir: String,
    names: Vec<String>,
}

/// Those of `new` that are not `${file:<dir>/<name>}` of a secret in the store, compared as text:
/// no other spelling of the same path counts.
async fn not_stored(daemon: &DaemonClient, mut new: Vec<String>) -> Result<Vec<String>, Refused> {
    let answer = daemon.fresh("/v1/secrets").await.map_err(Refused::Daemon)?;
    let stored: Stored = (answer.status == StatusCode::OK)
        .then(|| serde_json::from_slice(&answer.body).ok())
        .flatten()
        .ok_or(Refused::Daemon(DaemonError::Invalid))?;
    let prefix = format!("${{file:{}/", stored.dir);
    new.retain(|reference| {
        let name = reference.strip_prefix(&prefix);
        let name = name.and_then(|rest| rest.strip_suffix('}'));
        !name.is_some_and(|name| {
            valid_secret_name(name) && stored.names.iter().any(|stored| stored == name)
        })
    });
    Ok(new)
}

/// What is wrong with a draft that cannot be read.
pub(crate) fn unreadable(error: ConfigError) -> ConfigCheck {
    let diagnostics = error.diagnostics.into_iter().map(|d| DiagnosticReport {
        path: d.path,
        line: d.line,
        column: d.column,
        message: d.message,
    });
    ConfigCheck {
        diagnostics: diagnostics.collect(),
        ..ConfigCheck::default()
    }
}

/// The references that a test of the connection `id` of `draft` would send to a server that no
/// connection of `disk` has them for: its `mqtt`, `opcua`, `http`, `sparkplug`, `plugin` and `snmp` settings are the only ones of
/// a connection that hold a secret, and a test uses no sink.
fn moved(disk: &str, draft: &str, id: &str) -> Result<Vec<String>, ConfigError> {
    let draft = Config::parse(draft)?;
    let Some(tested) = draft.connections.iter().find(|c| c.id.as_str() == id) else {
        return Ok(Vec::new());
    };
    // A file that is no valid config has no connection to keep a reference for.
    let disk = Config::parse(disk).map_or_else(|_| Vec::new(), |c| c.connections);
    let mut moved = Vec::new();
    if let Some(tested) = &tested.mqtt {
        // The topics come from the points.
        let kept = disk.iter().filter_map(|c| c.mqtt.clone()).any(|mut kept| {
            kept.topics.clone_from(&tested.topics);
            kept == *tested
        });
        if !kept {
            moved.extend(&tested.password);
        }
    }
    if let Some(tested) = &tested.opcua
        && let OpcUaAuth::User { password, .. } = &tested.auth
        && !disk.iter().any(|c| c.opcua.as_ref() == Some(tested))
    {
        moved.push(password);
    }
    if let Some(tested) = &tested.http
        && let Some(auth) = &tested.auth
        && !disk.iter().any(|c| c.http.as_ref() == Some(tested))
    {
        moved.push(match auth {
            HttpCredentials::Bearer(token) => token,
            HttpCredentials::Basic { password, .. } => password,
        });
    }
    if let Some(tested) = &tested.sparkplug
        && !disk.iter().any(|c| c.sparkplug.as_ref() == Some(tested))
    {
        moved.extend(&tested.password);
    }
    if let Some(tested) = &tested.plugin
        && !disk.iter().any(|c| c.plugin.as_ref() == Some(tested))
    {
        moved.extend(tested.secrets.values());
    }
    if let Some(tested) = &tested.snmp
        && !disk.iter().any(|c| c.snmp.as_ref() == Some(tested))
    {
        match &tested.security {
            SnmpSecurity::V2c { community } => moved.push(community),
            SnmpSecurity::V3 {
                auth_password,
                priv_password,
                ..
            } => {
                moved.push(auth_password);
                moved.extend(priv_password);
            }
        }
    }
    Ok(moved.into_iter().map(|r| format!("{r:?}")).collect())
}

/// A test sends a secret at once and leaves no version behind, so a reference that the file holds
/// stays with the server it has it for. One of the secret store that the file does not use may go
/// anywhere: it was stored to be tried out.
async fn stays(
    daemon: &DaemonClient,
    disk: String,
    text: &str,
    connection: &str,
) -> Result<(), Refused> {
    let (draft, id) = (text.to_owned(), connection.to_owned());
    let found = task::spawn_blocking(move || {
        let used = secret_references(&disk).unwrap_or_default();
        let found = moved(&disk, &draft, &id).map_err(|e| {
            // Not known what would be sent where, so no reference of it may be kept one.
            let all = secret_references(&draft).map(|r| r.into_iter().collect::<Vec<_>>());
            (all.unwrap_or_default(), Box::new(unreadable(e)))
        });
        (found, used)
    });
    let (found, used) = found.await.map_err(|e| Refused::Internal(e.to_string()))?;
    let (held, unread) = match found {
        Ok(moved) => (moved, None),
        Err((all, check)) => (all, Some(check)),
    };
    if held.is_empty() {
        return Ok(());
    }
    let mut new = not_stored(daemon, held.clone()).await?;
    new.extend(
        held.into_iter()
            .filter(|r| used.contains(r) && !new.contains(r))
            .collect::<Vec<_>>(),
    );
    match unread {
        _ if new.is_empty() => Ok(()),
        Some(check) => Err(Refused::Invalid(check)),
        None => Err(Refused::NewSecretReference(new)),
    }
}

static PARSING: Semaphore = Semaphore::const_new(2);

/// What stands between a draft and the daemon, which reads the secrets that a draft names and
/// sends them where it says: it may name none that the file on disk does not, except those of the
/// secret store. `Some` is what is wrong with a draft that cannot be read.
async fn refused(
    daemon: &DaemonClient,
    disk: &str,
    text: &str,
) -> Result<Option<ConfigCheck>, Refused> {
    let (disk, draft) = (disk.to_owned(), text.to_owned());
    // Parsing a draft takes much memory: a few at a time.
    let turn = PARSING.acquire().await;
    let found = task::spawn_blocking(move || {
        let _turn = turn;
        // A file that says nothing that can be read allows no scripts.
        let turned_on =
            allows_scripts(&draft).unwrap_or(false) && !allows_scripts(&disk).unwrap_or(false);
        (
            secret_references(&disk),
            secret_references(&draft),
            turned_on,
        )
    });
    let (disk, draft, turned_on) = found.await.map_err(|e| Refused::Internal(e.to_string()))?;
    // The draft first: a broken file then has its lines told when it is compared with itself.
    let draft = match draft {
        Ok(draft) => draft,
        // Not sent; the lines are told from here.
        Err(e) => return Ok(Some(unreadable(e))),
    };
    let disk = disk.map_err(|_| Refused::FileUnparsable)?;
    if turned_on {
        return Err(Refused::ScriptsAdmin);
    }
    let new: Vec<String> = draft.difference(&disk).cloned().collect();
    if !new.is_empty() {
        let new = not_stored(daemon, new).await?;
        if !new.is_empty() {
            return Err(Refused::NewSecretReference(new));
        }
    }
    Ok(None)
}

static WAITING: Semaphore = Semaphore::const_new(2);

/// A check by the daemon of a text that may reach it.
async fn checked(daemon: &DaemonClient, disk: &str, text: &str) -> Result<ConfigCheck, Refused> {
    if let Some(unreadable) = refused(daemon, disk, text).await? {
        return Ok(unreadable);
    }
    // The daemon checks one at a time: more waiting would only take its other turns.
    let _waiting = WAITING.acquire().await;
    let body = Bytes::from(text.to_owned());
    let answer = daemon.post("/v1/config/check", "text/yaml", body).await;
    let answer = answer.map_err(Refused::Daemon)?;
    (answer.status == StatusCode::OK)
        .then(|| serde_json::from_slice(&answer.body).ok())
        .flatten()
        .ok_or(Refused::Daemon(DaemonError::Invalid))
}

fn within_limit(text: &str) -> Result<(), Refused> {
    let fits = text.len() as u64 <= MAX_CONFIG_BYTES;
    fits.then_some(()).ok_or(Refused::TooLarge)
}

/// What a reload of `text` would do.
pub(crate) async fn check(
    store: &Arc<Store>,
    daemon: &DaemonClient,
    text: &str,
) -> Result<ConfigCheck, Refused> {
    within_limit(text)?;
    let (disk, _) = current(store).await?;
    checked(daemon, &disk, text).await
}

#[derive(Serialize)]
struct DraftCall<'a> {
    yaml: &'a str,
    connection: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    points: Option<&'a [String]>,
}

/// A test read (with `points`) or a browse of one connection of `text`: what the daemon answers.
pub(crate) async fn draft(
    store: &Arc<Store>,
    daemon: &DaemonClient,
    path: &'static str,
    text: &str,
    connection: &str,
    points: Option<&[String]>,
) -> Result<Answer, Refused> {
    within_limit(text)?;
    let (disk, _) = current(store).await?;
    if let Some(unreadable) = refused(daemon, &disk, text).await? {
        return Err(Refused::Invalid(Box::new(unreadable)));
    }
    stays(daemon, disk, text, connection).await?;
    let body = DraftCall {
        yaml: text,
        connection,
        points,
    };
    let body = serde_json::to_vec(&body).map_err(|e| Refused::Internal(e.to_string()))?;
    let answer = daemon.post_draft(path, Bytes::from(body)).await;
    answer.map_err(Refused::Daemon)
}

/// How the file relates to the config that the daemon runs.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Running {
    /// `same`, `differs` or `unknown`.
    pub(crate) state: &'static str,
    /// What a reload of the file would do, if it differs.
    pub(crate) check: Option<ConfigCheck>,
}

/// A check of the file on disk against what runs: anything it lists is a difference.
pub(crate) async fn running(daemon: &DaemonClient, text: &str) -> Running {
    let (state, check) = match checked(daemon, text, text).await {
        Ok(check)
            if check.diagnostics.is_empty()
                && check.refused.is_none()
                && check.added.is_empty()
                && check.removed.is_empty()
                && check.restarted.is_empty() =>
        {
            ("same", None)
        }
        Ok(check) => ("differs", Some(check)),
        Err(_) => ("unknown", None),
    };
    Running { state, check }
}

/// The answer of `GET /api/config/file`.
#[derive(Debug, Serialize)]
pub(crate) struct ConfigFile {
    text: Option<String>,
    sha256: Option<String>,
    managed: bool,
    writable: bool,
    reason: Option<&'static str>,
    running: Running,
}

pub(crate) async fn file(store: &Arc<Store>, daemon: &DaemonClient) -> Result<ConfigFile, Refused> {
    let (managed, empty, read) =
        blocking(store, |s| (s.is_managed(), s.is_empty(), s.current())).await?;
    let (text, sha256, unreadable, running) = match read {
        Ok((text, sha)) => {
            let running = timeout(COMPARE_LIMIT, running(daemon, &text)).await;
            let running = running.unwrap_or(Running {
                state: "unknown",
                check: None,
            });
            (Some(text), Some(sha), None, running)
        }
        Err(e) => {
            let unknown = Running {
                state: "unknown",
                check: None,
            };
            (None, None, Some(reason(&e)), unknown)
        }
    };
    let reason = if empty { Some("empty") } else { unreadable };
    let reason = reason.or((!managed).then_some("not_managed"));
    Ok(ConfigFile {
        text,
        sha256,
        managed,
        writable: reason.is_none(),
        reason,
        running,
    })
}

/// The answer of an apply that worked.
#[derive(Debug, Serialize)]
pub(crate) struct Applied {
    version: Version,
    /// `None` when the file was written and waits for a restart.
    result: Option<ReloadResult>,
    /// The file is written; the daemon takes it when an administrator restarts it.
    restart_needed: bool,
}

/// What the daemon answers to a reload that it does not do.
#[derive(Deserialize)]
struct Failed {
    #[serde(default)]
    error: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    diagnostics: Vec<DiagnosticReport>,
}

/// A reload that did not work.
struct NotReloaded {
    reason: String,
    diagnostics: Vec<DiagnosticReport>,
    /// A 5xx: the daemon failed while it did it, and did not say that it undid all of it.
    half_done: bool,
}

async fn reload(daemon: &DaemonClient) -> Result<ReloadResult, NotReloaded> {
    let not = |reason: String| NotReloaded {
        reason,
        diagnostics: Vec::new(),
        half_done: false,
    };
    let invalid = || not(DaemonError::Invalid.to_string());
    let until = Instant::now() + BUSY_WAIT;
    loop {
        let answer = daemon
            .post("/v1/reload", "application/json", Bytes::new())
            .await
            .map_err(|e| not(e.to_string()))?;
        if answer.status == StatusCode::OK {
            return serde_json::from_slice(&answer.body).map_err(|_| invalid());
        }
        let failed: Failed = serde_json::from_slice(&answer.body).map_err(|_| invalid())?;
        if failed.code != "reload_busy" || Instant::now() >= until {
            return Err(NotReloaded {
                reason: failed.error,
                diagnostics: failed.diagnostics,
                half_done: answer.status.is_server_error() && failed.code != "reload_undone",
            });
        }
        sleep(Duration::from_secs(1)).await;
    }
}

/// Whether the daemon read the text with `sha`.
fn read_it(result: &ReloadResult, sha: &str) -> bool {
    result.config_sha256_after.as_deref() == Some(sha)
}

/// Writes `old` again, only over the text written here, so that an edit by hand since then stays.
async fn put_back(
    store: &Arc<Store>,
    written: String,
    old: String,
    user: String,
) -> Result<Version, Refused> {
    let restored = blocking(store, move |s| {
        s.write(&written, &old, &user, "restored after a failed reload")
    })
    .await?;
    Ok(restored?)
}

/// Replaces the config of `base` with `text` and has the daemon read it. If that does not work,
/// the old text is put back.
pub(crate) async fn apply(
    store: &Arc<Store>,
    daemon: &DaemonClient,
    base: String,
    text: String,
    user: String,
    note: String,
) -> Result<Applied, Refused> {
    within_limit(&text)?;
    if !blocking(store, Store::is_managed).await? {
        return Err(Refused::NotManaged);
    }
    let (old, sha) = current(store).await?;
    if sha != base {
        return Err(Refused::Changed);
    }
    let check = checked(daemon, &old, &text).await?;
    let restart_needed = check.refused.is_some() && check.restart_only;
    if !check.diagnostics.is_empty() || check.refused.is_some() && !restart_needed {
        return Err(Refused::Invalid(Box::new(check)));
    }
    let author = user.clone();
    let written = blocking(store, move |s| s.write(&base, &text, &author, &note));
    let version = written.await??;
    // The daemon refuses to reload it, and this service may not restart it.
    if restart_needed {
        return Ok(Applied {
            version,
            result: None,
            restart_needed,
        });
    }
    let failed = match reload(daemon).await {
        Ok(result) if read_it(&result, &version.sha256) => {
            return Ok(Applied {
                version,
                result: Some(result),
                restart_needed: false,
            });
        }
        // Edited by hand just before, or the daemon has another config file. Not reloaded again:
        // what it read is not ours to replace.
        Ok(result) => {
            let restored = put_back(store, version.sha256, old, user).await.is_ok();
            return Err(Refused::NotApplied {
                restored,
                result: Box::new(result),
            });
        }
        Err(failed) => failed,
    };
    let restored = put_back(store, version.sha256, old, user).await;
    let reloaded = match &restored {
        // Also after a half-done reload: it brings the daemon as near to the file as it can.
        Ok(old) => {
            let again = reload(daemon).await;
            !failed.half_done && again.is_ok_and(|r| read_it(&r, &old.sha256))
        }
        Err(e) => {
            tracing::error!(
                code = e.code(),
                "the old config could not be put back; both texts are in the versions"
            );
            false
        }
    };
    Err(Refused::Reload {
        reason: failed.reason,
        diagnostics: failed.diagnostics,
        restored: restored.is_ok(),
        reloaded,
        restart_needed: failed.half_done,
    })
}
