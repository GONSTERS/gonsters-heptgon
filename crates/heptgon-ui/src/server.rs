//! The web server: sign-in, sessions and browser protection (ADR-0032), and what signed-in browsers
//! may read from the daemon (ADR-0029). Also the routes that change its config (ADR-0031).

use std::collections::BTreeMap;
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{
    ConnectInfo, DefaultBodyLimit, FromRequest, FromRequestParts, MatchedPath, Path, Query,
    Request, State,
};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, delete, get, post, put};
use axum::serve::Listener;
use axum::{Extension, Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use heptgon_api::{
    DiagnosticReport, EventPage, EventRecord, EventsQuery, ValuesQuery, valid_secret_name,
};
use heptgon_config::script::{Fault, MAX_STEPS};
use heptgon_config::{ConfigError, EditError, Item, MAX_CONFIG_BYTES};
use heptgon_core::epoch::{Epoch, EpochError};
use heptgon_core::names::Segment;
use heptgon_core::time::UtcTime;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{OwnedRwLockReadGuard, RwLock, Semaphore, watch};
use tokio::task::{self, JoinSet};
use tokio::time::{Instant, timeout};
use tokio_rustls::TlsAcceptor;

use crate::agents::{self, Agent, AgentError, AgentStore, Scope};
use crate::apply::{self, Refused};
use crate::assets;
use crate::daemon::{Answer, DaemonClient, DaemonError};
use crate::first_run::{self, FirstRun};
use crate::fleet::{Fleet, View as FleetView};
use crate::limiter::{self, Attempt, Limiter};
use crate::mcp;
use crate::oidc::{self, Oidc};
use crate::proposals::{self, Proposal, ProposalStore, State as ProposalState};
use crate::sessions::{Proof, Sessions};
use crate::settings::Settings;
use crate::sso::{self, LdapSettings, SsoError};
use crate::store::{Store, StoreError, Version};
use crate::stream::WriteLimit;
use crate::update::{Checker, Update};
use crate::users::{Role, UNKNOWN, User, UserError, UserStore};

const MAX_BODY: usize = 16 * 1024;
/// A config as a JSON string: at most 6 bytes for one (`\u0000`), and the rest of the body.
const MAX_CONFIG_BODY: usize = 6 * MAX_CONFIG_BYTES as usize + MAX_BODY;
/// Longest note of a version, in bytes.
const MAX_NOTE: usize = 500;
/// Longer than any name that `user add` takes.
const MAX_USER: usize = 64;
/// A secret of 4096 bytes as a JSON string, and the rest of the body; the daemon's limit.
const MAX_SECRET_BODY: usize = 32 * 1024;
const MAX_HEAD: usize = 32 * 1024;
/// So that it takes many addresses to shut everybody else out.
const MAX_CONNECTIONS: usize = 1024;
const MAX_CONNECTIONS_PER_CLIENT: usize = 64;
const HANDSHAKE_LIMIT: Duration = Duration::from_secs(10);
/// For the headers of a request, and again for its body.
const READ_LIMIT: Duration = Duration::from_secs(30);
const FINISH_LIMIT: Duration = Duration::from_secs(5);
/// Each password check takes about 19 MiB and a CPU for a moment.
const MAX_PASSWORD_CHECKS: usize = 2;
/// Sign-ins that ask the directory at a time, and the longest that one may take.
const MAX_DIRECTORY_CHECKS: usize = 4;
const DIRECTORY_LIMIT: Duration = Duration::from_secs(15);
const PASSWORD_QUEUE_LIMIT: Duration = Duration::from_secs(5);
/// Drafts and CSV texts worked on at once: one may take tens of MiB.
const MAX_TEXT_JOBS: usize = 2;
const TEXT_QUEUE_LIMIT: Duration = Duration::from_secs(5);
/// Audit entries kept in memory.
const MAX_AUDIT: usize = 500;
/// Of these, the ones of one actor with one result other than `ok`.
const MAX_AUDIT_SAME: usize = 100;
/// Longest search text for the values, in bytes.
const MAX_SEARCH: usize = 1024;

const HEALTH_PATH: &str = "/healthz";
/// Sent by the page only when a person used it in the last minute, not when it polls by itself.
const ACTIVE_HEADER: &str = "x-heptgon-active";

/// On every answer. No `Strict-Transport-Security`: it would make the browser's warning about a
/// self-signed certificate impossible to pass.
const SECURITY_HEADERS: [(HeaderName, HeaderValue); 3] = [
    (
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; \
             object-src 'none'",
        ),
    ),
    (
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    ),
    (
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    ),
];

/// A route under `/api`.
pub struct Route {
    /// HTTP method.
    pub method: &'static str,
    /// Path.
    pub path: &'static str,
    /// The router refuses requests without a session.
    pub session: bool,
    handler: fn() -> MethodRouter<AppState>,
}

/// Every route under `/api`. The router is built from this list, so a route is protected unless
/// it says otherwise here.
pub const ROUTES: &[Route] = &[
    Route {
        method: "POST",
        path: "/api/login",
        session: false,
        handler: || post(login),
    },
    Route {
        method: "GET",
        path: "/api/oidc",
        session: false,
        handler: || get(oidc_enabled),
    },
    Route {
        method: "GET",
        path: "/api/oidc/start",
        session: false,
        handler: || get(oidc_start),
    },
    Route {
        method: "GET",
        path: oidc::CALLBACK_PATH,
        session: false,
        handler: || get(oidc_callback),
    },
    Route {
        method: "POST",
        path: "/api/logout",
        session: true,
        handler: || post(logout),
    },
    Route {
        method: "GET",
        path: "/api/session",
        session: true,
        handler: || get(session),
    },
    Route {
        method: "GET",
        path: "/api/catalogue",
        session: true,
        handler: || get(catalogue),
    },
    Route {
        method: "GET",
        path: "/api/status",
        session: true,
        handler: || get(status),
    },
    Route {
        method: "GET",
        path: "/api/fleet",
        session: true,
        handler: || get(fleet),
    },
    Route {
        method: "GET",
        path: "/api/update",
        session: true,
        handler: || get(update),
    },
    Route {
        method: "GET",
        path: "/api/connections/{id}/values",
        session: true,
        handler: || get(values),
    },
    Route {
        method: "POST",
        path: "/api/connections/{id}/identity",
        session: true,
        handler: || post(identity),
    },
    Route {
        method: "GET",
        path: "/api/events",
        session: true,
        handler: || get(events),
    },
    Route {
        method: "GET",
        path: "/api/alarms",
        session: true,
        handler: || get(alarms),
    },
    Route {
        method: "GET",
        path: "/api/config",
        session: true,
        handler: || get(config),
    },
    Route {
        method: "GET",
        path: "/api/audit",
        session: true,
        handler: || get(audit_page),
    },
    Route {
        method: "GET",
        path: "/api/config/file",
        session: true,
        handler: || get(config_file),
    },
    Route {
        method: "POST",
        path: "/api/config/check",
        session: true,
        handler: || post(config_check).layer(DefaultBodyLimit::max(MAX_CONFIG_BODY)),
    },
    Route {
        method: "POST",
        path: "/api/config/apply",
        session: true,
        handler: || post(config_apply).layer(DefaultBodyLimit::max(MAX_CONFIG_BODY)),
    },
    Route {
        method: "POST",
        path: "/api/first-run",
        session: true,
        handler: || post(first_config).layer(DefaultBodyLimit::max(MAX_CONFIG_BODY)),
    },
    Route {
        method: "GET",
        path: "/api/config/schema",
        session: true,
        handler: || get(config_schema),
    },
    Route {
        method: "POST",
        path: "/api/config/items",
        session: true,
        handler: || post(config_items).layer(DefaultBodyLimit::max(MAX_CONFIG_BODY)),
    },
    Route {
        method: "POST",
        path: "/api/config/change",
        session: true,
        handler: || post(config_change).layer(DefaultBodyLimit::max(MAX_CONFIG_BODY)),
    },
    Route {
        method: "POST",
        path: "/api/config/csv",
        session: true,
        handler: || post(config_csv).layer(DefaultBodyLimit::max(MAX_CONFIG_BODY)),
    },
    Route {
        method: "POST",
        path: "/api/config/script",
        session: true,
        handler: || post(config_script).layer(DefaultBodyLimit::max(MAX_CONFIG_BODY)),
    },
    Route {
        method: "POST",
        path: "/api/config/tia",
        session: true,
        handler: || post(config_tia).layer(DefaultBodyLimit::max(MAX_CONFIG_BODY)),
    },
    Route {
        method: "POST",
        path: "/api/config/test-read",
        session: true,
        handler: || post(config_test_read).layer(DefaultBodyLimit::max(MAX_CONFIG_BODY)),
    },
    Route {
        method: "POST",
        path: "/api/config/browse",
        session: true,
        handler: || post(config_browse).layer(DefaultBodyLimit::max(MAX_CONFIG_BODY)),
    },
    Route {
        method: "GET",
        path: "/api/secrets",
        session: true,
        handler: || get(secrets),
    },
    Route {
        method: "PUT",
        path: "/api/secrets/{name}",
        session: true,
        handler: || put(secret_set).layer(DefaultBodyLimit::max(MAX_SECRET_BODY)),
    },
    Route {
        method: "GET",
        path: "/api/config/versions",
        session: true,
        handler: || get(config_versions),
    },
    Route {
        method: "GET",
        path: "/api/config/versions/{id}",
        session: true,
        handler: || get(config_version),
    },
    Route {
        method: "GET",
        path: "/api/users",
        session: true,
        handler: || get(user_list),
    },
    Route {
        method: "POST",
        path: "/api/users",
        session: true,
        handler: || post(user_add),
    },
    Route {
        method: "PUT",
        path: "/api/users/{name}",
        session: true,
        handler: || put(user_change),
    },
    Route {
        method: "DELETE",
        path: "/api/users/{name}",
        session: true,
        handler: || delete(user_remove),
    },
    Route {
        method: "POST",
        path: "/api/password",
        session: true,
        handler: || post(own_password),
    },
    Route {
        method: "GET",
        path: "/api/agents",
        session: true,
        handler: || get(agent_list),
    },
    Route {
        method: "POST",
        path: "/api/agents",
        session: true,
        handler: || post(agent_create),
    },
    Route {
        method: "DELETE",
        path: "/api/agents/{name}",
        session: true,
        handler: || delete(agent_revoke),
    },
    Route {
        method: "GET",
        path: "/api/proposals",
        session: true,
        handler: || get(proposal_list),
    },
    Route {
        method: "GET",
        path: "/api/proposals/{id}",
        session: true,
        handler: || get(proposal_detail),
    },
    Route {
        method: "POST",
        path: "/api/proposals/{id}/apply",
        session: true,
        handler: || post(proposal_apply),
    },
    Route {
        method: "POST",
        path: "/api/proposals/{id}/reject",
        session: true,
        handler: || post(proposal_reject),
    },
];

/// What the handlers share.
#[derive(Clone)]
pub struct AppState(Arc<Shared>);

struct Shared {
    hosts: Vec<String>,
    tls: bool,
    users: UserStore,
    ldap: Option<LdapSettings>,
    oidc: Option<Oidc>,
    agents: AgentStore,
    proposals: Arc<ProposalStore>,
    mcp: bool,
    updates: Checker,
    fleet: Fleet,
    sessions: Mutex<Sessions>,
    limiter: Mutex<Limiter>,
    password_checks: Arc<Semaphore>,
    /// Apart from those: a directory that does not answer must not hold up local sign-ins.
    directory_checks: Arc<Semaphore>,
    text_jobs: Arc<Semaphore>,
    /// One agent check at a time: the other turns stay free for people.
    agent_jobs: Semaphore,
    daemon: DaemonClient,
    store: Arc<Store>,
    /// Held while an apply runs.
    applying: Arc<tokio::sync::Mutex<()>>,
    /// Read while a task of an agent runs.
    agent_tasks: Arc<RwLock<()>>,
    /// Held while a test read or browse of a draft runs, so that it takes one call to the daemon.
    drafting: Arc<tokio::sync::Mutex<()>>,
    /// New at each start, like the ids of the audit entries.
    epoch: Epoch,
    audit: Mutex<VecDeque<EventRecord>>,
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An error answer: `{"code": "..."}`.
#[derive(Debug, Clone, Copy)]
enum Failure {
    SignedOut,
    BadCredentials,
    DirectoryUnavailable,
    TooManyAttempts(Duration),
    BadOrigin,
    Forbidden,
    UnknownHost,
    Busy,
    NotFound,
    Internal,
    BadRequest(StatusCode),
    TooLarge,
    Daemon(DaemonError),
    TlsRequired,
    NotActive,
    ApplyBusy,
    AgentExists,
    TooManyAgents,
    /// As the daemon's answer to a second draft test.
    DraftBusy,
    UserExists,
    UserName,
    PasswordLength,
    LastEngineer,
    /// The own account is not removed or changed here: it would lock the person out.
    OwnAccount,
    /// Local accounts are made and changed by local accounts only: one that a directory account
    /// made would outlive the directory access of its maker.
    LocalOnly,
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let (status, code) = match self {
            Self::SignedOut => (StatusCode::UNAUTHORIZED, "signed_out"),
            Self::BadCredentials => (StatusCode::UNAUTHORIZED, "bad_credentials"),
            Self::DirectoryUnavailable => {
                (StatusCode::SERVICE_UNAVAILABLE, "directory_unavailable")
            }
            Self::TooManyAttempts(_) => (StatusCode::TOO_MANY_REQUESTS, "too_many_attempts"),
            Self::BadOrigin => (StatusCode::FORBIDDEN, "bad_origin"),
            Self::Forbidden => (StatusCode::FORBIDDEN, "forbidden"),
            Self::UnknownHost => (StatusCode::MISDIRECTED_REQUEST, "unknown_host"),
            Self::Busy => (StatusCode::SERVICE_UNAVAILABLE, "busy"),
            Self::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            Self::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
            Self::BadRequest(status) => (status, "bad_request"),
            Self::TooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "too_large"),
            Self::TlsRequired => (StatusCode::FORBIDDEN, "tls_required"),
            Self::NotActive => (StatusCode::FORBIDDEN, "not_active"),
            Self::ApplyBusy => (StatusCode::CONFLICT, "apply_busy"),
            Self::AgentExists => (StatusCode::CONFLICT, "agent_exists"),
            Self::TooManyAgents => (StatusCode::CONFLICT, "too_many_agents"),
            Self::DraftBusy => (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
            Self::UserExists => (StatusCode::CONFLICT, "user_exists"),
            Self::UserName => (StatusCode::BAD_REQUEST, "user_name_invalid"),
            Self::PasswordLength => (StatusCode::BAD_REQUEST, "password_length"),
            Self::LastEngineer => (StatusCode::CONFLICT, "last_engineer"),
            Self::OwnAccount => (StatusCode::CONFLICT, "own_account"),
            Self::LocalOnly => (StatusCode::CONFLICT, "local_account_only"),
            // Never its 401 or 403: the page would take it for the end of its own session.
            Self::Daemon(error) => (
                StatusCode::BAD_GATEWAY,
                match error {
                    DaemonError::Unreachable => "daemon_unreachable",
                    DaemonError::Refused => "daemon_refused",
                    DaemonError::Invalid => "daemon_invalid",
                },
            ),
        };
        let mut response = (status, Json(serde_json::json!({ "code": code }))).into_response();
        if let Self::TooManyAttempts(wait) = self {
            let seconds = wait.as_millis().div_ceil(1000) as u64;
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, seconds.into());
        }
        response
    }
}

/// Logs the cause, which the answer does not tell.
fn internal(cause: impl std::fmt::Display) -> Failure {
    tracing::error!("request failed: {cause}");
    Failure::Internal
}

/// The value of a header that is there exactly once.
pub(crate) fn single(headers: &HeaderMap, name: HeaderName) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

/// The host of `host[:port]`, an IPv6 address with its brackets.
fn host_name(authority: &str) -> Option<&str> {
    let end = if authority.starts_with('[') {
        authority.find(']')? + 1
    } else {
        authority.find(':').unwrap_or(authority.len())
    };
    let (name, port) = authority.split_at(end);
    let valid = match port.strip_prefix(':') {
        Some(digits) => digits.bytes().all(|b| b.is_ascii_digit()),
        None => port.is_empty(),
    };
    valid.then_some(name)
}

impl AppState {
    /// The state of a server that nobody has signed in to yet.
    ///
    /// # Errors
    /// The operating system has no random source.
    pub fn new(settings: &Settings, users: UserStore) -> Result<Self, EpochError> {
        Ok(Self(Arc::new(Shared {
            hosts: settings.hosts.clone(),
            tls: settings.tls.is_some(),
            updates: Checker::new(settings.update_url.clone()),
            fleet: Fleet::new(settings.fleet.clone()),
            users,
            ldap: settings.ldap.clone(),
            oidc: settings.oidc.clone().map(Oidc::new),
            agents: AgentStore::new(&settings.state_dir),
            proposals: Arc::new(ProposalStore::new(&settings.state_dir)),
            mcp: settings.mcp_enabled,
            sessions: Mutex::default(),
            limiter: Mutex::default(),
            password_checks: Arc::new(Semaphore::new(MAX_PASSWORD_CHECKS)),
            directory_checks: Arc::new(Semaphore::new(MAX_DIRECTORY_CHECKS)),
            text_jobs: Arc::new(Semaphore::new(MAX_TEXT_JOBS)),
            agent_jobs: Semaphore::new(1),
            daemon: DaemonClient::new(settings.api, settings.token_file.clone()),
            store: Arc::new(Store::new(
                settings.config_file.clone(),
                &settings.state_dir,
            )),
            applying: Arc::default(),
            agent_tasks: Arc::default(),
            drafting: Arc::default(),
            epoch: Epoch::generate()?,
            audit: Mutex::default(),
        })))
    }

    pub(crate) fn tls(&self) -> bool {
        self.0.tls
    }

    pub(crate) fn users(&self) -> &UserStore {
        &self.0.users
    }

    pub(crate) fn agents(&self) -> &AgentStore {
        &self.0.agents
    }

    pub(crate) fn daemon(&self) -> &DaemonClient {
        &self.0.daemon
    }

    pub(crate) fn store(&self) -> &Arc<Store> {
        &self.0.store
    }

    /// Runs `work` off the async threads, as one of the few texts that are worked on at a time.
    /// `None` if there was no turn in time or `work` did not end.
    pub(crate) fn agent_turn(&self) -> &Semaphore {
        &self.0.agent_jobs
    }

    pub(crate) async fn in_a_turn<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        let turn = Arc::clone(&self.0.text_jobs).acquire_owned();
        let turn = timeout(TEXT_QUEUE_LIMIT, turn).await.ok()?.ok()?;
        let done = task::spawn_blocking(move || {
            let _turn = turn;
            work()
        });
        done.await.ok()
    }

    /// The proposals block on their file.
    pub(crate) async fn on_proposals<T: Send + 'static>(
        &self,
        work: impl FnOnce(&ProposalStore) -> T + Send + 'static,
    ) -> Option<T> {
        let store = Arc::clone(&self.0.proposals);
        task::spawn_blocking(move || work(&store)).await.ok()
    }

    /// Reads the status of other gateways from the broker, if `fleet:` names one.
    pub async fn watch_fleet(&self) {
        self.0.fleet.run().await;
    }

    /// Logs a config file that differs from what the daemon runs, as after a death between
    /// writing the file and the reload. A daemon that does not answer is only logged.
    pub async fn report_running(&self) {
        let Ok(Ok((text, _))) = apply::blocking(&self.0.store, Store::current).await else {
            tracing::warn!("the config file of the daemon cannot be read");
            return;
        };
        let running = apply::running(&self.0.daemon, &text).await;
        match running.check {
            Some(check) => tracing::warn!(
                added = ?check.added,
                removed = ?check.removed,
                restarted = ?check.restarted,
                refused = check.refused.is_some(),
                problems = check.diagnostics.len(),
                "the config file differs from the running one"
            ),
            None if running.state == "unknown" => {
                tracing::warn!("cannot compare the config file with the running one");
            }
            None => {}
        }
    }

    /// Waits for an apply, and for what agents have started, for the shutdown.
    pub async fn settle(&self) {
        let _ = self.0.applying.lock().await;
        let _ = self.0.agent_tasks.write().await;
    }

    /// To be held by a task of an agent for as long as it runs: [`AppState::settle`] waits.
    pub(crate) async fn agent_task(&self) -> OwnedRwLockReadGuard<()> {
        Arc::clone(&self.0.agent_tasks).read_owned().await
    }

    /// Records one event for the audit trail: in the log in the form of the daemon's, and in
    /// memory for `GET /api/audit`. There the action is the `kind`, the actor the `target`, the
    /// result the `state`, and the client's address the `code`.
    pub(crate) fn audit(&self, actor: &str, action: &str, result: &str, peer: SocketAddr) {
        let address = peer.ip().to_canonical();
        tracing::info!(
            target: "audit",
            actor = %actor,
            action = %action,
            result = %result,
            address = %address,
            "audit"
        );
        let mut entries = lock(&self.0.audit);
        let id = entries.back().map_or(1, |last| last.id + 1);
        // Refusals cost nothing to cause: many of one kind push out only each other.
        let same = |e: &EventRecord| e.target == actor && e.state.as_deref() == Some(result);
        if result != "ok" && entries.iter().filter(|e| same(e)).count() >= MAX_AUDIT_SAME {
            if let Some(oldest) = entries.iter().position(same) {
                entries.remove(oldest);
            }
        } else if entries.len() == MAX_AUDIT {
            entries.pop_front();
        }
        entries.push_back(EventRecord {
            id,
            ts: UtcTime::now().to_rfc3339_millis(),
            kind: action.to_owned(),
            target: actor.to_owned(),
            state: Some(result.to_owned()),
            code: Some(address.to_string()),
        });
    }

    /// Answers with what the daemon says. None of its headers are passed on.
    async fn forward(&self, path_and_query: &str) -> Result<Response, Failure> {
        let answer = self.0.daemon.get(path_and_query).await;
        let answer = answer.map_err(Failure::Daemon)?;
        let json = [(header::CONTENT_TYPE, "application/json")];
        Ok((answer.status, json, answer.body).into_response())
    }

    /// Against DNS rebinding and requests from other sites.
    fn check_sender(&self, request: &Request) -> Result<(), Failure> {
        let host = single(request.headers(), header::HOST);
        let known = host
            .and_then(host_name)
            .is_some_and(|name| self.0.hosts.iter().any(|h| h.eq_ignore_ascii_case(name)));
        // A health check may use any address.
        if !known && request.uri().path() != HEALTH_PATH {
            return Err(Failure::UnknownHost);
        }
        // Agents send no `Origin`, and `/mcp` takes a token, never the cookie. A browser does
        // send one, and then it has to be this server, whatever the method.
        let agent = request.uri().path() == mcp::PATH;
        let read = matches!(*request.method(), Method::GET | Method::HEAD);
        if agent && !request.headers().contains_key(header::ORIGIN) || !agent && read {
            return Ok(());
        }
        let origin = single(request.headers(), header::ORIGIN).and_then(|o| o.split_once("://"));
        match origin {
            Some(("https", authority)) if Some(authority) == host => Ok(()),
            Some(("http", authority)) if !self.0.tls && Some(authority) == host => Ok(()),
            _ => Err(Failure::BadOrigin),
        }
    }

    fn cookie_name(&self) -> &'static str {
        // Browsers accept the prefix only from this host itself, over TLS and with `Path=/`.
        if self.0.tls {
            "__Host-heptgon_session"
        } else {
            "heptgon_session"
        }
    }

    fn set_cookie(&self, id: &str, more: &str) -> [(HeaderName, String); 1] {
        let name = self.cookie_name();
        let secure = if self.0.tls { "; Secure" } else { "" };
        [(
            header::SET_COOKIE,
            format!("{name}={id}; HttpOnly; SameSite=Strict; Path=/{secure}{more}"),
        )]
    }

    fn oidc_cookie_name(&self) -> &'static str {
        if self.0.tls {
            "__Host-heptgon_oidc"
        } else {
            "heptgon_oidc"
        }
    }

    /// Ties a sign-in to the browser that started it. `Lax`, because it comes back from the
    /// provider's site.
    fn oidc_cookie(&self, value: &str, seconds: u64) -> String {
        let name = self.oidc_cookie_name();
        let secure = if self.0.tls { "; Secure" } else { "" };
        format!("{name}={value}; HttpOnly; SameSite=Lax; Path=/; Max-Age={seconds}{secure}")
    }

    /// The session id that was sent. Several different ones count as none.
    fn session_id<'a>(&self, headers: &'a HeaderMap) -> Option<&'a [u8]> {
        // As bytes: another service on this host may set cookies that are not ASCII.
        let mut ids = headers
            .get_all(header::COOKIE)
            .iter()
            .flat_map(|value| value.as_bytes().split(|b| *b == b';'))
            .filter_map(|pair| {
                let (name, id) = pair.split_at(pair.iter().position(|b| *b == b'=')?);
                (name.trim_ascii() == self.cookie_name().as_bytes()).then(|| id[1..].trim_ascii())
            });
        let id = ids.next()?;
        ids.all(|other| other == id).then_some(id)
    }

    fn signed_in(&self, headers: &HeaderMap) -> Result<SignedIn, Failure> {
        let id = self.session_id(headers).ok_or(Failure::SignedOut)?;
        let now = Instant::now();
        let session = lock(&self.0.sessions).find(id, now);
        let session = session.ok_or(Failure::SignedOut)?;
        let mut instance = None;
        let role = match &session.proof {
            Proof::Directory(role) => *role,
            Proof::Local(hash) => {
                // While the file cannot be read, nobody is let in, and the session waits.
                let user = self.0.users.get(&session.user).map_err(internal)?;
                let Some(user) = user.filter(|user| user.hash == *hash) else {
                    lock(&self.0.sessions).end(id);
                    return Err(Failure::SignedOut);
                };
                instance = Some(user.instance());
                user.role
            }
        };
        if single(headers, HeaderName::from_static(ACTIVE_HEADER)) == Some("1") {
            lock(&self.0.sessions).touch(id, now);
        }
        Ok(SignedIn {
            user: session.user,
            role,
            instance,
        })
    }
}

/// Who sent the request. Only for routes with [`Route::session`].
#[derive(Debug, Clone, Serialize)]
pub struct SignedIn {
    /// User name.
    pub user: String,
    /// The role at the time of the request.
    pub role: Role,
    /// Of a local account, as its password was at this request.
    #[serde(skip)]
    instance: Option<String>,
}

impl FromRequestParts<AppState> for SignedIn {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _: &AppState) -> Result<Self, Response> {
        // Put there by `require_session`.
        let found = parts.extensions.get().cloned();
        found.ok_or_else(|| internal("the route does not ask for a session").into_response())
    }
}

async fn require_session(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    match state.signed_in(request.headers()) {
        Ok(signed_in) => {
            request.extensions_mut().insert(signed_in);
            next.run(request).await
        }
        Err(failure) => failure.into_response(),
    }
}

/// Whether the route that the router chose is in [`ROUTES`]. Another one would have no session
/// check, so it stays shut.
fn listed(request: &Request) -> bool {
    let method = match *request.method() {
        Method::HEAD => "GET",
        ref method => method.as_str(),
    };
    let path = request.extensions().get().map(MatchedPath::as_str);
    ROUTES
        .iter()
        .any(|route| route.method == method && Some(route.path) == path)
}

/// The outermost layer: refuses foreign requests, and adds the headers to every answer.
async fn protect(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let api = path == "/api" || path.starts_with("/api/");
    let private = api || path == mcp::PATH;
    let listed = !api || listed(&request);
    let mut response = match state.check_sender(&request) {
        Ok(()) if listed => next.run(request).await,
        Ok(()) => Failure::NotFound.into_response(),
        Err(failure) => failure.into_response(),
    };
    // Except the empty 400 or 431 that hyper itself sends for a request it cannot parse.
    let headers = response.headers_mut();
    headers.extend(SECURITY_HEADERS);
    if private {
        let value = HeaderValue::from_static("no-store");
        headers.insert(header::CACHE_CONTROL, value);
    }
    response
}

/// A JSON body, with this server's limits and error answers.
struct Body<T>(T);

impl<T: serde::de::DeserializeOwned> FromRequest<AppState> for Body<T> {
    type Rejection = Failure;

    async fn from_request(request: Request, state: &AppState) -> Result<Self, Failure> {
        let read = timeout(READ_LIMIT, Json::from_request(request, state));
        match read.await {
            Ok(Ok(Json(body))) => Ok(Self(body)),
            Ok(Err(e)) => Err(match JsonRejection::status(&e) {
                StatusCode::PAYLOAD_TOO_LARGE => Failure::TooLarge,
                StatusCode::UNSUPPORTED_MEDIA_TYPE => {
                    Failure::BadRequest(StatusCode::UNSUPPORTED_MEDIA_TYPE)
                }
                _ => Failure::BadRequest(StatusCode::BAD_REQUEST),
            }),
            Err(_) => Err(Failure::BadRequest(StatusCode::BAD_REQUEST)),
        }
    }
}

#[derive(Deserialize)]
struct Login {
    user: String,
    password: String,
}

/// A counted login attempt. Dropped before the password was checked, it is taken back.
struct PendingLogin {
    state: AppState,
    attempt: Option<Attempt>,
}

impl PendingLogin {
    /// Checks the password, and counts and logs the result.
    fn check(mut self, user: &str, password: &str, peer: SocketAddr) -> Result<User, Failure> {
        let users = &self.state.0.users;
        let verified = users.verify(user, password).map_err(internal)?;
        let Some(verified) = verified else {
            // People type passwords into the name field, so only a real name is logged.
            let known = matches!(users.get(user), Ok(Some(_)));
            // It stays counted.
            self.attempt = None;
            self.state
                .audit(if known { user } else { UNKNOWN }, "login", "denied", peer);
            return Err(Failure::BadCredentials);
        };
        if let Some(attempt) = self.attempt.take() {
            lock(&self.state.0.limiter).succeeded(&attempt);
        }
        self.state.audit(user, "login", "ok", peer);
        Ok(verified)
    }
}

impl PendingLogin {
    /// As [`Self::check`], with the directory.
    async fn ask(
        mut self,
        ldap: &LdapSettings,
        typed: &str,
        account: &str,
        password: &str,
        peer: SocketAddr,
    ) -> Result<(String, Proof), Failure> {
        let answer = timeout(DIRECTORY_LIMIT, sso::sign_in(ldap, typed, password)).await;
        match answer.unwrap_or_else(|_| Err(SsoError::Unavailable("it takes too long".into()))) {
            Ok(role) => {
                if let Some(attempt) = self.attempt.take() {
                    lock(&self.state.0.limiter).succeeded(&attempt);
                }
                self.state.audit(account, "login", "ok", peer);
                Ok((account.to_owned(), Proof::Directory(role)))
            }
            Err(e @ (SsoError::Refused | SsoError::NoRole)) => {
                // It stays counted. Without the right password the text may be anything.
                self.attempt = None;
                let name = if e == SsoError::NoRole {
                    account
                } else {
                    UNKNOWN
                };
                self.state.audit(name, "login", "denied", peer);
                Err(Failure::BadCredentials)
            }
            Err(e) => {
                // Dropped with the attempt in place, so it is not counted.
                tracing::error!("sign-in: {e}");
                Err(Failure::DirectoryUnavailable)
            }
        }
    }
}

impl Drop for PendingLogin {
    fn drop(&mut self) {
        if let Some(attempt) = self.attempt.take() {
            lock(&self.state.0.limiter).take_back(&attempt);
        }
    }
}

/// This future is dropped when the client leaves.
async fn login(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Body(Login { user, password }): Body<Login>,
) -> Result<Response, Failure> {
    let shared = &state.0;
    // A name of the users file is never asked of the directory.
    let directory = match (&shared.ldap, sso::account_name(&user)) {
        (Some(ldap), Some(account)) if shared.users.get(&user).map_err(internal)?.is_none() => {
            Some((ldap.clone(), account))
        }
        _ => None,
    };
    // Spelled one way, so that changing the case does not start a new count.
    let counted = directory
        .as_ref()
        .map_or(user.as_str(), |(_, a)| a.as_str());
    let attempt = {
        let mut limiter = lock(&shared.limiter);
        let now = Instant::now();
        match directory {
            Some(_) => limiter.begin_directory(counted, peer.ip(), now),
            None => limiter.begin(counted, peer.ip(), now),
        }
        .map_err(Failure::TooManyAttempts)?
    };
    let pending = PendingLogin {
        state: state.clone(),
        attempt: Some(attempt),
    };
    let turns = if directory.is_some() {
        &shared.directory_checks
    } else {
        &shared.password_checks
    };
    let turn = Arc::clone(turns).acquire_owned();
    let Ok(Ok(turn)) = timeout(PASSWORD_QUEUE_LIMIT, turn).await else {
        return Err(Failure::Busy);
    };
    let name = user.clone();
    // Goes on when the client is gone, so the turn and the counting belong in here.
    let (user, proof) = if let Some((ldap, account)) = directory {
        let checked = task::spawn(async move {
            let _turn = turn;
            pending.ask(&ldap, &name, &account, &password, peer).await
        });
        checked.await.map_err(internal)??
    } else {
        let checked = task::spawn_blocking(move || {
            let _turn = turn;
            let verified = pending.check(&name, &password, peer)?;
            Ok::<_, Failure>((name, Proof::Local(verified.hash)))
        });
        checked.await.map_err(internal)??
    };
    // Only out here, so that a client that is gone leaves no session.
    let id = {
        let mut sessions = lock(&shared.sessions);
        if let Some(old) = state.session_id(&headers) {
            sessions.end(old);
        }
        let id = sessions.start(&user, proof, Instant::now());
        id.map_err(internal)?
    };
    Ok((StatusCode::NO_CONTENT, state.set_cookie(&id, "")).into_response())
}

#[derive(Serialize)]
struct OidcEnabled {
    enabled: bool,
}

async fn oidc_enabled(State(state): State<AppState>) -> Json<OidcEnabled> {
    Json(OidcEnabled {
        enabled: state.0.oidc.is_some(),
    })
}

/// A redirect with cookies.
fn go(location: &str, cookies: &[String]) -> Result<Response, Failure> {
    let mut answer = StatusCode::SEE_OTHER.into_response();
    let value = |text: &str| HeaderValue::from_str(text).map_err(internal);
    answer
        .headers_mut()
        .insert(header::LOCATION, value(location)?);
    for cookie in cookies {
        answer
            .headers_mut()
            .append(header::SET_COOKIE, value(cookie)?);
    }
    Ok(answer)
}

async fn oidc_start(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> Result<Response, Failure> {
    let provider = state.0.oidc.as_ref().ok_or(Failure::NotFound)?;
    match provider.start(peer.ip()).await {
        Ok((url, asked)) => {
            let seconds = oidc::PENDING_FOR.as_secs();
            go(&url, &[state.oidc_cookie(&asked, seconds)])
        }
        Err(e) => {
            tracing::error!("sign-in: {e}");
            go("/?sso=unavailable", &[])
        }
    }
}

#[derive(Deserialize)]
struct Callback {
    state: Option<String>,
    code: Option<String>,
}

async fn oidc_callback(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    query: Result<Query<Callback>, QueryRejection>,
) -> Result<Response, Failure> {
    let provider = state.0.oidc.as_ref().ok_or(Failure::NotFound)?;
    let done = state.oidc_cookie("", 0);
    let back = |why: &str| go(&format!("/?sso={why}"), std::slice::from_ref(&done));
    let Ok(Query(Callback {
        state: Some(brought),
        code: Some(code),
    })) = query
    else {
        return back("denied");
    };
    // The browser that comes back has to be the one that left, or a link could sign somebody
    // into an account of another person.
    let name = format!("{}=", state.oidc_cookie_name());
    let same = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .any(|pair| pair.trim().strip_prefix(&name) == Some(brought.as_str()));
    if !same {
        return back("denied");
    }
    let attempt = lock(&state.0.limiter)
        .begin("oidc:callback", peer.ip(), Instant::now())
        .map_err(Failure::TooManyAttempts)?;
    let turn = Arc::clone(&state.0.directory_checks).acquire_owned();
    let Ok(Ok(_turn)) = timeout(PASSWORD_QUEUE_LIMIT, turn).await else {
        lock(&state.0.limiter).take_back(&attempt);
        return Err(Failure::Busy);
    };
    match provider.finish(&brought, &code).await {
        Ok((user, role)) => {
            lock(&state.0.limiter).take_back(&attempt);
            let id = lock(&state.0.sessions)
                .start(&user, Proof::Directory(role), Instant::now())
                .map_err(internal)?;
            state.audit(&user, "login", "ok", peer);
            let [(_, session)] = state.set_cookie(&id, "");
            go("/", &[session, done.clone()])
        }
        Err(e @ (SsoError::Refused | SsoError::NoRole)) => {
            tracing::warn!("sign-in through the provider: {e}");
            state.audit(UNKNOWN, "login", "denied", peer);
            back("denied")
        }
        Err(e) => {
            tracing::error!("sign-in: {e}");
            back("unavailable")
        }
    }
}

async fn logout(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    signed_in: SignedIn,
    headers: HeaderMap,
) -> Response {
    if let Some(id) = state.session_id(&headers) {
        lock(&state.0.sessions).end(id);
    }
    state.audit(&signed_in.user, "logout", "ok", peer);
    let cookie = state.set_cookie("", "; Max-Age=0");
    (StatusCode::NO_CONTENT, cookie).into_response()
}

async fn session(signed_in: SignedIn) -> Json<SignedIn> {
    Json(signed_in)
}

async fn fleet(State(state): State<AppState>, _: SignedIn) -> Json<FleetView> {
    Json(state.0.fleet.view())
}

async fn update(State(state): State<AppState>, _: SignedIn) -> Json<Update> {
    Json(state.0.updates.get().await)
}

#[derive(Deserialize)]
struct CatalogueQuery {
    format: CatalogueFormat,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum CatalogueFormat {
    Csv,
    Asyncapi,
}

/// What the config file publishes: topics, types and units, for those who consume the data.
async fn catalogue(
    State(state): State<AppState>,
    _: SignedIn,
    query: Result<Query<CatalogueQuery>, QueryRejection>,
) -> Result<Response, Failure> {
    let format = known(query)?.format;
    let text = match apply::current(&state.0.store).await {
        Ok((text, _)) => text,
        Err(refused) => return Ok(refused.into_response()),
    };
    in_turn(&state, move || {
        let Ok(config) = heptgon_config::Config::parse(&text) else {
            return Ok(Err(Unusable::new(
                "file_unparsable",
                "the config file has problems",
            )));
        };
        let (name, text) = match format {
            CatalogueFormat::Csv => ("uns-catalogue.csv", heptgon_config::catalogue::csv(&config)),
            CatalogueFormat::Asyncapi => (
                "uns-asyncapi.json",
                heptgon_config::catalogue::asyncapi(&config),
            ),
        };
        Ok(Ok(serde_json::json!({ "name": name, "text": text })))
    })
    .await
}

async fn status(State(state): State<AppState>) -> Result<Response, Failure> {
    state.forward("/v1/status").await
}

async fn config(State(state): State<AppState>) -> Result<Response, Failure> {
    state.forward("/v1/config").await
}

/// The query, of which only the known parameters are left.
fn known<T>(query: Result<Query<T>, QueryRejection>) -> Result<T, Failure> {
    let bad = |_| Failure::BadRequest(StatusCode::BAD_REQUEST);
    query.map(|Query(known)| known).map_err(bad)
}

async fn values(
    State(state): State<AppState>,
    id: Result<Path<String>, PathRejection>,
    query: Result<Query<ValuesQuery>, QueryRejection>,
) -> Result<Response, Failure> {
    // The rule for ids in the config, which leaves nothing that has a meaning in a path.
    let id = id.ok().and_then(|Path(id)| Segment::new(&id).ok());
    let id = id.ok_or(Failure::NotFound)?;
    let path = values_path(id.as_str(), &known(query)?);
    let path = path.ok_or(Failure::BadRequest(StatusCode::BAD_REQUEST))?;
    state.forward(&path).await
}

/// The daemon's path for the values of connection `id`, which the caller has checked. `None`
/// if the search text is too long.
pub(crate) fn values_path(id: &str, query: &ValuesQuery) -> Option<String> {
    let ValuesQuery { q, offset, limit } = query;
    if q.len() > MAX_SEARCH {
        return None;
    }
    let q: String = q.bytes().map(|b| format!("%{b:02X}")).collect();
    Some(format!(
        "/v1/connections/{id}/values?offset={offset}&limit={limit}&q={q}"
    ))
}

/// Asks the device of a connection what it is. An Engineer only: it opens a connection to the
/// source, as a browse does.
async fn identity(
    State(state): State<AppState>,
    writer: Writer,
    id: Result<Path<String>, PathRejection>,
) -> Result<Response, Failure> {
    let id = id.ok().and_then(|Path(id)| Segment::new(&id).ok());
    let id = id.ok_or(Failure::NotFound)?;
    let action = format!("identity:{id}");
    let path = format!("/v1/connections/{id}/identity");
    // A task, so that it is audited also when the client leaves.
    let asking = tokio::spawn(async move {
        match state.0.daemon.browse(&path).await {
            Ok(answer) => Ok(passed_on(&state, &writer, &action, answer)),
            Err(error) => {
                state.audit(&writer.user, &action, "failed", writer.peer);
                Err(Failure::Daemon(error))
            }
        }
    });
    asking.await.map_err(internal)?
}

async fn alarms(State(state): State<AppState>) -> Result<Response, Failure> {
    state.forward("/v1/alarms").await
}

async fn events(
    State(state): State<AppState>,
    query: Result<Query<EventsQuery>, QueryRejection>,
) -> Result<Response, Failure> {
    let EventsQuery { after } = known(query)?;
    state.forward(&format!("/v1/events?after={after}")).await
}

async fn audit_page(
    State(state): State<AppState>,
    signed_in: SignedIn,
    query: Result<Query<EventsQuery>, QueryRejection>,
) -> Result<Json<EventPage>, Failure> {
    if signed_in.role != Role::Engineer {
        return Err(Failure::Forbidden);
    }
    let EventsQuery { after } = known(query)?;
    let entries = lock(&state.0.audit);
    Ok(Json(EventPage {
        epoch: state.0.epoch.to_string(),
        now: UtcTime::now().to_rfc3339_millis(),
        oldest: entries.front().map_or(0, |first| first.id),
        events: entries.iter().filter(|e| e.id > after).cloned().collect(),
    }))
}

/// Who may use the config routes: an Engineer, over TLS, at work right now. The `Origin` of a
/// `POST` is checked for every route. Refusals are audited.
struct Writer {
    user: String,
    peer: SocketAddr,
    instance: Option<String>,
}

impl FromRequestParts<AppState> for Writer {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let signed_in = SignedIn::from_request_parts(parts, state).await?;
        let ConnectInfo(peer) = ConnectInfo::from_request_parts(parts, state)
            .await
            .map_err(|_| internal("no client address").into_response())?;
        let path = parts.extensions.get().map_or("", MatchedPath::as_str);
        let action = match path {
            "/api/config/file" => "config-file",
            "/api/config/check" => "config-check",
            "/api/config/apply" => "config-apply",
            "/api/first-run" => "first-run",
            "/api/config/schema" => "config-schema",
            "/api/config/items" => "config-items",
            "/api/config/change" => "config-change",
            "/api/config/csv" => "config-csv",
            "/api/config/tia" => "config-tia",
            "/api/config/script" => "config-script",
            "/api/config/test-read" => "config-test-read",
            "/api/config/browse" => "config-browse",
            "/api/connections/{id}/identity" => "identity",
            "/api/secrets" => "secret-list",
            "/api/secrets/{name}" => "secret-set",
            "/api/users" if parts.method == Method::POST => "user-add",
            "/api/users" => "user-list",
            "/api/users/{name}" if parts.method == Method::DELETE => "user-remove",
            "/api/users/{name}" => "user-change",
            "/api/agents" if parts.method == Method::POST => "agent-create",
            "/api/agents" => "agent-list",
            "/api/agents/{name}" => "agent-revoke",
            "/api/proposals" => "proposal-list",
            "/api/proposals/{id}" => "proposal-show",
            "/api/proposals/{id}/apply" => "proposal-apply",
            "/api/proposals/{id}/reject" => "proposal-reject",
            _ => "config-versions",
        };
        let active = HeaderName::from_static(ACTIVE_HEADER);
        let refused = if signed_in.role != Role::Engineer {
            Failure::Forbidden
        } else if !state.0.tls {
            // The cookie of a session without TLS reaches every port of the host.
            Failure::TlsRequired
        } else if single(&parts.headers, active) != Some("1") {
            Failure::NotActive
        } else {
            return Ok(Self {
                instance: signed_in.instance,
                user: signed_in.user,
                peer,
            });
        };
        let result = match refused {
            Failure::Forbidden => "forbidden",
            Failure::TlsRequired => "tls_required",
            _ => "not_active",
        };
        state.audit(&signed_in.user, action, result, peer);
        Err(refused.into_response())
    }
}

/// The answer for what the users file refused.
fn refused_user(e: UserError) -> Failure {
    match e {
        UserError::Name | UserError::Reserved => Failure::UserName,
        UserError::TooShort | UserError::TooLong => Failure::PasswordLength,
        UserError::Exists(_) => Failure::UserExists,
        UserError::Unknown(_) => Failure::NotFound,
        UserError::LastEngineer => Failure::LastEngineer,
        UserError::WrongPassword => Failure::BadCredentials,
        e => internal(e),
    }
}

/// Changes the users file off the async threads, as one of the few password works at a time, and
/// audits the result. `name` is logged only if it is allowed as a name.
async fn on_users<T: Send + 'static>(
    state: &AppState,
    actor: &str,
    peer: SocketAddr,
    action: &str,
    work: impl FnOnce(&UserStore) -> Result<T, UserError> + Send + 'static,
) -> Result<T, Failure> {
    let turn = Arc::clone(&state.0.password_checks).acquire_owned();
    let Ok(Ok(turn)) = timeout(PASSWORD_QUEUE_LIMIT, turn).await else {
        return Err(Failure::Busy);
    };
    let users = state.0.users.clone();
    let done = task::spawn_blocking(move || {
        let _turn = turn;
        work(&users)
    });
    let outcome = done.await.map_err(internal)?.map_err(refused_user);
    let result = if outcome.is_ok() { "ok" } else { "failed" };
    state.audit(actor, action, result, peer);
    outcome
}

/// Refuses a directory or sign-in service account, and writes that down.
fn local_writer(state: &AppState, writer: &Writer, action: &str) -> Result<(), Failure> {
    if !crate::sso::is_external(&writer.user) {
        return Ok(());
    }
    state.audit(&writer.user, action, "forbidden", writer.peer);
    Err(Failure::LocalOnly)
}

/// The action with its target, as far as the target may be logged.
fn user_action(action: &str, name: &str) -> String {
    match crate::users::check_name(name) {
        Ok(()) => format!("{action} {name}"),
        Err(_) => action.to_owned(),
    }
}

#[derive(Serialize)]
struct ShownUser {
    user: String,
    role: Role,
}

async fn user_list(
    State(state): State<AppState>,
    writer: Writer,
) -> Result<Json<Vec<ShownUser>>, Failure> {
    let users = state.0.users.list().map_err(internal)?;
    state.audit(&writer.user, "user-list", "ok", writer.peer);
    let shown = users
        .into_iter()
        .map(|(user, role)| ShownUser { user, role });
    Ok(Json(shown.collect()))
}

#[derive(Deserialize)]
struct NewUser {
    user: String,
    role: Role,
    password: String,
}

async fn user_add(
    State(state): State<AppState>,
    writer: Writer,
    Body(NewUser {
        user,
        role,
        password,
    }): Body<NewUser>,
) -> Result<StatusCode, Failure> {
    let action = user_action("user-add", &user);
    local_writer(&state, &writer, &action)?;
    let work = move |users: &UserStore| users.add(&user, role, &password);
    on_users(&state, &writer.user, writer.peer, &action, work).await?;
    Ok(StatusCode::CREATED)
}

#[derive(Deserialize)]
struct UserChange {
    role: Option<Role>,
    password: Option<String>,
}

async fn user_change(
    State(state): State<AppState>,
    writer: Writer,
    name: Result<Path<String>, PathRejection>,
    Body(UserChange { role, password }): Body<UserChange>,
) -> Result<StatusCode, Failure> {
    let name = name.ok().map(|Path(name)| name).unwrap_or_default();
    // The own password is changed with the old one, and the own role by somebody else.
    if name == writer.user {
        return Err(Failure::OwnAccount);
    }
    let action = user_action("user-change", &name);
    local_writer(&state, &writer, &action)?;
    let work = move |users: &UserStore| users.update(&name, role, password.as_deref());
    on_users(&state, &writer.user, writer.peer, &action, work).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn user_remove(
    State(state): State<AppState>,
    writer: Writer,
    name: Result<Path<String>, PathRejection>,
) -> Result<StatusCode, Failure> {
    let name = name.ok().map(|Path(name)| name).unwrap_or_default();
    if name == writer.user {
        return Err(Failure::OwnAccount);
    }
    let action = user_action("user-remove", &name);
    let work = move |users: &UserStore| users.remove_but_keep_an_engineer(&name);
    on_users(&state, &writer.user, writer.peer, &action, work).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct OwnPassword {
    current: String,
    new: String,
}

/// Anyone signed in, over TLS and at work, with the current password. Wrong ones count as failed
/// sign-ins, so a session that was left open cannot be used to guess.
async fn own_password(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    signed_in: SignedIn,
    headers: HeaderMap,
    Body(OwnPassword { current, new }): Body<OwnPassword>,
) -> Result<StatusCode, Failure> {
    if !state.0.tls {
        return Err(Failure::TlsRequired);
    }
    if single(&headers, HeaderName::from_static(ACTIVE_HEADER)) != Some("1") {
        return Err(Failure::NotActive);
    }
    let name = signed_in.user;
    // The directory keeps that password.
    if sso::is_external(&name) {
        return Err(Failure::Forbidden);
    }
    let attempt = lock(&state.0.limiter)
        .begin(&name, peer.ip(), Instant::now())
        .map_err(Failure::TooManyAttempts)?;
    let user = name.clone();
    let work = move |users: &UserStore| users.change_password(&user, &current, &new);
    let changed = on_users(&state, &name, peer, "password-change", work).await;
    // A wrong password stays counted.
    if !matches!(changed, Err(Failure::BadCredentials)) {
        lock(&state.0.limiter).take_back(&attempt);
    }
    let hash = changed?;
    if let Some(id) = state.session_id(&headers) {
        lock(&state.0.sessions).rehash(id, &hash);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Audits what became of a check or an apply.
fn audited<T: Serialize>(
    state: &AppState,
    writer: &Writer,
    action: &str,
    outcome: Result<T, Refused>,
) -> Response {
    let result = outcome.as_ref().err().map_or("ok", Refused::code);
    state.audit(&writer.user, action, result, writer.peer);
    match outcome {
        Ok(answer) => Json(answer).into_response(),
        Err(refused) => refused.into_response(),
    }
}

async fn config_file(State(state): State<AppState>, writer: Writer) -> Response {
    let file = apply::file(&state.0.store, &state.0.daemon).await;
    audited(&state, &writer, "config-file", file)
}

#[derive(Deserialize)]
struct Draft {
    text: String,
}

async fn config_check(
    State(state): State<AppState>,
    writer: Writer,
    Body(Draft { text }): Body<Draft>,
) -> Response {
    let check = apply::check(&state.0.store, &state.0.daemon, &text).await;
    audited(&state, &writer, "config-check", check)
}

#[derive(Deserialize)]
struct Change {
    base_sha256: String,
    text: String,
    #[serde(default)]
    note: String,
}

async fn config_apply(
    State(state): State<AppState>,
    writer: Writer,
    Body(change): Body<Change>,
) -> Result<Response, Failure> {
    if change.note.len() > MAX_NOTE || writer.user.len() > MAX_USER {
        return Err(Failure::BadRequest(StatusCode::BAD_REQUEST));
    }
    let Ok(one) = Arc::clone(&state.0.applying).try_lock_owned() else {
        state.audit(&writer.user, "config-apply", "apply_busy", writer.peer);
        return Err(Failure::ApplyBusy);
    };
    // A task, so that it ends also when the client leaves.
    let applying = tokio::spawn(async move {
        let _one = one;
        let Change {
            base_sha256,
            text,
            note,
        } = change;
        let user = writer.user.clone();
        let (store, daemon) = (&state.0.store, &state.0.daemon);
        let outcome = apply::apply(store, daemon, base_sha256, text, user, note).await;
        if let Err(Refused::Reload { restored, .. } | Refused::NotApplied { restored, .. }) =
            &outcome
        {
            let result = if *restored { "ok" } else { "failed" };
            state.audit(&writer.user, "config-restore", result, writer.peer);
        }
        audited(&state, &writer, "config-apply", outcome)
    });
    applying.await.map_err(internal)
}

async fn first_config(
    State(state): State<AppState>,
    writer: Writer,
    // As for a change: taken apart only in its turn.
    Body(raw): Body<Box<RawValue>>,
) -> Result<Response, Failure> {
    // Goes on when the client leaves, so the write is audited in here.
    let shared = state.clone();
    in_turn(&state, move || {
        let run: FirstRun = serde_json::from_str(raw.get())
            .map_err(|_| Failure::BadRequest(StatusCode::BAD_REQUEST))?;
        let outcome = first_run::create(&shared.0.store, run);
        let result = outcome.as_ref().err().map_or("ok", |e| e.code);
        shared.audit(&writer.user, "first-run", result, writer.peer);
        Ok(outcome)
    })
    .await
}

async fn config_schema(_: Writer) -> impl IntoResponse {
    let json = [(header::CONTENT_TYPE, "application/json")];
    (json, heptgon_config::json_schema())
}

/// Why a draft or a CSV text could not be used. The message may quote it, so it is not logged.
#[derive(Serialize)]
pub(crate) struct Unusable {
    #[serde(skip)]
    pub(crate) status: StatusCode,
    pub(crate) code: &'static str,
    pub(crate) message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) line: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) diagnostics: Vec<DiagnosticReport>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) references: Vec<String>,
}

impl Unusable {
    pub(crate) fn new(code: &'static str, message: impl ToString) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code,
            message: message.to_string(),
            line: None,
            diagnostics: Vec::new(),
            references: Vec::new(),
        }
    }

    fn unparsable(error: &ConfigError) -> Self {
        Self {
            line: error.diagnostics.first().and_then(|d| d.line),
            ..Self::new("unparsable", error)
        }
    }

    pub(crate) fn edit(error: EditError) -> Self {
        let code = match &error {
            EditError::TooLarge => "too_large",
            EditError::Unparsable(cause) => return Self::unparsable(cause),
            EditError::NotFound => "no_item",
            EditError::Duplicate => "duplicate_id",
            EditError::FlowStyle => "flow_style",
            EditError::WouldChangeMore => "would_change_more",
        };
        let mut unusable = Self::new(code, &error);
        match error {
            EditError::NotFound => unusable.status = StatusCode::NOT_FOUND,
            EditError::TooLarge => unusable.status = StatusCode::PAYLOAD_TOO_LARGE,
            _ => {}
        }
        unusable
    }

    fn csv(message: String) -> Self {
        // `csv::points` starts its message with `line N: ` where it can.
        let line = message.strip_prefix("line ");
        let line = line.and_then(|rest| rest.split_once(':')?.0.parse().ok());
        Self {
            line,
            ..Self::new("csv", message)
        }
    }
}

/// Answers from a text that the browser sent, off the async threads: no file, no daemon.
async fn from_text<T: Serialize>(
    state: &AppState,
    text: String,
    work: impl FnOnce(&str) -> Result<T, Unusable> + Send + 'static,
) -> Result<Response, Failure> {
    if text.len() as u64 > MAX_CONFIG_BYTES {
        return Err(Failure::TooLarge);
    }
    in_turn(state, move || Ok(work(&text))).await
}

/// [`from_text`] for work that can also refuse the request as a whole.
async fn in_turn<T: Serialize>(
    state: &AppState,
    work: impl FnOnce() -> Result<Result<T, Unusable>, Failure> + Send + 'static,
) -> Result<Response, Failure> {
    let turn = Arc::clone(&state.0.text_jobs).acquire_owned();
    let Ok(Ok(turn)) = timeout(TEXT_QUEUE_LIMIT, turn).await else {
        return Err(Failure::Busy);
    };
    // Goes on when the client is gone, so the turn belongs in here, and so does the writing of
    // the answer.
    let done = task::spawn_blocking(move || {
        let _turn = turn;
        work().map(|answer| match answer {
            Ok(answer) => (StatusCode::OK, serde_json::to_vec(&answer)),
            Err(unusable) => (unusable.status, serde_json::to_vec(&unusable)),
        })
    });
    let (status, body) = done.await.map_err(internal)??;
    let json = [(header::CONTENT_TYPE, "application/json")];
    Ok((status, json, body.map_err(internal)?).into_response())
}

#[derive(Serialize)]
struct Items {
    connections: Vec<Item>,
    sinks: Vec<Item>,
    templates: Vec<String>,
}

async fn config_items(
    State(state): State<AppState>,
    _: Writer,
    Body(Draft { text }): Body<Draft>,
) -> Result<Response, Failure> {
    from_text(&state, text, |text| {
        let (connections, sinks, templates) =
            heptgon_config::items(text).map_err(|e| Unusable::unparsable(&e))?;
        Ok(Items {
            connections,
            sinks,
            templates,
        })
    })
    .await
}

#[derive(Deserialize)]
struct Edit {
    text: String,
    change: heptgon_config::Change,
}

async fn config_change(
    State(state): State<AppState>,
    _: Writer,
    // Checked to be JSON, not yet taken apart: as values it is many times as large.
    Body(raw): Body<Box<RawValue>>,
) -> Result<Response, Failure> {
    in_turn(&state, move || {
        let Edit { text, change } = serde_json::from_str(raw.get())
            .map_err(|_| Failure::BadRequest(StatusCode::BAD_REQUEST))?;
        if text.len() as u64 > MAX_CONFIG_BYTES {
            return Err(Failure::TooLarge);
        }
        let changed = heptgon_config::change(&text, &change).map_err(Unusable::edit);
        Ok(changed.map(|text| serde_json::json!({ "text": text })))
    })
    .await
}

#[derive(Deserialize)]
struct Csv {
    csv: String,
}

async fn config_csv(
    State(state): State<AppState>,
    _: Writer,
    Body(Csv { csv }): Body<Csv>,
) -> Result<Response, Failure> {
    from_text(&state, csv, |csv| {
        let points = heptgon_config::csv::points(csv).map_err(Unusable::csv)?;
        Ok(serde_json::json!({ "points": points }))
    })
    .await
}

/// A script and the sample values to try it with.
#[derive(Deserialize)]
struct Script {
    code: String,
    inputs: BTreeMap<String, f64>,
    /// Seconds between the runs.
    #[serde(default)]
    dt: f64,
    /// How often it runs, to show what its states do.
    #[serde(default = "once")]
    runs: u8,
}

const fn once() -> u8 {
    1
}

/// Most runs of one try.
const MAX_RUNS: u8 = 100;

/// Runs a script on sample values, so that it can be tried before it is saved.
async fn config_script(
    State(state): State<AppState>,
    _: Writer,
    Body(Script {
        code,
        inputs,
        dt,
        runs,
    }): Body<Script>,
) -> Result<Response, Failure> {
    in_turn(&state, move || Ok(try_script(&code, &inputs, dt, runs))).await
}

fn try_script(
    code: &str,
    inputs: &BTreeMap<String, f64>,
    dt: f64,
    runs: u8,
) -> Result<serde_json::Value, Unusable> {
    let wrong = |message: String| Unusable::new("script", message);
    if runs == 0 || runs > MAX_RUNS {
        return Err(wrong(format!("runs are 1 to {MAX_RUNS}")));
    }
    let names: Vec<&str> = inputs.keys().map(String::as_str).collect();
    let script = heptgon_config::script::compile(code, &names).map_err(wrong)?;
    let samples: Vec<f64> = inputs.values().copied().collect();
    let mut kept = script.initial_state();
    let mut values = Vec::with_capacity(runs.into());
    for run in 0..runs {
        // As in the daemon: no time has passed at the first run.
        let since = if run == 0 { 0.0 } else { dt };
        let value = script.run(&samples, since, &mut kept).map_err(|fault| {
            wrong(match fault {
                Fault::NotFinite => "the result, a state or a condition is not a number".into(),
                Fault::TooManySteps => format!("more than {MAX_STEPS} operations"),
            })
        })?;
        values.push(value);
    }
    Ok(serde_json::json!({ "values": values }))
}

/// A file of TIA Portal, as the browser read it.
#[derive(Deserialize)]
struct Tia {
    kind: TiaKind,
    /// The bytes of the file in base64.
    data: String,
    /// Number of the data block, for `db`.
    db_number: Option<u16>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum TiaKind {
    Sdf,
    Xlsx,
    Db,
}

/// Turns the file into the CSV of [`config_csv`], which the person sees before using it.
async fn config_tia(
    State(state): State<AppState>,
    _: Writer,
    Body(Tia {
        kind,
        data,
        db_number,
    }): Body<Tia>,
) -> Result<Response, Failure> {
    let bytes = BASE64
        .decode(data)
        .map_err(|_| Failure::BadRequest(StatusCode::BAD_REQUEST))?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(Failure::TooLarge);
    }
    in_turn(&state, move || {
        let found = match kind {
            TiaKind::Xlsx => heptgon_config::tia::workbook(&bytes),
            TiaKind::Sdf | TiaKind::Db => match std::str::from_utf8(&bytes) {
                Err(_) => Err("not a UTF-8 text".to_owned()),
                Ok(text) if matches!(kind, TiaKind::Sdf) => heptgon_config::tia::tags(text),
                Ok(text) => db_number
                    .ok_or_else(|| "the number of the data block is missing".to_owned())
                    .and_then(|n| heptgon_config::tia::data_block(text, n)),
            },
        };
        Ok(found
            .map(|found| serde_json::json!({ "csv": found.csv, "skipped": found.skipped }))
            .map_err(Unusable::csv))
    })
    .await
}

/// A version, and whether the file has its text now.
#[derive(Serialize)]
struct Listed {
    #[serde(flatten)]
    version: Version,
    current: bool,
}

async fn config_versions(State(state): State<AppState>, writer: Writer) -> Response {
    let listed = apply::blocking(&state.0.store, |store| {
        let sha = store.current().ok().map(|(_, sha)| sha);
        let versions = store.versions()?.into_iter().map(|version| Listed {
            current: Some(&version.sha256) == sha.as_ref(),
            version,
        });
        Ok::<_, StoreError>(versions.collect::<Vec<_>>())
    })
    .await
    .and_then(|listed| listed.map_err(Refused::from))
    .map(|versions| serde_json::json!({ "versions": versions }));
    audited(&state, &writer, "config-versions", listed)
}

async fn config_version(
    State(state): State<AppState>,
    writer: Writer,
    id: Result<Path<u64>, PathRejection>,
) -> Result<Response, Failure> {
    let Path(id) = id.map_err(|_| Failure::NotFound)?;
    let text = apply::blocking(&state.0.store, move |store| store.text(id))
        .await
        .and_then(|text| text.map_err(Refused::from));
    let text = match text {
        Ok(None) => return Err(Failure::NotFound),
        Ok(Some(text)) => Ok(serde_json::json!({ "id": id, "text": text })),
        Err(refused) => Err(refused),
    };
    Ok(audited(&state, &writer, "config-versions", text))
}

/// The daemon's answer as the answer here, and as the result in the audit trail.
fn passed_on(state: &AppState, writer: &Writer, action: &str, answer: Answer) -> Response {
    let ok = answer.status.is_success();
    let result = if ok { "ok" } else { "failed" };
    state.audit(&writer.user, action, result, writer.peer);
    let json = [(header::CONTENT_TYPE, "application/json")];
    (answer.status, json, answer.body).into_response()
}

#[derive(Deserialize)]
struct TestRead {
    text: String,
    connection: String,
    #[serde(default)]
    points: Vec<String>,
}

#[derive(Deserialize)]
struct Browse {
    text: String,
    connection: String,
}

async fn config_test_read(
    State(state): State<AppState>,
    writer: Writer,
    Body(request): Body<TestRead>,
) -> Result<Response, Failure> {
    let TestRead {
        text,
        connection,
        points,
    } = request;
    let points = Some(points);
    let path = "/v1/config/test-read";
    draft(
        state,
        writer,
        "config-test-read",
        path,
        text,
        connection,
        points,
    )
    .await
}

async fn config_browse(
    State(state): State<AppState>,
    writer: Writer,
    Body(Browse { text, connection }): Body<Browse>,
) -> Result<Response, Failure> {
    let path = "/v1/config/browse";
    draft(state, writer, "config-browse", path, text, connection, None).await
}

async fn draft(
    state: AppState,
    writer: Writer,
    action: &'static str,
    path: &'static str,
    text: String,
    connection: String,
    points: Option<Vec<String>>,
) -> Result<Response, Failure> {
    // Only a valid id goes into the audit trail: anything else is text of the request.
    let action = match Segment::new(&connection) {
        Ok(id) => format!("{action}:{id}"),
        Err(_) => action.to_owned(),
    };
    let Ok(one) = Arc::clone(&state.0.drafting).try_lock_owned() else {
        state.audit(&writer.user, &action, "rate_limited", writer.peer);
        return Err(Failure::DraftBusy);
    };
    // A task, so that the turn is held as long as the daemon works, also when the client leaves.
    let testing = tokio::spawn(async move {
        let _one = one;
        let (store, daemon) = (&state.0.store, &state.0.daemon);
        let points = points.as_deref();
        match apply::draft(store, daemon, path, &text, &connection, points).await {
            Ok(answer) => passed_on(&state, &writer, &action, answer),
            Err(refused) => {
                state.audit(&writer.user, &action, refused.code(), writer.peer);
                refused.into_response()
            }
        }
    });
    testing.await.map_err(internal)
}

async fn secrets(State(state): State<AppState>, writer: Writer) -> Result<Response, Failure> {
    match state.0.daemon.fresh("/v1/secrets").await {
        Ok(answer) => Ok(passed_on(&state, &writer, "secret-list", answer)),
        Err(error) => {
            state.audit(&writer.user, "secret-list", "failed", writer.peer);
            Err(Failure::Daemon(error))
        }
    }
}

/// A secret value. No `Debug`, so that it cannot be logged.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretValue {
    value: String,
}

async fn secret_set(
    State(state): State<AppState>,
    writer: Writer,
    name: Result<Path<String>, PathRejection>,
    // Taken apart here: the extractor's own log line would quote a value of the wrong type.
    Body(raw): Body<Box<RawValue>>,
) -> Result<Response, Failure> {
    let bad = || Failure::BadRequest(StatusCode::BAD_REQUEST);
    let name = name.ok().map(|Path(name)| name);
    let name = name
        .filter(|name| valid_secret_name(name))
        .ok_or_else(bad)?;
    let value: SecretValue = serde_json::from_str(raw.get()).map_err(|_| bad())?;
    let body = serde_json::to_vec(&value).map_err(internal)?;
    let path = format!("/v1/secrets/{name}");
    let action = format!("secret-set:{name}");
    // A task, so that a write is audited also when the client leaves.
    let setting = tokio::spawn(async move {
        match state.0.daemon.put(&path, body.into()).await {
            Ok(answer) => Ok(passed_on(&state, &writer, &action, answer)),
            Err(error) => {
                state.audit(&writer.user, &action, "failed", writer.peer);
                Err(Failure::Daemon(error))
            }
        }
    });
    setting.await.map_err(internal)?
}

/// Runs file work off the async threads and audits it there, so also when the client leaves.
async fn on_agents<T: Send + 'static>(
    state: AppState,
    writer: Writer,
    action: String,
    work: impl FnOnce(&AgentStore) -> Result<T, AgentError> + Send + 'static,
) -> Result<T, Failure> {
    let done = task::spawn_blocking(move || {
        let outcome = work(&state.0.agents);
        let (result, outcome) = match outcome {
            Ok(done) => ("ok", Ok(done)),
            Err(error) => {
                let bad = Failure::BadRequest(StatusCode::BAD_REQUEST);
                let (result, failure) = match error {
                    AgentError::Name => ("bad_name", bad),
                    AgentError::Days => ("bad_days", bad),
                    AgentError::Exists => ("agent_exists", Failure::AgentExists),
                    AgentError::Full => ("too_many_agents", Failure::TooManyAgents),
                    AgentError::Unknown => ("not_found", Failure::NotFound),
                    error => ("failed", internal(error)),
                };
                (result, Err(failure))
            }
        };
        state.audit(&writer.user, &action, result, writer.peer);
        outcome
    });
    done.await.map_err(internal)?
}

/// Only a valid name goes into the audit trail: anything else is text of the request.
fn agent_action(action: &str, name: &str) -> String {
    if agents::valid_name(name) {
        format!("{action}:{name}")
    } else {
        action.to_owned()
    }
}

#[derive(Serialize)]
struct AgentList {
    agents: Vec<Agent>,
}

async fn agent_list(
    State(state): State<AppState>,
    writer: Writer,
) -> Result<Json<AgentList>, Failure> {
    let agents = on_agents(state, writer, "agent-list".into(), AgentStore::list).await?;
    Ok(Json(AgentList { agents }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewAgent {
    name: String,
    scope: Scope,
    days: Option<u32>,
}

/// The only answer that holds a token. No `Debug`, so that it cannot be logged.
#[derive(Serialize)]
struct Created {
    agent: Agent,
    token: String,
}

async fn agent_create(
    State(state): State<AppState>,
    writer: Writer,
    Body(NewAgent { name, scope, days }): Body<NewAgent>,
) -> Result<Response, Failure> {
    let action = agent_action("agent-create", &name);
    // A token lasts only as long as the local account of its maker.
    if sso::is_external(&writer.user) {
        return Err(Failure::Forbidden);
    }
    let days = days.unwrap_or(agents::DEFAULT_DAYS);
    let creator = writer.user.clone();
    let asked_as = writer.instance.clone();
    let users = state.users().clone();
    let (agent, token) = on_agents(state, writer, action, move |store| {
        // A user who is gone, or whose password was reset meanwhile, gets a token that no
        // account matches.
        let user = users.get(&creator).inspect_err(|e| tracing::error!("{e}"));
        let user = user.ok().flatten().filter(|u| u.role == Role::Engineer);
        let instance = user
            .map(|u| u.instance())
            .filter(|now| asked_as.as_ref() == Some(now))
            .unwrap_or_default();
        store.create(&name, scope, days, &creator, &instance)
    })
    .await?;
    Ok((StatusCode::CREATED, Json(Created { agent, token })).into_response())
}

async fn agent_revoke(
    State(state): State<AppState>,
    writer: Writer,
    name: Result<Path<String>, PathRejection>,
) -> Result<StatusCode, Failure> {
    let name = name.ok().map(|Path(name)| name).unwrap_or_default();
    let action = agent_action("agent-revoke", &name);
    on_agents(state, writer, action, move |store| store.revoke(&name)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A proposal as the list shows it. `reason` is text of the agent.
#[derive(Serialize)]
struct ShownProposal {
    id: u64,
    agent: String,
    reason: String,
    created: String,
    state: ProposalState,
    base_sha256: String,
    /// Open, and the file is no longer the one it was made for.
    outdated: bool,
    /// Why the token that proposed it works no more: `revoked`, `expired`, `creator` (who made
    /// it is no longer an Engineer, or another account has the name), or `unknown` when that cannot be read. An Engineer can
    /// still apply it.
    agent_gone: Option<&'static str>,
}

/// shortcut: a token made under the same name in the same second as the proposal counts as the
/// one that proposed; keep an id of the token in the proposal if that matters.
fn agent_gone(p: &Proposal, agents: Option<&Agents>) -> Option<&'static str> {
    let Some(agents) = agents else {
        return Some("unknown");
    };
    let (tokens, engineers) = agents;
    match tokens.iter().find(|a| a.name == p.agent) {
        // Both times are RFC 3339 in UTC with milliseconds, so they compare as text.
        Some(a) if a.created <= p.created => {
            let maker = |(name, instance): &(String, String)| {
                *name == a.created_by && *instance == a.creator_instance
            };
            if a.expired {
                Some("expired")
            } else {
                (!engineers.iter().any(maker)).then_some("creator")
            }
        }
        _ => Some("revoked"),
    }
}

/// The tokens, and the Engineers, who may have made one, with their `User::instance`.
type Agents = (Vec<Agent>, Vec<(String, String)>);

async fn all_agents(state: &AppState) -> Option<Agents> {
    let state = state.clone();
    let listed = task::spawn_blocking(move || {
        let tokens = state.0.agents.list();
        let tokens = tokens.inspect_err(|e| tracing::error!("the agents cannot be read: {e}"));
        let users = state.0.users.engineers();
        let users = users.inspect_err(|e| tracing::error!("the users cannot be read: {e}"));
        Some((tokens.ok()?, users.ok()?))
    });
    listed.await.ok()?
}

impl ShownProposal {
    fn new(p: Proposal, sha256: Option<&str>, agents: Option<&Agents>) -> Self {
        Self {
            agent_gone: agent_gone(&p, agents),
            outdated: p.state == ProposalState::Open && sha256 != Some(&p.base_sha256),
            id: p.id,
            agent: p.agent,
            reason: p.reason,
            created: p.created,
            state: p.state,
            base_sha256: p.base_sha256,
        }
    }
}

async fn stored_proposal(state: &AppState, id: u64) -> Result<Proposal, Refused> {
    let found = state.on_proposals(move |store| store.get(id)).await;
    found
        .ok_or(Refused::Internal("the task did not end".into()))?
        .map_err(|e| Refused::Internal(e.to_string()))?
        .ok_or(Refused::Proposal("no_proposal"))
}

async fn open_proposal(state: &AppState, id: u64) -> Result<Proposal, Refused> {
    let proposal = stored_proposal(state, id).await?;
    let open = proposal.state == ProposalState::Open;
    open.then_some(proposal).ok_or(Refused::Proposal("closed"))
}

/// Newest first.
async fn proposal_list(State(state): State<AppState>, _: Writer) -> Result<Response, Failure> {
    let listed = state.on_proposals(ProposalStore::list).await;
    let listed = listed.ok_or(Failure::Internal)?.map_err(internal)?;
    let current = apply::current(&state.0.store).await.ok();
    let sha256 = current.as_ref().map(|(_, sha)| sha.as_str());
    let agents = all_agents(&state).await;
    let proposals: Vec<ShownProposal> = listed
        .into_iter()
        .rev()
        .map(|p| ShownProposal::new(p, sha256, agents.as_ref()))
        .collect();
    Ok(Json(serde_json::json!({ "proposals": proposals })).into_response())
}

#[derive(Serialize)]
struct Detail {
    #[serde(flatten)]
    listed: ShownProposal,
    change: serde_json::Value,
    /// Of the file as it is, to be sent back with an apply.
    sha256: Option<String>,
    before: Option<String>,
    after: Option<String>,
    /// Why there is no `after`, or why it cannot be applied.
    problem: Option<&'static str>,
}

async fn proposal_detail(
    State(state): State<AppState>,
    writer: Writer,
    Path(id): Path<u64>,
) -> Result<Response, Response> {
    let proposal = stored_proposal(&state, id).await;
    let proposal = proposal.map_err(IntoResponse::into_response)?;
    let change = proposal.change.clone();
    let open = proposal.state == ProposalState::Open;
    let current = apply::current(&state.0.store).await;
    let (before, sha256, problem) = match current {
        Ok((text, sha)) => (Some(text), Some(sha), None),
        Err(e) => (None, None, Some(e.code())),
    };
    let agents = all_agents(&state).await;
    let mut detail = Detail {
        listed: ShownProposal::new(proposal, sha256.as_deref(), agents.as_ref()),
        change,
        sha256,
        before: None,
        after: None,
        problem,
    };
    // A closed one has no before and after: the versions hold the texts.
    if let (true, Some(old)) = (open, before) {
        let change = detail.change.clone();
        let done = state.in_a_turn(move || {
            let changes = proposals::changes(&change).ok_or("bad_arguments");
            let edited = changes.and_then(|c| proposals::edited(&old, &c));
            (old, edited)
        });
        let (old, edited) = done.await.ok_or_else(|| Failure::Busy.into_response())?;
        // The answer holds the config file.
        state.audit(&writer.user, "proposal-show", "ok", writer.peer);
        detail.before = Some(old);
        match edited {
            Ok(edited) => {
                detail.problem = (!edited.allowed).then_some("secret_rule");
                detail.after = Some(edited.text);
            }
            Err(code) => detail.problem = Some(code),
        }
    }
    Ok(Json(detail).into_response())
}

#[derive(Deserialize)]
struct Seen {
    /// Of the file that the Engineer saw the change on.
    base_sha256: String,
    /// What the Engineer was told about the token of the agent, `None` if it works.
    #[serde(default)]
    agent_gone: Option<String>,
}

/// Checks the proposal again against the file as it is, and applies it as any change.
async fn apply_proposal(
    state: &AppState,
    id: u64,
    seen: Seen,
    user: String,
) -> Result<apply::Applied, Refused> {
    let proposal = open_proposal(state, id).await?;
    let (old, sha256) = apply::current(&state.0.store).await?;
    // The token may have been revoked since the review was opened: that has to be seen first.
    let agents = all_agents(state).await;
    let gone = ShownProposal::new(proposal.clone(), Some(&sha256), agents.as_ref()).agent_gone;
    if gone.is_some() && gone != seen.agent_gone.as_deref() {
        return Err(Refused::Proposal("agent_changed"));
    }
    let seen = seen.base_sha256;
    if seen != proposal.base_sha256 || sha256 != proposal.base_sha256 {
        return Err(Refused::Changed);
    }
    let changes = proposals::changes(&proposal.change).ok_or(Refused::Proposal("bad_arguments"))?;
    let edited = state
        .in_a_turn(move || proposals::edited(&old, &changes))
        .await
        .ok_or(Refused::Proposal("busy"))?
        .map_err(Refused::Proposal)?;
    if !edited.allowed {
        return Err(Refused::Proposal("secret_rule"));
    }
    // Not the reason: a version note is no place for text of an agent.
    let note = format!("proposal {id} by agent {}", proposal.agent);
    let (store, daemon) = (&state.0.store, &state.0.daemon);
    let applied = apply::apply(store, daemon, sha256, edited.text, user, note).await?;
    let closed = state
        .on_proposals(move |store| store.close(id, ProposalState::Applied))
        .await;
    if !matches!(closed, Some(Ok(()))) {
        // It stays open, but the file is no longer the one it was made for.
        tracing::error!(proposal = id, "applied, but not marked so");
    }
    Ok(applied)
}

async fn proposal_apply(
    State(state): State<AppState>,
    writer: Writer,
    Path(id): Path<u64>,
    Body(seen): Body<Seen>,
) -> Result<Response, Failure> {
    if writer.user.len() > MAX_USER {
        return Err(Failure::BadRequest(StatusCode::BAD_REQUEST));
    }
    // The lock of every apply, so that a proposal is looked at and closed by one at a time.
    let Ok(one) = Arc::clone(&state.0.applying).try_lock_owned() else {
        state.audit(&writer.user, "proposal-apply", "apply_busy", writer.peer);
        return Err(Failure::ApplyBusy);
    };
    // A task, so that it ends also when the client leaves.
    let applying = tokio::spawn(async move {
        let _one = one;
        let outcome = apply_proposal(&state, id, seen, writer.user.clone()).await;
        if let Err(Refused::Reload { restored, .. } | Refused::NotApplied { restored, .. }) =
            &outcome
        {
            let result = if *restored { "ok" } else { "failed" };
            state.audit(&writer.user, "config-restore", result, writer.peer);
        }
        audited(&state, &writer, "proposal-apply", outcome)
    });
    applying.await.map_err(internal)
}

async fn proposal_reject(
    State(state): State<AppState>,
    writer: Writer,
    Path(id): Path<u64>,
) -> Result<Response, Failure> {
    // Not while it is applied.
    let Ok(one) = Arc::clone(&state.0.applying).try_lock_owned() else {
        state.audit(&writer.user, "proposal-reject", "apply_busy", writer.peer);
        return Err(Failure::ApplyBusy);
    };
    // A task, as for an apply.
    let rejecting = tokio::spawn(async move {
        let _one = one;
        let outcome = async {
            open_proposal(&state, id).await?;
            let closed = state
                .on_proposals(move |store| store.close(id, ProposalState::Rejected))
                .await;
            closed
                .ok_or(Refused::Internal("the task did not end".into()))?
                .map_err(|e| Refused::Internal(e.to_string()))?;
            Ok(serde_json::json!({ "id": id, "state": "rejected" }))
        }
        .await;
        audited(&state, &writer, "proposal-reject", outcome)
    });
    rejecting.await.map_err(internal)
}

async fn not_found() -> Failure {
    Failure::NotFound
}

/// All routes. Requests need the client's address as [`ConnectInfo`], which [`serve`] adds.
pub fn app(state: AppState) -> Router {
    let router = Router::new().route(HEALTH_PATH, get(async || "ok"));
    let mut router = assets::add(router, assets::FILES);
    for route in ROUTES {
        let mut handler = (route.handler)();
        if route.session {
            let check = middleware::from_fn_with_state(state.clone(), require_session);
            handler = handler.route_layer(check);
        }
        router = router.route(route.path, handler);
    }
    if state.0.mcp {
        router = router.route(mcp::PATH, mcp::route(state.clone()));
    }
    protected(router, state)
}

/// Adds what every request passes before it reaches a route.
fn protected(router: Router<AppState>, state: AppState) -> Router {
    router
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(middleware::from_fn_with_state(state.clone(), protect))
        .with_state(state)
}

/// Serves `app` until `stop` completes; then open requests get 5 seconds to finish.
///
/// Not `axum::serve`: it neither closes a client that never finishes its headers or never reads,
/// nor limits the number of connections.
pub async fn serve(
    mut listener: impl Listener<Io = TcpStream, Addr = SocketAddr>,
    tls: Option<TlsAcceptor>,
    app: Router,
    stop: impl Future<Output = ()>,
) {
    let (stopping, stopped) = watch::channel(false);
    let mut connections = JoinSet::new();
    let mut clients: HashMap<task::Id, IpAddr> = HashMap::new();
    let mut stop = pin!(stop);
    loop {
        tokio::select! {
            // In this order, so that a connection that has ended does not count for a new one.
            biased;
            () = &mut stop => break,
            Some(ended) = connections.join_next_with_id() => {
                clients.remove(&ended.map_or_else(|e| e.id(), |(id, ())| id));
            }
            (stream, peer) = listener.accept(), if connections.len() < MAX_CONNECTIONS => {
                let client = limiter::client(peer.ip());
                // A reverse proxy on this machine sends everybody's requests.
                let limited = !peer.ip().to_canonical().is_loopback();
                let open = clients.values().filter(|c| **c == client).count();
                if limited && open >= MAX_CONNECTIONS_PER_CLIENT {
                    tracing::debug!(%peer, "too many connections");
                    continue;
                }
                let task = connections.spawn(connection(
                    WriteLimit::new(stream),
                    peer,
                    tls.clone(),
                    app.clone(),
                    stopped.clone(),
                ));
                clients.insert(task.id(), client);
            }
        }
    }
    drop(listener);
    let _ = stopping.send(true);
    let finish = async { while connections.join_next().await.is_some() {} };
    // What is still open after that is closed when `connections` is dropped.
    let _ = timeout(FINISH_LIMIT, finish).await;
}

async fn connection(
    stream: WriteLimit<TcpStream>,
    peer: SocketAddr,
    tls: Option<TlsAcceptor>,
    app: Router,
    stopped: watch::Receiver<bool>,
) {
    let Some(tls) = tls else {
        return http(stream, peer, app, stopped).await;
    };
    match timeout(HANDSHAKE_LIMIT, tls.accept(stream)).await {
        Ok(Ok(stream)) => http(stream, peer, app, stopped).await,
        Ok(Err(e)) => tracing::debug!(%peer, error = %e, "TLS handshake failed"),
        Err(_) => tracing::debug!(%peer, "TLS handshake took too long"),
    }
}

async fn http(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    peer: SocketAddr,
    app: Router,
    mut stopped: watch::Receiver<bool>,
) {
    let app = app.layer(Extension(ConnectInfo(peer)));
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(READ_LIMIT)
        .max_buf_size(MAX_HEAD)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(app));
    let mut connection = pin!(connection);
    let stopping = async {
        let _ = stopped.wait_for(|stopped| *stopped).await;
    };
    let result = tokio::select! {
        result = connection.as_mut() => result,
        () = stopping => {
            connection.as_mut().graceful_shutdown();
            connection.await
        }
    };
    if let Err(e) = result {
        tracing::debug!(%peer, error = %e, "connection ended");
    }
}

#[cfg(test)]
impl AppState {
    /// `(actor, action, result)` of the audit trail.
    pub(crate) fn audit_trail(&self) -> Vec<(String, String, String)> {
        let entry = |e: &EventRecord| {
            let result = e.state.clone().unwrap_or_default();
            (e.target.clone(), e.kind.clone(), result)
        };
        lock(&self.0.audit).iter().map(entry).collect()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use hyper::service::Service as _;

    use super::*;

    const PASSWORD: &str = "correct horse battery";

    fn state() -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let users = UserStore::open(dir.path()).unwrap();
        users.add("ana", Role::Viewer, PASSWORD).unwrap();
        let state = AppState(Arc::new(Shared {
            hosts: vec!["gw".into()],
            tls: true,
            users,
            ldap: None,
            oidc: None,
            agents: AgentStore::new(dir.path()),
            proposals: Arc::new(ProposalStore::new(dir.path())),
            mcp: false,
            updates: Checker::new(None),
            fleet: Fleet::new(None),
            sessions: Mutex::default(),
            limiter: Mutex::default(),
            password_checks: Arc::new(Semaphore::new(MAX_PASSWORD_CHECKS)),
            directory_checks: Arc::new(Semaphore::new(MAX_DIRECTORY_CHECKS)),
            text_jobs: Arc::new(Semaphore::new(MAX_TEXT_JOBS)),
            agent_jobs: Semaphore::new(1),
            daemon: DaemonClient::new(([127, 0, 0, 1], 1).into(), "/nonexistent".into()),
            store: Arc::new(Store::new("/nonexistent".into(), dir.path())),
            applying: Arc::default(),
            agent_tasks: Arc::default(),
            drafting: Arc::default(),
            epoch: Epoch::from_u64(1),
            audit: Mutex::default(),
        }));
        (dir, state)
    }

    async fn sign_in(state: &AppState, password: &str) -> Result<Response, Failure> {
        login(
            State(state.clone()),
            ConnectInfo(([10, 0, 0, 7], 5000).into()),
            HeaderMap::new(),
            Body(Login {
                user: "ana".into(),
                password: password.into(),
            }),
        )
        .await
    }

    /// What the server does when the client leaves: polled until it waits, then dropped.
    async fn leave(request: impl Future<Output = Result<Response, Failure>>) {
        tokio::select! {
            biased;
            _ = request => unreachable!("it has to wait"),
            () = std::future::ready(()) => {}
        }
    }

    /// Waits until no password check runs any more.
    async fn settled(state: &AppState) {
        drop(state.0.password_checks.acquire_many(2).await.unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn a_password_check_waits_5_seconds_for_its_turn_and_then_does_not_count() {
        let (_dir, state) = state();
        let turns = state.0.password_checks.acquire_many(2).await.unwrap();
        // More often than the limit for failures.
        for _ in 0..7 {
            let start = Instant::now();
            let answer = sign_in(&state, PASSWORD).await;
            assert!(matches!(answer, Err(Failure::Busy)));
            assert_eq!(start.elapsed().as_secs(), 5);
        }
        drop(turns);
        assert!(sign_in(&state, PASSWORD).await.is_ok());
    }

    #[tokio::test]
    async fn an_attempt_is_taken_back_when_the_client_leaves_before_its_turn() {
        let (_dir, state) = state();
        let turns = state.0.password_checks.acquire_many(2).await.unwrap();
        for _ in 0..7 {
            leave(sign_in(&state, "wrong horse battery")).await;
        }
        drop(turns);
        assert!(sign_in(&state, PASSWORD).await.is_ok());
    }

    #[tokio::test]
    async fn a_check_is_settled_when_the_client_leaves_meanwhile() {
        let (_dir, state) = state();
        for _ in 0..7 {
            leave(sign_in(&state, PASSWORD)).await;
            settled(&state).await;
        }
        // Nobody knows the id of such a session, so there is none.
        assert_eq!(lock(&state.0.sessions).len(), 0);
        assert!(sign_in(&state, PASSWORD).await.is_ok());
        assert_eq!(lock(&state.0.sessions).len(), 1);

        // A failure stays one.
        for _ in 0..5 {
            leave(sign_in(&state, "wrong horse battery")).await;
            settled(&state).await;
        }
        let answer = sign_in(&state, PASSWORD).await;
        assert!(matches!(answer, Err(Failure::TooManyAttempts(_))));
    }

    /// In real time: a paused clock stands still while a blocking task runs.
    #[tokio::test]
    async fn a_text_job_waits_for_its_turn_and_keeps_it_when_the_client_leaves() {
        let (_dir, state) = state();
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let held = from_text(&state, String::new(), move |_| Ok(wait.recv().is_ok()));
        tokio::select! {
            biased;
            _ = held => unreachable!("it has to wait"),
            () = std::future::ready(()) => {}
        }
        // Dropped, and the work still runs.
        assert_eq!(state.0.text_jobs.available_permits(), MAX_TEXT_JOBS - 1);
        let rest = state.0.text_jobs.acquire_many(1).await.unwrap();
        let start = Instant::now();
        let answer = from_text(&state, String::new(), |_| Ok(())).await;
        assert!(matches!(answer, Err(Failure::Busy)));
        assert_eq!(start.elapsed().as_secs(), 5);
        release.send(()).unwrap();
        drop(rest);
        drop(state.0.text_jobs.acquire_many(2).await.unwrap());
    }

    /// A change expands to many times its size, so that waits for the turn too.
    #[tokio::test]
    async fn the_body_of_a_change_is_taken_apart_only_in_its_turn() {
        let (_dir, state) = state();
        let turns = state.0.text_jobs.acquire_many(2).await.unwrap();
        let writer = Writer {
            instance: None,
            user: "eng".into(),
            peer: ([10, 0, 0, 7], 5000).into(),
        };
        let raw = serde_json::from_str("[]").unwrap();
        let answer = config_change(State(state.clone()), writer, Body(raw));
        tokio::pin!(answer);
        // Not an `Edit`, and no answer about that before the turn.
        tokio::select! {
            biased;
            _ = &mut answer => unreachable!("it has to wait"),
            () = std::future::ready(()) => {}
        }
        drop(turns);
        assert!(matches!(answer.await, Err(Failure::BadRequest(_))));
    }

    /// Somebody at the sign-in page with names of the directory must not lock out everybody.
    #[tokio::test]
    async fn a_directory_that_does_not_answer_leaves_local_sign_in_alone() {
        let (_dir, mut state) = state();
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        Arc::get_mut(&mut state.0).unwrap().ldap = Some(LdapSettings {
            url: format!("ldap://{}", silent.local_addr().unwrap()),
            starttls: false,
            ca_file: None,
            user_dn: "uid={user},dc=x".into(),
            search_base: "dc=x".into(),
            user_filter: "(uid={user})".into(),
            group_attribute: "memberOf".into(),
            engineers: vec!["cn=eng,dc=x".into()],
            viewers: vec!["cn=view,dc=x".into()],
        });
        for n in 0..4 {
            let state = state.clone();
            task::spawn(async move {
                let body = Body(Login {
                    user: format!("someone{n}"),
                    password: PASSWORD.into(),
                });
                let peer = ConnectInfo(([10, 0, 1, n], 5000).into());
                let _ = login(State(state), peer, HeaderMap::new(), body).await;
            });
        }
        // The first two wait for the directory now.
        for _ in 0..2 {
            silent.accept().await.unwrap();
        }
        assert!(sign_in(&state, PASSWORD).await.is_ok());
    }

    #[tokio::test]
    async fn a_refused_password_leaves_the_role_as_it_was() {
        let (_dir, state) = state();
        let writer = Writer {
            instance: None,
            user: "eng".into(),
            peer: ([10, 0, 0, 7], 5000).into(),
        };
        let change = Body(UserChange {
            role: Some(Role::Engineer),
            password: Some("short".into()),
        });
        let answer = user_change(State(state.clone()), writer, Ok(Path("ana".into())), change);
        assert!(matches!(answer.await, Err(Failure::PasswordLength)));
        let ana = state.0.users.get("ana").unwrap().unwrap();
        assert_eq!(ana.role, Role::Viewer);
    }

    #[tokio::test]
    async fn a_directory_account_makes_and_changes_no_local_account() {
        let (_dir, state) = state();
        let writer = || Writer {
            instance: None,
            user: "ldap:eng".into(),
            peer: ([10, 0, 0, 7], 5000).into(),
        };
        let new = Body(NewUser {
            user: "kept".into(),
            role: Role::Engineer,
            password: PASSWORD.into(),
        });
        let answer = user_add(State(state.clone()), writer(), new).await;
        assert!(matches!(answer, Err(Failure::LocalOnly)));
        let change = Body(UserChange {
            role: Some(Role::Engineer),
            password: None,
        });
        let answer = user_change(
            State(state.clone()),
            writer(),
            Ok(Path("ana".into())),
            change,
        );
        assert!(matches!(answer.await, Err(Failure::LocalOnly)));
        assert!(state.0.users.get("kept").unwrap().is_none());
        assert_eq!(
            state.0.users.get("ana").unwrap().unwrap().role,
            Role::Viewer
        );
    }

    /// A viewer, or anybody at the sign-in page, must not push the rest out.
    #[tokio::test]
    async fn refusals_do_not_push_other_entries_out_of_the_audit() {
        let (_dir, state) = state();
        let peer = ([10, 0, 0, 7], 5000).into();
        state.audit("eng", "config-apply", "ok", peer);
        for n in 0..600 {
            let action = ["config-file", "user-list"][n % 2];
            state.audit("ana", action, "forbidden", peer);
            state.audit(UNKNOWN, "login", "denied", peer);
        }
        let entries = lock(&state.0.audit);
        assert_eq!(entries.front().unwrap().kind, "config-apply");
        assert_eq!(entries.len(), 201);
        assert_eq!(entries.back().unwrap().id, 1201);
        assert!(entries.iter().is_sorted_by_key(|e| e.id));
    }

    #[tokio::test]
    async fn the_newest_500_audit_entries_are_kept() {
        let (_dir, state) = state();
        let engineer = SignedIn {
            instance: None,
            user: "eng".into(),
            role: Role::Engineer,
        };
        let page = async |after| {
            let query = Ok(Query(EventsQuery { after }));
            let page = audit_page(State(state.clone()), engineer.clone(), query);
            page.await.unwrap().0
        };
        assert_eq!((page(0).await.oldest, page(0).await.events.len()), (0, 0));
        for n in 0..502 {
            state.audit(&n.to_string(), "login", "ok", ([10, 0, 0, 7], 5000).into());
        }
        let all = page(0).await;
        assert_eq!((all.oldest, all.events.len()), (3, 500));
        assert_eq!((all.events[0].id, all.events[499].id), (3, 502));
        assert_eq!(all.events[499].target, "501");
        assert_eq!(page(501).await.events.len(), 1);
    }

    #[tokio::test]
    async fn an_api_route_that_is_not_listed_does_not_exist() {
        let (_dir, state) = state();
        let router = Router::new()
            .route("/api/extra", get(async || "extra"))
            // The path is listed, the method is not.
            .route("/api/login", get(async || "extra"))
            // Fits the pattern of the listed route beside it.
            .route("/api/connections/extra/values", get(async || "extra"))
            .route("/api/connections/{id}/values", get(async || "listed"))
            .route("/apiary", get(async || "extra"));
        let app = TowerToHyperService::new(protected(router, state));
        for (path, status) in [
            ("/api/extra", 404),
            ("/api/login", 404),
            ("/api/connections/extra/values", 404),
            ("/api/connections/a/values", 200),
            ("/apiary", 200),
        ] {
            let request = Request::get(path).header("host", "gw");
            let request = request.body(axum::body::Body::empty()).unwrap();
            assert_eq!(app.call(request).await.unwrap().status(), status, "{path}");
        }
    }
}
