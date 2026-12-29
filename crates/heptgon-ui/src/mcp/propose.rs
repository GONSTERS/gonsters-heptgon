//! `check_change` and `propose_change` (FR-A02): nothing here writes the config.

use heptgon_config::{Config, items};
use serde_json::{Map, Value, json};
use tokio::time::timeout;

use super::CALL_LIMIT;
use super::guard::Caller;
use super::read::{Budget, userinfo_free};
use crate::agents::Scope;
use crate::apply::{self, Refused};
use crate::proposals::{self, AddError};
use crate::server::AppState;

type Code = &'static str;

/// A change that was made on the file as it is, and that the daemon has seen.
struct Checked {
    old: String,
    new: String,
    base_sha256: String,
    check: heptgon_api::ConfigCheck,
}

fn passes(check: &heptgon_api::ConfigCheck) -> bool {
    check.diagnostics.is_empty() && check.refused.is_none()
}

async fn checked(state: &AppState, raw: &Value) -> Result<Checked, Code> {
    let changes = proposals::changes(raw).ok_or("bad_arguments")?;
    // One agent check at a time: the other turns stay free for people.
    let _agent = state.agent_turn().try_acquire().map_err(|_| "busy")?;
    let store = state.store();
    let managed = apply::blocking(store, crate::store::Store::is_managed).await;
    if !managed.map_err(|e| e.code())? {
        return Err(Refused::NotManaged.code());
    }
    let (old, base_sha256) = apply::current(store).await.map_err(|e| e.code())?;
    let (old, edited) = state
        .in_a_turn(move || {
            // What the daemon says about a broken file may quote any part of it.
            Config::parse(&old).map_err(|_| "file_unparsable")?;
            let edited = proposals::edited(&old, &changes);
            Ok::<_, Code>((old, edited?))
        })
        .await
        .ok_or("busy")??;
    if !edited.allowed {
        return Err("secret_rule");
    }
    if edited.text == old {
        return Err("no_change");
    }
    let new = edited.text;
    let check = apply::check(store, state.daemon(), &new).await;
    Ok(Checked {
        old,
        check: check.map_err(|e| e.code())?,
        new,
        base_sha256,
    })
}

/// The entry `id` of the list that `change` is about.
fn entry(text: &str, change: &Value, id: &str) -> Option<Value> {
    let (connections, sinks, _) = items(text).ok()?;
    let list = match change["kind"].as_str()? {
        "sink" => sinks,
        _ => connections,
    };
    list.into_iter().find(|i| i.id == id).map(|i| i.value)
}

/// Takes `change`, one object, or `changes`, a list, out of the arguments. `None` if not exactly
/// one of them is there with its type.
fn requested(arguments: &mut Map<String, Value>) -> Option<Value> {
    match (arguments.remove("change"), arguments.remove("changes")) {
        (Some(change @ Value::Object(_)), None) => Some(change),
        (None, Some(changes @ Value::Array(_))) => Some(changes),
        _ => None,
    }
}

async fn check(
    state: &AppState,
    caller: &Caller,
    arguments: Map<String, Value>,
) -> Result<Value, Code> {
    if caller.scope != Scope::Propose {
        return Err("scope");
    }
    let mut arguments = arguments;
    let raw = match requested(&mut arguments) {
        Some(raw) if arguments.is_empty() => raw,
        _ => return Err("bad_arguments"),
    };
    let done = checked(state, &raw).await?;
    let ok = passes(&done.check);
    let mut budget = Budget::new();
    let mut truncated = false;
    let mut fit = |mut value: Value| {
        userinfo_free(&mut value);
        let fits = budget.take(&value.to_string());
        truncated |= !fits;
        if fits { value } else { Value::Null }
    };
    let before_of = |change: &Value| {
        let id = change["id"].as_str().filter(|_| change["op"] != "add");
        let entry = id.and_then(|id| entry(&done.old, change, id));
        entry.unwrap_or_default()
    };
    let after_of = |change: &Value| {
        let id = change.pointer("/value/id").and_then(Value::as_str);
        let entry = id.and_then(|id| entry(&done.new, change, id));
        entry.unwrap_or_default()
    };
    // One change gives one entry, a list gives a list in its order.
    let (before, after) = match raw.as_array() {
        Some(list) => (
            list.iter().map(before_of).collect(),
            list.iter().map(after_of).collect(),
        ),
        None => (before_of(&raw), after_of(&raw)),
    };
    let before = fit(before);
    let after = fit(after);
    let check = done.check;
    let diagnostics = fit(json!(check.diagnostics));
    let refused = fit(json!(check.refused));
    let ids = fit(json!([check.added, check.removed, check.restarted]));
    Ok(json!({
        "ok": ok,
        "base_sha256": done.base_sha256,
        "added": ids[0],
        "removed": ids[1],
        "restarted": ids[2],
        "truncated": truncated,
        "untrusted": {
            "before": before,
            "after": after,
            "diagnostics": diagnostics,
            "refused": refused,
        },
    }))
}

async fn propose(
    state: &AppState,
    caller: &Caller,
    mut arguments: Map<String, Value>,
) -> Result<Value, Code> {
    if caller.scope != Scope::Propose {
        return Err("scope");
    }
    let (Some(change), Some(Value::String(reason))) =
        (requested(&mut arguments), arguments.remove("reason"))
    else {
        return Err("bad_arguments");
    };
    if !arguments.is_empty() {
        return Err("bad_arguments");
    }
    if !proposals::valid_reason(&reason) {
        return Err("bad_arguments");
    }
    // Only the check is cut at the limit: a store that was begun is waited for, so that the
    // audit line says what became of it.
    let done = limited(checked(state, &change)).await?;
    if !passes(&done.check) {
        return Err("invalid");
    }
    let agent = caller.agent.clone();
    let added = state
        .on_proposals(move |store| store.add(&agent, reason, change, done.base_sha256))
        .await
        .ok_or("internal")?;
    match added {
        Ok(id) => Ok(json!({ "id": id, "state": "open" })),
        Err(AddError::Full) => Err("too_many_proposals"),
        Err(AddError::Io(e)) => {
            tracing::error!("a proposal was not stored: {e}");
            Err("internal")
        }
    }
}

/// Audits what became of a call, with the agent and no text of the request (FR-A04).
fn audit(state: &AppState, caller: &Caller, action: &str, outcome: &Result<Value, Code>) {
    let actor = format!("agent:{}", caller.agent);
    let result = outcome.as_ref().err().copied().unwrap_or("ok");
    state.audit(&actor, action, result, caller.peer);
}

/// `work`, for at most as long as a tool call.
async fn limited<T>(work: impl Future<Output = Result<T, Code>>) -> Result<T, Code> {
    timeout(CALL_LIMIT, work).await.unwrap_or(Err("busy"))
}

/// Runs `work` in a task of its own, so that it is audited also when the client leaves. The
/// shutdown waits for it. It sets no limit: `work` brings its own.
async fn audited(
    state: &AppState,
    caller: &Caller,
    action: &'static str,
    work: impl Future<Output = Result<Value, Code>> + Send + 'static,
) -> Result<Value, Code> {
    let running = state.agent_task().await;
    let (state, caller) = (state.clone(), caller.clone());
    let task = tokio::spawn(async move {
        let _running = running;
        let outcome = work.await;
        audit(&state, &caller, action, &outcome);
        outcome
    });
    task.await.map_err(|_| "internal")?
}

pub(super) async fn check_change(
    state: &AppState,
    caller: &Caller,
    arguments: Map<String, Value>,
) -> Result<Value, Code> {
    let (shared, asking) = (state.clone(), caller.clone());
    let work = async move { limited(check(&shared, &asking, arguments)).await };
    audited(state, caller, "agent-check", work).await
}

/// As [`check_change`]: what is stored is also audited.
pub(super) async fn propose_change(
    state: &AppState,
    caller: &Caller,
    arguments: Map<String, Value>,
) -> Result<Value, Code> {
    let (shared, asking) = (state.clone(), caller.clone());
    let work = async move { propose(&shared, &asking, arguments).await };
    audited(state, caller, "agent-propose", work).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::future::pending;

    use tokio::time::Instant;

    use super::*;
    use crate::settings::Settings;
    use crate::users::UserStore;

    #[tokio::test(start_paused = true)]
    async fn a_task_of_an_agent_ends_at_the_call_limit_and_is_audited() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings {
            listen: "127.0.0.1:0".parse().unwrap(),
            hosts: Vec::new(),
            tls: None,
            api: "127.0.0.1:1".parse().unwrap(),
            token_file: dir.path().join("token"),
            state_dir: dir.path().to_owned(),
            state_dir_from_env: false,
            config_file: dir.path().join("heptgon.yaml"),
            mcp_enabled: true,
            update_url: None,
            fleet: None,
            ldap: None,
            oidc: None,
        };
        let users = UserStore::open(dir.path()).unwrap();
        let state = AppState::new(&settings, users).unwrap();
        let caller = Caller {
            agent: "bot".into(),
            scope: Scope::Propose,
            peer: "127.0.0.1:5".parse().unwrap(),
        };
        let start = Instant::now();
        let done = audited(&state, &caller, "agent-check", limited(pending())).await;
        assert_eq!(done, Err("busy"));
        assert_eq!(start.elapsed(), CALL_LIMIT);
        let entry = ("agent:bot".into(), "agent-check".into(), "busy".into());
        assert_eq!(state.audit_trail(), [entry]);
    }
}
