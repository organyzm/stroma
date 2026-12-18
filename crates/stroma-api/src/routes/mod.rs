// SPDX-License-Identifier: AGPL-3.0-or-later
//! Routes of `/_stroma/v1` (and its alias `/_stroma/v0`) and what they
//! share: the session check and the mapping of call errors to HTTP answers
//! (stable `code`s).

pub mod actions;
pub mod approvals;
pub mod calls;
pub mod can;
pub mod kinds;
pub mod nodes;
pub mod packages;
pub mod preview;
pub mod search;
pub mod tree;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header::AUTHORIZATION};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use stroma_actions::CallError;
use stroma_graph::Actor;
use stroma_graph::ports::store::StoreError;

use crate::{API_PREFIX, API_VERSION, ApiState, openapi, versioned, widgets};

pub fn router(state: ApiState) -> Router {
    let api = Router::new()
        .route("/version", get(version))
        .route("/login/openid", post(login))
        .route("/whoami", get(whoami))
        .route("/kinds", get(kinds::kinds))
        .route("/actions", get(actions::list))
        .route("/actions/{name}", get(actions::one).post(actions::call))
        .route(
            "/action-packages",
            post(packages::upload).layer(axum::extract::DefaultBodyLimit::max(
                stroma_actions::received::MAX_PACKAGE_BYTES + 64 * 1024,
            )),
        )
        .route("/action-widgets/{id}/{*path}", get(packages::widget))
        .route("/preview/{name}", post(preview::preview))
        .route("/nodes/{node}", get(nodes::node))
        .route("/tree", get(tree::tree))
        .route("/search", get(search::search))
        .route("/can", get(can::can).post(can::can_many))
        .route("/approvals", get(approvals::list))
        .route("/approvals/always", get(approvals::always))
        .route("/approvals/{call_id}", get(approvals::one))
        .route("/calls", get(calls::list))
        .route("/calls/{call_id}", get(calls::one))
        .route("/openapi.json", get(openapi::openapi))
        .route("/widgets/tree/{file}", get(widgets::tree_file))
        .route("/widgets/action/{file}", get(widgets::action_file))
        .route(
            "/widgets/action/screens/{file}",
            get(widgets::action_screen),
        )
        .route("/widgets/action/fonts/{file}", get(widgets::action_font))
        .route("/widgets/sdk/{file}", get(widgets::sdk_file))
        .with_state(state);
    versioned(api)
}

/// `GET /version`: the API version and where it lives (no session needed).
async fn version() -> Json<Value> {
    Json(json!({
        "api": API_VERSION,
        "prefix": API_PREFIX,
        "aliases": [crate::API_V0],
        "server": env!("CARGO_PKG_VERSION"),
        "event_ns": stroma_graph::ns::EVENT_NS,
    }))
}

/// A JSON error with a stable code.
pub fn error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (
        status,
        Json(json!({ "code": code, "error": message.into() })),
    )
        .into_response()
}

/// The actor of the request's session, or a 401 answer.
pub fn actor(state: &ApiState, headers: &HeaderMap) -> Result<Actor, Response> {
    let token = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);
    match token.and_then(|t| state.sessions.actor(t)) {
        Some(a) => Ok(a),
        None => Err(error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "sign in first: POST /_stroma/v1/login/openid with a Matrix OpenID token",
        )),
    }
}

/// The actor of the request's session, if that session may call `action`
/// (a bounded token of a capability may call only the actions it lists).
pub fn actor_for(state: &ApiState, headers: &HeaderMap, action: &str) -> Result<Actor, Response> {
    let a = actor(state, headers)?;
    let token = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .unwrap_or_default();
    if state.sessions.allows(token, action) {
        Ok(a)
    } else {
        Err(error(
            StatusCode::FORBIDDEN,
            "out_of_scope",
            format!("this token may not call {action}"),
        ))
    }
}

/// HTTP status and stable code of a call error.
pub fn call_status(e: &CallError) -> (StatusCode, String) {
    match e {
        CallError::UnknownAction(_) => (StatusCode::NOT_FOUND, "unknown_action".into()),
        CallError::InvalidInput(_) => (StatusCode::BAD_REQUEST, "invalid_input".into()),
        CallError::NotFound(_) => (StatusCode::NOT_FOUND, "not_found".into()),
        CallError::KindNotOffered { .. } => (StatusCode::BAD_REQUEST, "kind_not_offered".into()),
        CallError::Refused(_) => (StatusCode::FORBIDDEN, "refused".into()),
        CallError::Unavailable(_) => (StatusCode::CONFLICT, "unavailable".into()),
        CallError::Denied(_) => (StatusCode::FORBIDDEN, "denied".into()),
        CallError::Rule(r) => (StatusCode::CONFLICT, r.code().into()),
        CallError::Store(StoreError::Conflict(_)) => (StatusCode::CONFLICT, "conflict".into()),
        CallError::Store(StoreError::NotFound(_)) => (StatusCode::NOT_FOUND, "not_found".into()),
        CallError::Store(_) => (StatusCode::SERVICE_UNAVAILABLE, "store".into()),
        CallError::Executor(_) => (StatusCode::INTERNAL_SERVER_ERROR, "executor".into()),
    }
}

pub fn store_error(e: &StoreError) -> Response {
    error(StatusCode::SERVICE_UNAVAILABLE, "store", e.to_string())
}

#[derive(Debug, Deserialize)]
pub struct OpenIdLogin {
    pub access_token: String,
    pub matrix_server_name: String,
    #[serde(default)]
    pub token_type: Option<String>,
    #[serde(default)]
    pub expires_in: Option<u64>,
    /// Who the client expects the token to belong to (a widget sends the
    /// `$matrix_user_id` its client gave it): another account is refused.
    #[serde(default)]
    pub user_id: Option<String>,
}

async fn login(State(state): State<ApiState>, Json(body): Json<OpenIdLogin>) -> Response {
    if body.token_type.as_deref().is_some_and(|t| t != "Bearer") {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "token_type must be Bearer",
        );
    }
    match state
        .verifier
        .verify(&body.access_token, &body.matrix_server_name)
        .await
    {
        Ok(user) if body.user_id.as_deref().is_some_and(|u| u != user.as_str()) => {
            tracing::warn!(user = %user, expected = body.user_id.as_deref().unwrap_or_default(),
                "OpenID token of another account refused");
            error(
                StatusCode::UNAUTHORIZED,
                "openid_mismatch",
                format!(
                    "this token belongs to {user}, not to {}: sign in again in your own client",
                    body.user_id.as_deref().unwrap_or_default()
                ),
            )
        }
        Ok(user) => {
            let agent = state.agents.is_agent(&user).await;
            tracing::info!(user = %user, agent, "signed in with OpenID");
            let actor = if agent {
                Actor::agent(user.clone())
            } else {
                Actor::person(user.clone())
            };
            let token = state.sessions.issue(actor);
            Json(json!({
                "token": token,
                "user_id": user.as_str(),
                "expires_in": state.sessions.ttl().as_secs(),
            }))
            .into_response()
        }
        Err(e) => error(StatusCode::UNAUTHORIZED, "openid", e.0),
    }
}

async fn whoami(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    match actor(&state, &headers) {
        Ok(a) => {
            Json(json!({ "user_id": a.user.as_str(), "kind": a.kind.as_str() })).into_response()
        }
        Err(r) => r,
    }
}

/// Body of a call: the input, or `{"input": …}`.
pub fn input_of(body: Value) -> Value {
    match body {
        Value::Object(mut m) if m.len() == 1 && m.contains_key("input") => {
            m.remove("input").unwrap_or(Value::Null)
        }
        other => other,
    }
}
