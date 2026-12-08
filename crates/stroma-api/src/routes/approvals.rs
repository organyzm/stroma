// SPDX-License-Identifier: AGPL-3.0-or-later
//! `GET /approvals`: the held calls the person may decide (pending, they were
//! asked or they hold the permission the call waits for); `GET
//! /approvals/{call_id}`: one held call with its history, for who asked it and
//! who may decide it.
//!
//! Deciding is an action, `approval.decide`, sent from the person's own
//! verified device (their encrypted command room): a session (the API) may
//! read here, never decide (stroma-06, rule R3).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use stroma_graph::ports::held::{Approver, HeldCall, HeldState};
use stroma_graph::{Actor, ActorKind};

use super::{actor, error};
use crate::ApiState;

/// How many pending calls are looked at.
const SCAN: u32 = 500;

/// The JSON view of a held call (`node`: `slug~key` when known).
pub async fn view(state: &ApiState, h: &HeldCall) -> Value {
    let node = match &h.node {
        Some(k) => node_id(state, k).await,
        None => None,
    };
    json!({
        "call_id": h.call_id,
        "action": h.action,
        "actor": { "user": h.actor.user.as_str(), "kind": h.actor.kind.as_str() },
        "input": h.input,
        "node": node,
        "by": match &h.by {
            Approver::Permission(p) => json!({ "permission": p }),
            Approver::User(u) => json!({ "user": u.as_str() }),
        },
        "reason": h.reason,
        "state": h.state.as_str(),
        "held_at_ms": h.held_at_ms,
        "expires_at_ms": h.expires_at_ms,
        "decided_by": h.decided_by.as_ref().map(|d| d.user.as_str()),
        "decided_at_ms": h.decided_at_ms,
        "note": h.note,
        "output": h.output,
        "flow": h.flow,
    })
}

async fn node_id(state: &ApiState, key: &stroma_graph::NodeKey) -> Option<String> {
    let mut tx = state.store.begin().await.ok()?;
    let n = tx.node(key).await.ok().flatten();
    let _ = tx.rollback().await;
    n.map(|n| n.id().to_string())
}

/// Whether `who` may decide `h` (never an agent).
pub async fn may_decide(state: &ApiState, who: &Actor, h: &HeldCall) -> bool {
    if who.kind == ActorKind::Agent {
        return false;
    }
    match (&h.by, &h.node) {
        (Approver::User(u), _) => u == &who.user,
        (Approver::Permission(p), Some(node)) => state
            .access
            .explain(&who.user, p, node)
            .await
            .is_ok_and(|e| e.allowed),
        (Approver::Permission(_), None) => false,
    }
}

pub async fn list(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    let who = match actor(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if who.kind == ActorKind::Agent {
        return Json(json!({ "approvals": [] })).into_response();
    }
    let pending = match state
        .pipeline
        .held_calls(&[HeldState::Pending], 0, SCAN)
        .await
    {
        Ok(p) => p,
        Err(e) => return error(StatusCode::SERVICE_UNAVAILABLE, "store", e.to_string()),
    };
    let mut out = Vec::new();
    for h in pending.iter().rev() {
        if h.actor.user != who.user && may_decide(&state, &who, h).await {
            out.push(view(&state, h).await);
        }
    }
    Json(json!({ "approvals": out })).into_response()
}

pub async fn one(
    State(state): State<ApiState>,
    Path(call_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let who = match actor(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let held = match state.pipeline.held_call(&call_id).await {
        Ok(h) => h,
        Err(e) => return error(StatusCode::SERVICE_UNAVAILABLE, "store", e.to_string()),
    };
    let Some(h) = held else {
        return error(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("no held call {call_id}"),
        );
    };
    if h.actor.user != who.user && !may_decide(&state, &who, &h).await {
        return error(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("no held call {call_id}"),
        );
    }
    let history: Vec<Value> = state
        .pipeline
        .held_events(&call_id)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|e| json!({ "at_ms": e.at_ms, "event": e.event, "by": e.by, "detail": e.detail }))
        .collect();
    let mut v = view(&state, &h).await;
    v["history"] = json!(history);
    v["may_decide"] = json!(may_decide(&state, &who, &h).await);
    Json(v).into_response()
}
