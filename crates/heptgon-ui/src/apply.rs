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
use heptgon_api::{ConfigCheck, DiagnosticReport, ReloadResult};
use heptgon_config::{MAX_CONFIG_BYTES, secret_references};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::task;
use tokio::time::{sleep, timeout};

use crate::daemon::{DaemonClient, DaemonError};
use crate::store::{Store, StoreError, Version};

/// For the page that shows the file, which does not wait longer for a daemon that hangs.
const COMPARE_LIMIT: Duration = Duration::from_secs(5);
/// Seconds that another reload is waited for.
const BUSY_TRIES: u32 = 30;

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
        /// And the daemon has read it.
        reloaded: bool,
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
            Self::Invalid(_) => "invalid",
            Self::Daemon(DaemonError::Unreachable) => "daemon_unreachable",
            Self::Daemon(DaemonError::Refused) => "daemon_refused",
            Self::Daemon(DaemonError::Invalid) => "daemon_invalid",
            Self::Internal(_) => "internal",
            Self::Reload { restored: true, .. } => "reload_failed",
            Self::Reload { .. } => "restore_failed",
        }
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::NotManaged | Self::Changed | Self::Unreadable(_) => StatusCode::CONFLICT,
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
            } => {
                body["reason"] = json!(reason);
                body["diagnostics"] = json!(diagnostics);
                body["restored"] = json!(restored);
                body["reloaded"] = json!(reloaded);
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
async fn current(store: &Arc<Store>) -> Result<(String, String), Refused> {
    let read = blocking(store, Store::current).await?;
    read.map_err(|e| Refused::Unreadable(reason(&e)))
}

/// The only way a text reaches the daemon. A check there reads the secrets that the text names, and
/// a reload would send them where the text says, so it may name none that the file on disk does not.
async fn checked(daemon: &DaemonClient, disk: &str, text: &str) -> Result<ConfigCheck, Refused> {
    let (disk, draft) = (disk.to_owned(), text.to_owned());
    let found = task::spawn_blocking(move || (secret_references(&disk), secret_references(&draft)));
    let (disk, draft) = found.await.map_err(|e| Refused::Internal(e.to_string()))?;
    let disk = disk.map_err(|_| Refused::FileUnparsable)?;
    let draft = match draft {
        Ok(draft) => draft,
        // Not sent; the lines are told from here.
        Err(e) => {
            let diagnostics = e.diagnostics.into_iter().map(|d| DiagnosticReport {
                path: d.path,
                line: d.line,
                column: d.column,
                message: d.message,
            });
            return Ok(ConfigCheck {
                diagnostics: diagnostics.collect(),
                ..ConfigCheck::default()
            });
        }
    };
    let new: Vec<String> = draft.difference(&disk).cloned().collect();
    if !new.is_empty() {
        return Err(Refused::NewSecretReference(new));
    }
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
    let (managed, read) = blocking(store, |s| (s.is_managed(), s.current())).await?;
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
    let reason = unreadable.or((!managed).then_some("not_managed"));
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
    result: ReloadResult,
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

/// The reason and the diagnostics of a reload that did not work.
async fn reload(daemon: &DaemonClient) -> Result<ReloadResult, (String, Vec<DiagnosticReport>)> {
    let invalid = || (DaemonError::Invalid.to_string(), Vec::new());
    let mut tries = 0;
    loop {
        let answer = daemon
            .post("/v1/reload", "application/json", Bytes::new())
            .await
            .map_err(|e| (e.to_string(), Vec::new()))?;
        if answer.status == StatusCode::OK {
            return serde_json::from_slice(&answer.body).map_err(|_| invalid());
        }
        let failed: Failed = serde_json::from_slice(&answer.body).map_err(|_| invalid())?;
        if failed.code != "reload_busy" || tries == BUSY_TRIES {
            return Err((failed.error, failed.diagnostics));
        }
        tries += 1;
        sleep(Duration::from_secs(1)).await;
    }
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
    if !check.diagnostics.is_empty() || check.refused.is_some() {
        return Err(Refused::Invalid(Box::new(check)));
    }
    let author = user.clone();
    let written = blocking(store, move |s| s.write(&base, &text, &author, &note));
    let version = written.await??;
    let (reason, diagnostics) = match reload(daemon).await {
        Ok(result) => return Ok(Applied { version, result }),
        Err(failed) => failed,
    };
    // Only over the text written here, so that an edit by hand since then stays.
    let restored = blocking(store, move |s| {
        s.write(
            &version.sha256,
            &old,
            &user,
            "restored after a failed reload",
        )
    })
    .await
    .and_then(|written| written.map_err(Refused::from));
    let reloaded = match &restored {
        Ok(_) => reload(daemon).await.is_ok(),
        Err(e) => {
            tracing::error!(
                code = e.code(),
                "the old config could not be put back; both texts are in the versions"
            );
            false
        }
    };
    Err(Refused::Reload {
        reason,
        diagnostics,
        restored: restored.is_ok(),
        reloaded,
    })
}
