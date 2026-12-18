// SPDX-License-Identifier: AGPL-3.0-or-later
//! `GET /approvals`: the held calls the person may decide (pending, they were
//! asked or they hold the permission the call waits for); `GET
//! /approvals/{call_id}`: one held call with its history, for who asked it and
//! who may decide it.
//!
//! Deciding is an action, `approval.decide`, sent from the person's own
//! verified device (their command center): a session (the API) may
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
        "actor": match &h.actor.agent {
            // the agent's own account when an agent asked for the person (her "To validate" says so)
            Some(a) => json!({ "user": h.actor.user.as_str(), "kind": h.actor.kind.as_str(), "agent": a.as_str() }),
            None => json!({ "user": h.actor.user.as_str(), "kind": h.actor.kind.as_str() }),
        },
        "input": h.input,
        "node": node,
        "by": match &h.by {
            Approver::Permission(p) => json!({ "permission": p }),
            Approver::User(u) => json!({ "user": u.as_str() }),
            Approver::Users(l) => json!({ "users": l.iter().map(|u| u.as_str()).collect::<Vec<_>>() }),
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
        // What a decision needs: "device" (a verified device) or "server" (the session is enough).
        "level": h.level.as_str(),
    })
}

async fn node_id(state: &ApiState, key: &stroma_graph::NodeKey) -> Option<String> {
    let mut tx = state.store.begin().await.ok()?;
    let n = tx.node(key).await.ok().flatten();
    let _ = tx.rollback().await;
    n.map(|n| n.id().to_string())
}

/// A call waiting for `who` herself (`by: self`): her own device-only call asked
/// with a session, or her agent's call made for her. Listed although she is
/// its requester (oz-stroma-07): she is the one who decides it.
pub fn waits_for_self(h: &HeldCall, who: &Actor) -> bool {
    who.kind != ActorKind::Agent && matches!(&h.by, Approver::User(u) if u == &who.user)
}

/// Whether `who` may decide `h` (never an agent).
pub async fn may_decide(state: &ApiState, who: &Actor, h: &HeldCall) -> bool {
    if who.kind == ActorKind::Agent {
        return false;
    }
    match (&h.by, &h.node) {
        (Approver::User(u), _) => u == &who.user,
        (Approver::Users(l), _) => l.contains(&who.user),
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
        let listed = if waits_for_self(h, &who) {
            true
        } else {
            h.actor.user != who.user && may_decide(&state, &who, h).await
        };
        if listed {
            out.push(view(&state, h).await);
        }
    }
    Json(json!({ "approvals": out })).into_response()
}

/// `GET /approvals/always` (`?node=<id>`): the person's agreements given for good ("always allow
/// here"), newest first; on that space and the ones above it whose rights reach it when `node` is
/// given. Taken back by the action `approval.forget {id}`.
pub async fn always(
    State(state): State<ApiState>,
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let who = match actor(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if who.kind == ActorKind::Agent {
        return Json(json!({ "always": [] })).into_response();
    }
    let Some(st) = state.pipeline.standings() else {
        return Json(json!({ "always": [] })).into_response();
    };
    let nodes = match q.get("node").map(|n| n.trim()).filter(|n| !n.is_empty()) {
        Some(raw) => {
            let key = {
                let Ok(mut tx) = state.store.begin().await else {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "store",
                        "no store".to_owned(),
                    );
                };
                let k = stroma_graph::ports::store::resolve_text(tx.as_mut(), raw)
                    .await
                    .ok()
                    .flatten()
                    .map(|r| r.key);
                let _ = tx.rollback().await;
                k
            };
            let Some(key) = key else {
                return error(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    format!("no space {raw}"),
                );
            };
            Some(state.access.reach(&key).await.unwrap_or_else(|_| vec![key]))
        }
        None => None,
    };
    let list = match st.of(&who.user, nodes.as_deref()).await {
        Ok(l) => l,
        Err(e) => return error(StatusCode::SERVICE_UNAVAILABLE, "store", e.to_string()),
    };
    let mut out = Vec::new();
    for s in list {
        let node = node_id(&state, &s.node).await;
        let name = node_name(&state, &s.node).await;
        let label = state
            .pipeline
            .catalog()
            .get(&s.action)
            .and_then(|d| d.label.clone());
        out.push(json!({
            "id": s.id, "action": s.action, "label": label, "node": node, "node_name": name,
            "call_id": s.call_id, "at_ms": s.at_ms,
        }));
    }
    Json(json!({ "always": out })).into_response()
}

async fn node_name(state: &ApiState, key: &stroma_graph::NodeKey) -> Option<String> {
    let mut tx = state.store.begin().await.ok()?;
    let n = tx.node(key).await.ok().flatten();
    let _ = tx.rollback().await;
    n.map(|n| n.name)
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

#[cfg(test)]
mod tests {
    use super::*;
    use stroma_graph::UserId;

    fn held(asker: &Actor, by: Approver) -> HeldCall {
        HeldCall {
            call_id: "c".into(),
            action: "role.grant".into(),
            actor: asker.clone(),
            input: json!({}),
            node: None,
            by,
            reason: String::new(),
            state: HeldState::Pending,
            held_at_ms: 0,
            expires_at_ms: 1,
            decided_by: None,
            decided_at_ms: None,
            note: None,
            output: None,
            flow: String::new(),
            flow_state: json!({}),
            updated_at_ms: 0,
            level: Default::default(),
        }
    }

    #[test]
    fn a_call_waiting_for_herself_is_listed_for_her() {
        let alice = Actor::person(UserId::parse("@alice:acme.example").unwrap());
        let bob = Actor::person(UserId::parse("@bob:acme.example").unwrap());
        // her own device-only call asked with a session: she confirms it
        assert!(waits_for_self(
            &held(&alice, Approver::User(alice.user.clone())),
            &alice
        ));
        // someone else's, or one waiting for a permission: the usual rule (may_decide)
        assert!(!waits_for_self(
            &held(&alice, Approver::User(alice.user.clone())),
            &bob
        ));
        assert!(!waits_for_self(
            &held(&alice, Approver::Permission("grant".into())),
            &alice
        ));
        // never for an agent
        let eve = Actor::agent(UserId::parse("@eve:acme.example").unwrap());
        assert!(!waits_for_self(
            &held(&eve, Approver::User(eve.user.clone())),
            &eve
        ));
    }
}
