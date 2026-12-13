// SPDX-License-Identifier: AGPL-3.0-or-later
//! `GET /actions` (the catalog), `GET /actions/{name}` (one action) and
//! `POST /actions/{name}` (a call through the single write path, as the
//! session's actor): the generic call of any action of the catalog, built-in
//! or from a capability.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use stroma_actions::{CallOutcome, CallRequest};

use stroma_actions::ActionDescriptor;

use super::{actor, actor_for, call_status, error, input_of};
use crate::ApiState;

/// The JSON view of an action of the catalog.
pub fn describe(d: &ActionDescriptor) -> Value {
    json!({ "name": d.name, "version": d.version, "summary": d.summary,
            "mutates": d.mutates, "input_schema": d.input_schema,
            "command": d.command, "aliases": d.aliases, "former_names": d.former_ids,
            "label": d.label, "done": d.done,
            "category": d.category.as_str(), "journal": d.journal, "executor": d.kind.as_str(),
            "socle": d.socle, "depends_on": d.depends_on, "args": d.args,
            "targets": d.targets, "widget": d.widget })
}

pub async fn list(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(r) = actor(&state, &headers) {
        return r;
    }
    let actions: Vec<Value> = state
        .pipeline
        .catalog()
        .list()
        .map(|d| describe(&d))
        .collect();
    Json(json!({ "actions": actions })).into_response()
}

pub async fn one(
    State(state): State<ApiState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = actor(&state, &headers) {
        return r;
    }
    match state.pipeline.catalog().get(&name) {
        Some(d) => Json(describe(&d)).into_response(),
        None => error(
            StatusCode::NOT_FOUND,
            "unknown_action",
            format!("no action {name}"),
        ),
    }
}

pub async fn call(
    State(state): State<ApiState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let actor = match actor_for(&state, &headers, &name) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let req = CallRequest {
        actor,
        action: name,
        input: input_of(body),
    };
    match state.pipeline.call(req).await {
        Ok(CallOutcome::Done {
            call_id,
            node,
            changes,
            output,
        }) => Json(json!({
            "status": "done", "call_id": call_id,
            "node": node.map(|n| n.to_string()), "changes": changes, "output": output,
        }))
        .into_response(),
        Ok(CallOutcome::Held { call_id, reason }) => (
            StatusCode::ACCEPTED,
            Json(json!({ "status": "held", "call_id": call_id, "reason": reason })),
        )
            .into_response(),
        Err(f) => {
            let (status, code) = call_status(&f.error);
            (
                status,
                Json(json!({ "status": f.error.status().as_str(), "code": code,
                             "error": f.error.to_string(), "call_id": f.call_id })),
            )
                .into_response()
        }
    }
}
