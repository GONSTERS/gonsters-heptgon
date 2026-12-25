//! The read tools (FR-A01). They ask what the routes of the pages ask, and no answer is larger
//! than [`MAX_ANSWER`].

use axum::body::Bytes;
use axum::http::StatusCode;
use heptgon_api::{
    ConnectionReport, ConnectionValues, EventPage, EventRecord, MAX_VALUES_LIMIT, Report,
    ValuesQuery,
};
use heptgon_core::names::Segment;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};

use crate::daemon::DaemonError;
use crate::server::{AppState, values_path};

/// Of a whole answer on the wire.
const MAX_ANSWER: usize = 256 * 1024;
/// The rest of an answer: what surrounds its lists.
const ENVELOPE: usize = 4 * 1024;
/// Events of one connection in a diagnosis, the newest.
const DIAGNOSED_EVENTS: usize = 20;
const OPERATIONS: &str = include_str!("../../../../docs/operations.md");
const RUNBOOK: &str = "## Connectors in operation";

/// The `code` of a tool error.
type Code = &'static str;

/// What is left of an answer. `rmcp` sends the JSON twice, the second time as a string.
struct Budget(usize);

impl Budget {
    fn new() -> Self {
        Self(MAX_ANSWER - ENVELOPE)
    }

    fn take(&mut self, json: &str) -> bool {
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
            taken.push(serde_json::from_str(&text).map_err(|_| "daemon_invalid")?);
        }
        Ok((taken, false))
    }
}

async fn fetch(state: &AppState, path: &str) -> Result<Bytes, Code> {
    match state.daemon().get(path).await {
        Ok(answer) if answer.status == StatusCode::OK => Ok(answer.body),
        Ok(answer) if answer.status == StatusCode::NOT_FOUND => Err("not_found"),
        Ok(answer) if answer.status == StatusCode::BAD_REQUEST => Err("bad_arguments"),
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
