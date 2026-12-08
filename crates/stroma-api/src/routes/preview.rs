// SPDX-License-Identifier: AGPL-3.0-or-later
//! `POST /_stroma/v0/preview/{name}`: what a call would do (`{ structure,
//! impacts[], gate? }`), exact for the structure (run then rolled back), checked by
//! the Authorizer, never journaled; `gate` says when it would wait for an
//! approval and who would be asked.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use stroma_actions::CallRequest;

use super::{actor_for, call_status, input_of};
use crate::ApiState;

pub async fn preview(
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
    match state.pipeline.preview(req).await {
        Ok(p) => Json(p).into_response(),
        Err(e) => {
            let (status, code) = call_status(&e);
            (
                status,
                Json(json!({ "code": code, "error": e.to_string() })),
            )
                .into_response()
        }
    }
}
