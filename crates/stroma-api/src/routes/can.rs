// SPDX-License-Identifier: AGPL-3.0-or-later
//! `GET /_stroma/v0/can?user=<@id or localpart>&permission=<p>&node=<ref>`:
//! whether a person holds a permission on a node, and why (the path the
//! right comes from, or what is missing). `user` defaults to the caller; a
//! localpart is completed with the caller's server. The node must be visible
//! to the caller.

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use stroma_graph::UserId;
use stroma_graph::ids::check_ref_text;
use stroma_graph::ports::store::resolve_text;

use super::{actor, error, store_error};
use crate::ApiState;

#[derive(Debug, Deserialize)]
pub struct CanQuery {
    pub user: Option<String>,
    pub permission: String,
    pub node: String,
}

pub async fn can(
    State(state): State<ApiState>,
    Query(q): Query<CanQuery>,
    headers: HeaderMap,
) -> Response {
    let who = match actor(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let user = match q.user.as_deref() {
        None | Some("") => who.user.clone(),
        Some(u) if u.starts_with('@') => match UserId::parse(u) {
            Ok(u) => u,
            Err(e) => return error(StatusCode::BAD_REQUEST, "invalid_input", e.to_string()),
        },
        Some(local) => match UserId::parse(&format!("@{local}:{}", who.user.server_name())) {
            Ok(u) => u,
            Err(e) => return error(StatusCode::BAD_REQUEST, "invalid_input", e.to_string()),
        },
    };
    if let Err(e) = check_ref_text(&q.node) {
        return error(StatusCode::BAD_REQUEST, "invalid_input", e.to_string());
    }
    let resolved = async {
        let mut tx = state.store.begin().await?;
        let out = resolve_text(tx.as_mut(), &q.node).await?;
        tx.rollback().await?;
        Ok::<_, stroma_graph::ports::store::StoreError>(out)
    }
    .await;
    let key = match resolved {
        Ok(Some(res)) => res.key,
        Ok(None) => {
            return error(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("no space {}", q.node),
            );
        }
        Err(e) => return store_error(&e),
    };
    match state
        .access
        .visible(&who.user, std::slice::from_ref(&key))
        .await
    {
        Ok(seen) if seen.contains(&key) => {}
        Ok(_) => {
            return error(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("no space {}", q.node),
            );
        }
        Err(e) => return error(StatusCode::SERVICE_UNAVAILABLE, "access", e.to_string()),
    }
    match state.access.explain(&user, &q.permission, &key).await {
        Ok(ex) => Json(json!({
            "user": user.as_str(),
            "permission": q.permission,
            "node": key.as_str(),
            "allowed": ex.allowed,
            "reason": ex.reason,
            "path": ex.path,
        }))
        .into_response(),
        Err(e) => error(StatusCode::SERVICE_UNAVAILABLE, "access", e.to_string()),
    }
}
