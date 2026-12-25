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
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use tokio::task;
use tokio::time::{Instant, timeout};

use crate::agents::Scope;
use crate::server::{AppState, lock, single};

/// Of one agent. Every request counts, the handshake too.
const CALLS_A_MINUTE: usize = 60;
const MINUTE: Duration = Duration::from_secs(60);
pub(super) const MAX_BODY: usize = 64 * 1024;
const BODY_LIMIT: Duration = Duration::from_secs(30);

/// Who calls a tool.
#[derive(Debug, Clone)]
#[allow(dead_code)] // Read by the tools that follow.
pub(crate) struct Caller {
    pub(crate) agent: String,
    pub(crate) scope: Scope,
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
    calls: &Calls,
    peer: SocketAddr,
    request: Request,
) -> Result<axum::http::Request<Bytes>, Response> {
    if !state.tls() && !peer.ip().to_canonical().is_loopback() {
        return Err(refuse(StatusCode::FORBIDDEN, "tls_required"));
    }
    let (mut parts, body) = request.into_parts();
    let token = bearer(&parts.headers).map(str::to_owned);
    let agents = state.agents().clone();
    // Reads a file.
    let found = task::spawn_blocking(move || token.and_then(|token| agents.find(&token))).await;
    let Ok(Some(agent)) = found else {
        let mut response = refuse(StatusCode::UNAUTHORIZED, "bad_token");
        let value = header::HeaderValue::from_static("Bearer");
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, value);
        return Err(response);
    };
    if let Err(wait) = calls.take(&agent.name, Instant::now()) {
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
        agent: agent.name,
        scope: agent.scope,
    });
    // The extensions carry the route's body limit.
    let limited = Request::from_parts(parts.clone(), Body::new(body));
    let body = match timeout(BODY_LIMIT, Bytes::from_request(limited, &())).await {
        Ok(Ok(body)) => body,
        Ok(Err(rejected)) if rejected.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return Err(refuse(StatusCode::PAYLOAD_TOO_LARGE, "too_large"));
        }
        _ => return Err(refuse(StatusCode::BAD_REQUEST, "bad_request")),
    };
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
