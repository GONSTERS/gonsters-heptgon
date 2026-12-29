//! The read tools (FR-A01). They ask what the routes of the pages ask, and no answer is larger
//! than [`MAX_ANSWER`]. `test_read` and `browse_source` ask the daemon to read the source of a
//! saved connection: southbound stays read-only (FR-M07).

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::http::StatusCode;
use heptgon_api::{
    BrowseResult, ConnectionReport, ConnectionValues, EventPage, EventRecord, MAX_TEST_READ_POINTS,
    MAX_VALUES_LIMIT, Report, TestReadRequest, TestReadResult, ValuesQuery,
};
use heptgon_core::names::Segment;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use tokio::sync::OwnedMutexGuard;
use tokio::time::Instant;

use super::guard::Caller;
use crate::daemon::{Answer, DaemonError};
use crate::proposals::query_with_key;
use crate::server::{AppState, values_path};

/// Of a whole answer on the wire.
const MAX_ANSWER: usize = 256 * 1024;
/// The rest of an answer: what surrounds its lists.
const ENVELOPE: usize = 4 * 1024;
/// Events of one connection in a diagnosis, the newest.
const DIAGNOSED_EVENTS: usize = 20;
/// Between two test reads or browses, of all agents together.
const SOURCE_GAP: Duration = Duration::from_secs(1);
const OPERATIONS: &str = include_str!("../../../../docs/operations.md");
const RUNBOOK: &str = "## Connectors in operation";

/// The `code` of a tool error.
type Code = &'static str;

/// What is left of an answer. `rmcp` sends the JSON twice, the second time as a string.
pub(super) struct Budget(usize);

impl Budget {
    pub(super) fn new() -> Self {
        Self(MAX_ANSWER - ENVELOPE)
    }

    pub(super) fn take(&mut self, json: &str) -> bool {
        let escaped = json.bytes().filter(|b| matches!(b, b'"' | b'\\')).count();
        let cost = 2 * json.len() + escaped + 2;
        let fits = cost <= self.0;
        if fits {
            self.0 -= cost;
        }
        fits
    }

    /// The first of `items` that fit, and whether some are left out.
    fn fill<T: Serialize>(
        &mut self,
        items: impl IntoIterator<Item = T>,
    ) -> Result<(Vec<Value>, bool), Code> {
        let mut taken = Vec::new();
        for item in items {
            let text = serde_json::to_string(&item).map_err(|_| "daemon_invalid")?;
            if !self.take(&text) {
                return Ok((taken, true));
            }
            let mut item = serde_json::from_str(&text).map_err(|_| "daemon_invalid")?;
            scrub(&mut item);
            taken.push(item);
        }
        Ok((taken, false))
    }
}

/// Takes `user:password@` out of every URL in a text: a connection URL may carry one, and a
/// device may say it back. Never longer than before, so a budget still holds.
// The config check refuses userinfo in the URLs of the file; this is for other text, such as
// an error of a broker. There a password with an unencoded `/`, `?`, `#` or space is not found.
fn without_userinfo(text: &str) -> String {
    let mut parts = text.split("://");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let end = part
            .find(|c: char| matches!(c, '/' | '?' | '#') || c.is_whitespace())
            .unwrap_or(part.len());
        let host = part[..end].rfind('@').map_or(0, |at| at + 1);
        out.push_str("://");
        out.push_str(&part[host..]);
    }
    out
}

fn scrub(value: &mut Value) {
    match value {
        Value::String(text) if text.contains("://") => *text = without_userinfo(text),
        Value::Array(items) => items.iter_mut().for_each(scrub),
        Value::Object(fields) => fields.values_mut().for_each(scrub),
        _ => {}
    }
}

/// [`scrub`] for text of the config file, which the daemon has not refused: also a password
/// with a `/`, `?`, `#` or space in it goes, and with it whatever else is before the last `@`.
/// So does a query, which may hold a key.
pub(super) fn userinfo_free(value: &mut Value) {
    match value {
        Value::String(text) => {
            if let Some((scheme, rest)) = text.split_once("://")
                && let Some((_, host)) = rest.rsplit_once('@')
            {
                *text = format!("{scheme}://{host}");
            }
            if let Some(at) = query_with_key(text) {
                text.truncate(at + 1);
                text.push_str("...");
            }
        }
        Value::Array(items) => items.iter_mut().for_each(userinfo_free),
        Value::Object(fields) => fields.values_mut().for_each(userinfo_free),
        _ => {}
    }
}

async fn fetch(state: &AppState, path: &str) -> Result<Bytes, Code> {
    body_of(state.daemon().get(path).await)
}

/// The body of a 200. Of anything else only a code: the daemon's message is not passed on.
fn body_of(answer: Result<Answer, DaemonError>) -> Result<Bytes, Code> {
    match answer {
        Ok(answer) if answer.status == StatusCode::OK => Ok(answer.body),
        Ok(answer) if answer.status == StatusCode::NOT_FOUND => Err("not_found"),
        Ok(answer) if answer.status == StatusCode::BAD_REQUEST => Err("bad_arguments"),
        Ok(answer) if answer.status == StatusCode::TOO_MANY_REQUESTS => Err("rate_limited"),
        Ok(answer) if answer.status == StatusCode::NOT_IMPLEMENTED => Err("not_supported"),
        Ok(answer) if answer.status == StatusCode::BAD_GATEWAY => Err("source_error"),
        Ok(_) | Err(DaemonError::Refused) => Err("daemon_refused"),
        Err(DaemonError::Unreachable) => Err("daemon_unreachable"),
        Err(DaemonError::Invalid) => Err("daemon_invalid"),
    }
}

/// Through the type, so that only known fields go on.
async fn typed<T: DeserializeOwned>(state: &AppState, path: &str) -> Result<T, Code> {
    serde_json::from_slice(&fetch(state, path).await?).map_err(|_| "daemon_invalid")
}

async fn report(state: &AppState) -> Result<Report, Code> {
    typed(state, "/v1/status").await
}

/// The outputs that fit, their errors apart: that text is the broker's.
struct Outputs {
    sinks: Vec<Value>,
    errors: Map<String, Value>,
    truncated: bool,
}

fn outputs(budget: &mut Budget, report: &mut Report) -> Result<Outputs, Code> {
    let sinks = std::mem::take(&mut report.sinks);
    let (mut sinks, truncated) = budget.fill(sinks)?;
    let errors = sinks
        .iter_mut()
        .filter_map(|sink| {
            let error = sink.get_mut("last_error")?.take();
            let id = sink["id"].as_str()?.to_owned();
            sink.as_object_mut()?.remove("last_error");
            (!error.is_null()).then_some((id, error))
        })
        .collect();
    Ok(Outputs {
        sinks,
        errors,
        truncated,
    })
}

pub(super) async fn status(state: &AppState) -> Result<Value, Code> {
    let mut report = report(state).await?;
    let mut budget = Budget::new();
    let Outputs {
        sinks,
        errors,
        mut truncated,
    } = outputs(&mut budget, &mut report)?;
    let (connections, cut) = budget.fill(std::mem::take(&mut report.connections))?;
    truncated |= cut;
    let mut status = serde_json::to_value(report).map_err(|_| "daemon_invalid")?;
    status["connections"] = connections.into();
    status["sinks"] = sinks.into();
    Ok(json!({
        "status": status,
        "truncated": truncated,
        "untrusted": { "sink_errors": errors },
    }))
}

pub(super) async fn list_connections(state: &AppState) -> Result<Value, Code> {
    let connections = report(state).await?.connections;
    let total = connections.len();
    let (connections, truncated) = Budget::new().fill(connections)?;
    Ok(json!({ "connections": connections, "total": total, "truncated": truncated }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OneConnection {
    id: String,
}

fn parsed<T: DeserializeOwned>(arguments: Map<String, Value>) -> Result<T, Code> {
    serde_json::from_value(arguments.into()).map_err(|_| "bad_arguments")
}

/// The rule for ids in the config, which leaves nothing that has a meaning in a path.
fn id_of(id: &str) -> Result<(), Code> {
    Segment::new(id).map(drop).map_err(|_| "not_found")
}

async fn find(state: &AppState, id: &str) -> Result<ConnectionReport, Code> {
    id_of(id)?;
    let connections = report(state).await?.connections;
    connections
        .into_iter()
        .find(|c| c.id == id)
        .ok_or("not_found")
}

pub(super) async fn get_connection(
    state: &AppState,
    arguments: Map<String, Value>,
) -> Result<Value, Code> {
    let OneConnection { id } = parsed(arguments)?;
    Ok(json!({ "connection": find(state, &id).await? }))
}

pub(super) async fn list_outputs(state: &AppState) -> Result<Value, Code> {
    let mut report = report(state).await?;
    let total = report.sinks.len();
    let Outputs {
        sinks,
        errors,
        truncated,
    } = outputs(&mut Budget::new(), &mut report)?;
    Ok(json!({
        "outputs": sinks,
        "total": total,
        "truncated": truncated,
        "untrusted": { "sink_errors": errors },
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Values {
    id: String,
    q: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
}

pub(super) async fn read_values(
    state: &AppState,
    arguments: Map<String, Value>,
) -> Result<Value, Code> {
    let arguments: Values = parsed(arguments)?;
    id_of(&arguments.id)?;
    let default = ValuesQuery::default();
    let query = ValuesQuery {
        q: arguments.q.unwrap_or(default.q),
        offset: arguments.offset.unwrap_or(default.offset),
        limit: arguments.limit.unwrap_or(default.limit),
    };
    if !(1..=MAX_VALUES_LIMIT).contains(&query.limit) {
        return Err("bad_arguments");
    }
    let path = values_path(&arguments.id, &query).ok_or("bad_arguments")?;
    let page: ConnectionValues = typed(state, &path).await?;
    let (values, truncated) = Budget::new().fill(page.values)?;
    Ok(json!({
        "connection": page.connection,
        "now": page.now,
        "total": page.total,
        "offset": query.offset,
        "truncated": truncated,
        "untrusted": { "values": values },
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Events {
    #[serde(default)]
    after: u64,
}

async fn events(state: &AppState, after: u64) -> Result<EventPage, Code> {
    typed(state, &format!("/v1/events?after={after}")).await
}

pub(super) async fn list_events(
    state: &AppState,
    arguments: Map<String, Value>,
) -> Result<Value, Code> {
    let Events { after } = parsed(arguments)?;
    let page = events(state, after).await?;
    let (events, truncated) = Budget::new().fill(page.events)?;
    Ok(json!({
        "epoch": page.epoch,
        "now": page.now,
        "oldest": page.oldest,
        "events": events,
        "truncated": truncated,
    }))
}

/// `GET /v1/config`, its lists left as text until it is known how much of them fits.
#[derive(Deserialize)]
struct Running<'a> {
    #[serde(borrow)]
    node: &'a RawValue,
    #[serde(borrow)]
    sinks: Vec<&'a RawValue>,
    #[serde(borrow)]
    connections: Vec<Connection<'a>>,
}

#[derive(Deserialize, Serialize)]
struct Connection<'a> {
    #[serde(borrow, skip_serializing)]
    points: Vec<&'a RawValue>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

/// The config that runs. The daemon puts references where secrets are, never their values.
pub(super) async fn get_config(state: &AppState) -> Result<Value, Code> {
    let body = fetch(state, "/v1/config").await?;
    let config: Running<'_> = serde_json::from_slice(&body).map_err(|_| "daemon_invalid")?;
    let mut budget = Budget::new();
    let (node, mut truncated) = budget.fill([config.node])?;
    let (sinks, cut) = budget.fill(config.sinks)?;
    truncated |= cut;
    let mut connections = Vec::new();
    for connection in config.connections {
        let (mut head, cut) = budget.fill([&connection])?;
        let Some(mut head) = head.pop().filter(|_| !cut) else {
            truncated = true;
            break;
        };
        let (points, cut) = budget.fill(connection.points)?;
        head["points"] = points.into();
        connections.push(head);
        if cut {
            truncated = true;
            break;
        }
    }
    Ok(json!({
        "truncated": truncated,
        "untrusted": { "config": {
            "node": node.first(),
            "sinks": sinks,
            "connections": connections,
        }},
    }))
}

pub(super) fn get_config_schema() -> Result<Value, Code> {
    let schema: Value =
        serde_json::from_str(&heptgon_config::json_schema()).map_err(|_| "internal")?;
    Ok(json!({ "schema": schema }))
}

/// The section of the operations guide about a source that is away, up to the next heading.
fn runbook() -> &'static str {
    let section = OPERATIONS.find(RUNBOOK).map_or("", |at| &OPERATIONS[at..]);
    let end = section
        .get(RUNBOOK.len()..)
        .and_then(|rest| rest.find("\n#"))
        .map_or(section.len(), |at| RUNBOOK.len() + at);
    section[..end].trim_end()
}

pub(super) async fn diagnose_connection(
    state: &AppState,
    arguments: Map<String, Value>,
) -> Result<Value, Code> {
    let OneConnection { id } = parsed(arguments)?;
    let connection = find(state, &id).await?;
    let mut events: Vec<EventRecord> = events(state, 0).await?.events;
    events.retain(|e| e.kind == "connection" && e.target == id);
    events.drain(..events.len().saturating_sub(DIAGNOSED_EVENTS));
    Ok(json!({
        "connection": connection,
        "events": events,
        "runbook": { "source": "docs/operations.md", "text": runbook() },
    }))
}

/// The turn of a test read or browse: one at a time for all agents, and one a second.
#[derive(Clone, Default)]
pub(super) struct Turn(Arc<tokio::sync::Mutex<Option<Instant>>>);

impl Turn {
    fn take(&self) -> Result<OwnedMutexGuard<Option<Instant>>, Code> {
        let taken = Arc::clone(&self.0).try_lock_owned();
        let mut last = taken.map_err(|_| "rate_limited")?;
        if last.is_some_and(|at| at.elapsed() < SOURCE_GAP) {
            return Err("rate_limited");
        }
        *last = Some(Instant::now());
        Ok(last)
    }
}

/// The arguments of `test_read`. A saved connection only: no field can name an address or hold
/// a config.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Points {
    id: String,
    #[serde(default)]
    points: Vec<String>,
}

/// What to ask of a source.
enum Asked {
    TestRead(Vec<String>),
    Browse,
}

async fn ask(state: &AppState, id: &str, asked: Asked) -> Result<Value, Code> {
    let daemon = state.daemon();
    let path = format!("/v1/connections/{id}");
    let (field, (items, truncated), total) = match asked {
        Asked::TestRead(points) => {
            let body = serde_json::to_vec(&TestReadRequest { points }).map_err(|_| "internal")?;
            let path = format!("{path}/test-read");
            let body = body_of(daemon.post_draft(&path, body.into()).await)?;
            let read: TestReadResult =
                serde_json::from_slice(&body).map_err(|_| "daemon_invalid")?;
            let total = read.results.len();
            ("results", Budget::new().fill(read.results)?, total)
        }
        Asked::Browse => {
            let body = body_of(daemon.browse(&format!("{path}/browse")).await)?;
            let found: BrowseResult =
                serde_json::from_slice(&body).map_err(|_| "daemon_invalid")?;
            let total = found.nodes.len();
            ("nodes", Budget::new().fill(found.nodes)?, total)
        }
    };
    Ok(json!({
        "connection": id,
        "total": total,
        "truncated": truncated,
        "untrusted": { field: items },
    }))
}

/// `test_read`, or `browse_source` if `browse`. Every call is audited with the agent (FR-A04).
pub(super) async fn source(
    state: &AppState,
    turn: &Turn,
    caller: &Caller,
    browse: bool,
    arguments: Map<String, Value>,
) -> Result<Value, Code> {
    let mut action = if browse {
        "agent-browse"
    } else {
        "agent-test-read"
    }
    .to_owned();
    // Only a valid id goes into the audit trail: anything else is text of the request.
    let named = arguments.get("id").and_then(Value::as_str);
    if let Some(id) = named.filter(|id| id_of(id).is_ok()) {
        action = format!("{action}:{id}");
    }
    // No user name has a `:`.
    let actor = format!("agent:{}", caller.agent);
    let peer = caller.peer;
    let checked = if browse {
        parsed(arguments).map(|OneConnection { id }| (id, Asked::Browse))
    } else {
        parsed(arguments).and_then(|Points { id, points }| {
            if points.len() > MAX_TEST_READ_POINTS {
                return Err("bad_arguments");
            }
            Ok((id, Asked::TestRead(points)))
        })
    };
    let ready = checked.and_then(|(id, asked)| {
        id_of(&id)?;
        Ok((id, asked, turn.take()?))
    });
    let (id, asked, one) = match ready {
        Ok(ready) => ready,
        Err(code) => {
            state.audit(&actor, &action, code, peer);
            return Err(code);
        }
    };
    // A task, so that the turn is held as long as the daemon works, also when the client leaves.
    let state = state.clone();
    let asking = tokio::spawn(async move {
        let _one = one;
        let answer = ask(&state, &id, asked).await;
        let result = answer.as_ref().err().copied().unwrap_or("ok");
        state.audit(&actor, &action, result, peer);
        answer
    });
    asking.await.map_err(|_| "internal")?
}
