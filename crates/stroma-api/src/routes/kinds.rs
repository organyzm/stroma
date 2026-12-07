// SPDX-License-Identifier: AGPL-3.0-or-later
//! `GET /_stroma/v0/kinds`: the active kind set.

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};

use super::actor;
use crate::ApiState;

pub async fn kinds(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(r) = actor(&state, &headers) {
        return r;
    }
    Json(state.kinds.kind_set().as_ref().clone()).into_response()
}
