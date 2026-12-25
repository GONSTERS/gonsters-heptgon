//! `check_change` and `propose_change` (FR-A02): nothing here writes the config.

use heptgon_config::{Config, items};
use serde_json::{Map, Value, json};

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
    let change = proposals::change(raw).ok_or("bad_arguments")?;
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
            let edited = proposals::edited(&old, &change);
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

async fn check(
    state: &AppState,
    caller: &Caller,
    arguments: Map<String, Value>,
) -> Result<Value, Code> {
    if caller.scope != Scope::Propose {
        return Err("scope");
    }
    let raw = match arguments.get("change") {
        Some(change) if arguments.len() == 1 => change,
        _ => return Err("bad_arguments"),
    };
    let done = checked(state, raw).await?;
    let ok = passes(&done.check);
    let mut budget = Budget::new();
    let mut truncated = false;
    let mut fit = |mut value: Value| {
        userinfo_free(&mut value);
        let fits = budget.take(&value.to_string());
        truncated |= !fits;
        if fits { value } else { Value::Null }
    };
    let id = raw["id"].as_str().filter(|_| raw["op"] != "add");
    let before = id.and_then(|id| entry(&done.old, raw, id));
    let before = fit(before.unwrap_or_default());
    let id = raw.pointer("/value/id").and_then(Value::as_str);
    let after = id.and_then(|id| entry(&done.new, raw, id));
    let after = fit(after.unwrap_or_default());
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
    let (Some(change), Some(Value::String(reason)), 2) = (
        arguments.remove("change"),
        arguments.remove("reason"),
        arguments.len() + 2,
    ) else {
        return Err("bad_arguments");
    };
    if !proposals::valid_reason(&reason) {
        return Err("bad_arguments");
    }
    let done = checked(state, &change).await?;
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

/// A task, so that a check is audited also when the client leaves.
pub(super) async fn check_change(
    state: &AppState,
    caller: &Caller,
    arguments: Map<String, Value>,
) -> Result<Value, Code> {
    let (state, caller) = (state.clone(), caller.clone());
    let checking = tokio::spawn(async move {
        let outcome = check(&state, &caller, arguments).await;
        audit(&state, &caller, "agent-check", &outcome);
        outcome
    });
    checking.await.map_err(|_| "internal")?
}

/// As [`check_change`]: what is stored is also audited.
pub(super) async fn propose_change(
    state: &AppState,
    caller: &Caller,
    arguments: Map<String, Value>,
) -> Result<Value, Code> {
    let (state, caller) = (state.clone(), caller.clone());
    let proposing = tokio::spawn(async move {
        let outcome = propose(&state, &caller, arguments).await;
        audit(&state, &caller, "agent-propose", &outcome);
        outcome
    });
    proposing.await.map_err(|_| "internal")?
}
