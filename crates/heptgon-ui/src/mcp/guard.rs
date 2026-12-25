//! What a request to `/mcp` has to pass. No session and no CSRF check covers it, so this does:
//! `Host` and `Origin` (`server::AppState::check_sender`), then here TLS unless loopback, the
//! agent's token and its calls per minute, and only then is the body read, bounded in size and
//! time. Connections are limited by `server::serve`.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{FromRequest as _, Request};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::Value;
use tokio::task;
use tokio::time::{Instant, timeout};

use crate::agents::{Agent, Scope};
use crate::limiter::Throttle;
use crate::server::{AppState, lock, single};
use crate::users::{Role, UNKNOWN};

/// Of one agent. Every request counts, the handshake too.
const CALLS_A_MINUTE: usize = 60;
const MINUTE: Duration = Duration::from_secs(60);
pub(super) const MAX_BODY: usize = 64 * 1024;
const BODY_LIMIT: Duration = Duration::from_secs(30);
/// Of the id of a JSON-RPC request.
const MAX_ID: usize = 128;

/// Who calls a tool.
#[derive(Debug, Clone)]
pub(crate) struct Caller {
    pub(crate) agent: String,
    pub(crate) scope: Scope,
    pub(crate) peer: SocketAddr,
}

/// What the guard keeps between requests.
#[derive(Clone, Default)]
pub(super) struct Guard {
    calls: Calls,
    denied: Throttle,
    users_unreadable: Throttle,
    limited: Throttle,
}

/// The times of the calls of the last minute, by agent.
#[derive(Clone, Default)]
pub(super) struct Calls(Arc<Mutex<HashMap<String, VecDeque<Instant>>>>);

impl Calls {
    /// Counts a call, or says how long to wait. A refused call does not count.
    fn take(&self, agent: &str, now: Instant) -> Result<(), Duration> {
        let mut all = lock(&self.0);
        // Also forgets agents that are gone, so that names do not pile up.
        all.retain(|_, calls| {
            while calls.front().is_some_and(|at| now - *at >= MINUTE) {
                calls.pop_front();
            }
            !calls.is_empty()
        });
        let calls = all.entry(agent.to_owned()).or_default();
        match calls.front() {
            Some(first) if calls.len() >= CALLS_A_MINUTE => Err(MINUTE - (now - *first)),
            _ => {
                calls.push_back(now);
                Ok(())
            }
        }
    }
}

/// Whether the body is one JSON-RPC message whose id can be written into a line of the log.
fn plain_id(body: &[u8]) -> bool {
    /// Derived, so that a second `id` is an error: nothing behind may see another one.
    #[derive(Deserialize)]
    struct Message {
        #[serde(default)]
        id: Value,
    }
    // An array would be taken as the fields of `Message`.
    body.trim_ascii_start().starts_with(b"{")
        && serde_json::from_slice(body).is_ok_and(|Message { id }| match id {
            Value::Null | Value::Number(_) => true,
            Value::String(id) => id.len() <= MAX_ID && !id.chars().any(char::is_control),
            _ => false,
        })
}

/// The agent of the token, while the Engineer who made it is still one, with the same account.
/// Reads two files.
fn agent_of(state: &AppState, token: &str, unreadable: &Throttle) -> Option<Agent> {
    let agent = state.agents().find(token)?;
    let creator = state.users().get(&agent.created_by).inspect_err(|e| {
        if unreadable.ready() {
            tracing::error!("no agent is let in: {e}");
        }
    });
    let engineer = creator.ok()?.is_some_and(|user| {
        user.role == Role::Engineer && user.instance() == agent.creator_instance
    });
    engineer.then_some(agent)
}

/// Refuses a request of a known agent, with a line that holds no text of the request.
fn refused(agent: &str, status: StatusCode, code: &str) -> Response {
    tracing::warn!(agent = %agent, code = %code, "refused a request of an agent");
    refuse(status, code)
}

pub(super) fn refuse(status: StatusCode, code: &str) -> Response {
    (status, Json(serde_json::json!({ "code": code }))).into_response()
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let (scheme, token) = single(headers, header::AUTHORIZATION)?.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then_some(token)
}

/// The request with its body read and a [`Caller`] in its extensions, or the answer that
/// refuses it. The token is taken out, so that nothing behind can log it.
pub(super) async fn admit(
    state: &AppState,
    guard: &Guard,
    peer: SocketAddr,
    request: Request,
) -> Result<axum::http::Request<Bytes>, Response> {
    if !state.tls() && !peer.ip().to_canonical().is_loopback() {
        return Err(refuse(StatusCode::FORBIDDEN, "tls_required"));
    }
    let (mut parts, body) = request.into_parts();
    let token = bearer(&parts.headers).map(str::to_owned);
    let (shared, unreadable) = (state.clone(), guard.users_unreadable.clone());
    let found = task::spawn_blocking(move || {
        token.and_then(|token| agent_of(&shared, &token, &unreadable))
    })
    .await;
    let Ok(Some(agent)) = found else {
        if guard.denied.ready() {
            state.audit(UNKNOWN, "agent-auth", "denied", peer);
        }
        let mut response = refuse(StatusCode::UNAUTHORIZED, "bad_token");
        let value = header::HeaderValue::from_static("Bearer");
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, value);
        return Err(response);
    };
    if let Err(wait) = guard.calls.take(&agent.name, Instant::now()) {
        if guard.limited.ready() {
            tracing::warn!(agent = %agent.name, "an agent calls too often");
        }
        let mut response = refuse(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
        let seconds = wait.as_millis().div_ceil(1000) as u64;
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, seconds.into());
        return Err(response);
    }
    parts.headers.remove(header::AUTHORIZATION);
    parts.headers.remove(header::COOKIE);
    parts.extensions.insert(Caller {
        agent: agent.name.clone(),
        scope: agent.scope,
        peer,
    });
    // The extensions carry the route's body limit.
    let limited = Request::from_parts(parts.clone(), Body::new(body));
    let body = match timeout(BODY_LIMIT, Bytes::from_request(limited, &())).await {
        Ok(Ok(body)) => body,
        Ok(Err(rejected)) if rejected.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            let status = StatusCode::PAYLOAD_TOO_LARGE;
            return Err(refused(&agent.name, status, "too_large"));
        }
        _ => {
            return Err(refused(&agent.name, StatusCode::BAD_REQUEST, "bad_request"));
        }
    };
    // Only `POST` carries a message; `rmcp` answers the other methods with 405.
    if parts.method == Method::POST && !plain_id(&body) {
        return Err(refused(&agent.name, StatusCode::BAD_REQUEST, "bad_request"));
    }
    Ok(axum::http::Request::from_parts(parts, body))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_minute_after_a_call_its_place_is_free_again() {
        let calls = Calls::default();
        let start = Instant::now();
        for n in 0..CALLS_A_MINUTE {
            let at = start + Duration::from_millis(n as u64);
            calls.take("a", at).unwrap();
        }
        let soon = start + Duration::from_secs(59);
        assert_eq!(calls.take("a", soon), Err(Duration::from_secs(1)));
        calls.take("b", soon).unwrap();
        calls.take("a", start + MINUTE).unwrap();
        assert!(calls.take("a", start + MINUTE).is_err());
        calls.take("b", start + 3 * MINUTE).unwrap();
        assert_eq!(lock(&calls.0).len(), 1);
    }
}
