//! The first config of an install, from a form (FR-U07, ADR-0031). The daemon does not run yet,
//! so its parser is the only check, and no secret reference is accepted.

use std::fmt::Write as _;
use std::io;

use axum::http::StatusCode;
use heptgon_config::{Change, Config, ConfigError, EditError, ItemKind, secret_references};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::apply;
use crate::server::Unusable;
use crate::store::{Store, StoreError, sha256};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FirstRun {
    node: Node,
    sink: Value,
    connection: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    id: String,
    enterprise: String,
    site: String,
    hierarchy: Vec<String>,
}

#[derive(Serialize)]
pub(crate) struct Created {
    sha256: String,
}

fn not_empty() -> Unusable {
    Unusable {
        status: StatusCode::CONFLICT,
        ..Unusable::new("not_empty", "there is a config already")
    }
}

fn invalid(error: ConfigError) -> Unusable {
    Unusable {
        diagnostics: apply::unreadable(error).diagnostics,
        ..Unusable::new("invalid", "the config is not valid")
    }
}

/// The `node:` block, then the sink and the connection as the forms add them.
fn text(run: FirstRun) -> Result<String, Unusable> {
    // A JSON string is a YAML string, so nothing typed can add a key.
    let node = run.node;
    let mut text = String::from("node:\n");
    for (key, value) in [
        ("id", Value::from(node.id)),
        ("enterprise", Value::from(node.enterprise)),
        ("site", Value::from(node.site)),
        ("hierarchy", Value::from(node.hierarchy)),
    ] {
        let _ = writeln!(text, "  {key}: {value}");
    }
    for (kind, value) in [
        (ItemKind::Sink, run.sink),
        (ItemKind::Connection, run.connection),
    ] {
        let change = Change::Add { kind, value };
        text = heptgon_config::change(&text, &change).map_err(|e| match e {
            EditError::Unparsable(cause) => invalid(cause),
            e => Unusable::edit(e),
        })?;
    }
    Ok(text)
}

/// Writes the first config file, once.
pub(crate) fn create(store: &Store, run: FirstRun) -> Result<Created, Unusable> {
    // Before the checks, so that a page that is late is told so. `Store::create` decides.
    if !store.is_empty() {
        return Err(not_empty());
    }
    let text = text(run)?;
    let references = secret_references(&text).map_err(invalid)?;
    if !references.is_empty() {
        return Err(Unusable {
            references: references.into_iter().collect(),
            ..Unusable::new("new_secret_reference", "no secret can be named yet")
        });
    }
    Config::parse(&text).map_err(invalid)?;
    match store.create(&text) {
        Ok(()) => Ok(Created {
            sha256: sha256(&text),
        }),
        Err(StoreError::Io(e)) if e.kind() == io::ErrorKind::AlreadyExists => Err(not_empty()),
        Err(StoreError::NotManaged) => Err(not_empty()),
        Err(StoreError::TooLarge) => Err(Unusable {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            ..Unusable::new("too_large", StoreError::TooLarge)
        }),
        Err(e) => {
            tracing::error!("request failed: {e}");
            Err(Unusable {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                ..Unusable::new("internal", "the config could not be written")
            })
        }
    }
}
