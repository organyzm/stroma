// SPDX-License-Identifier: AGPL-3.0-or-later
//! `GET /_stroma/v0/actions` (the catalog) and `POST /_stroma/v0/actions/{name}`
//! (a call through the single write path, as the session's actor).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use stroma_actions::{CallOutcome, CallRequest};

use super::{actor, actor_for, call_status, input_of};
use crate::ApiState;

pub async fn list(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(r) = actor(&state, &headers) {
        return r;
    }
    let actions: Vec<Value> = state
        .pipeline
        .catalog()
        .list()
        .map(|d| {
            json!({ "name": d.name, "version": d.version, "summary": d.summary,
                    "mutates": d.mutates, "input_schema": d.input_schema })
        })
        .collect();
    Json(json!({ "actions": actions })).into_response()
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
