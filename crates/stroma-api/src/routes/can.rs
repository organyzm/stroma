// SPDX-License-Identifier: AGPL-3.0-or-later
//! `GET /_stroma/v0/can?user=<@id or localpart>&permission=<p>&node=<ref>`:
//! whether a person holds a permission on a node, and why (the path the
//! right comes from, or what is missing). `user` defaults to the caller; a
//! localpart is completed with the caller's server. The node must be visible
//! to the caller.
//!
//! `POST /_stroma/v1/can` `{checks: [{permission, node}, …]}` (D121): several
//! checks in one request, for the signed-in person only (no `user`), at most
//! [`MAX_CHECKS`]; the answers in the same order. The spaces are resolved in
//! one transaction and their visibility asked once; a space unknown or hidden
//! answers `allowed: false, code: not_found` alike (nothing told about it).

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use stroma_graph::ids::check_ref_text;
use stroma_graph::ports::store::resolve_text;
use stroma_graph::{NodeKey, UserId};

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

/// The most checks one grouped request may hold.
pub const MAX_CHECKS: usize = 100;

/// One check of a grouped request, as read from its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub permission: String,
    pub node: String,
}

/// The checks of `{checks: [{permission, node}]}`, or why the body is refused.
pub fn parse_checks(body: &Value) -> Result<Vec<Check>, String> {
    let Some(list) = body.get("checks").and_then(Value::as_array) else {
        return Err("the body is {checks: [{permission, node}, ...]}".into());
    };
    if list.len() > MAX_CHECKS {
        return Err(format!(
            "{} checks: at most {MAX_CHECKS} in one request",
            list.len()
        ));
    }
    let mut out = Vec::with_capacity(list.len());
    for (i, c) in list.iter().enumerate() {
        if c.get("user").is_some() {
            return Err(format!(
                "checks[{i}]: a grouped check answers for the signed-in person only (no user; GET /can asks for someone else)"
            ));
        }
        let text = |f: &str| {
            c.get(f)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 255)
                .map(str::to_owned)
                .ok_or_else(|| format!("checks[{i}].{f}: a non-empty string"))
        };
        let (permission, node) = (text("permission")?, text("node")?);
        check_ref_text(&node).map_err(|e| format!("checks[{i}].node: {e}"))?;
        out.push(Check { permission, node });
    }
    Ok(out)
}

/// `POST /can`: several checks for the signed-in person, in one request.
pub async fn can_many(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let who = match actor(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let checks = match parse_checks(&body) {
        Ok(c) => c,
        Err(e) => return error(StatusCode::BAD_REQUEST, "invalid_input", e),
    };
    // Every space named, resolved in one transaction.
    let mut refs: Vec<&str> = checks.iter().map(|c| c.node.as_str()).collect();
    refs.sort_unstable();
    refs.dedup();
    let resolved = async {
        let mut tx = state.store.begin().await?;
        let mut keys = HashMap::new();
        for r in &refs {
            if let Some(res) = resolve_text(tx.as_mut(), r).await? {
                keys.insert((*r).to_owned(), res.key);
            }
        }
        tx.rollback().await?;
        Ok::<_, stroma_graph::ports::store::StoreError>(keys)
    }
    .await;
    let keys: HashMap<String, NodeKey> = match resolved {
        Ok(k) => k,
        Err(e) => return store_error(&e),
    };
    // Their visibility, asked once.
    let mut wanted: Vec<NodeKey> = keys.values().cloned().collect();
    wanted.sort_unstable();
    wanted.dedup();
    let seen = match state.access.visible(&who.user, &wanted).await {
        Ok(s) => s,
        Err(e) => return error(StatusCode::SERVICE_UNAVAILABLE, "access", e.to_string()),
    };
    // One question per distinct (permission, space), one after the other.
    let mut answers: HashMap<(String, String), Value> = HashMap::new();
    let mut results = Vec::with_capacity(checks.len());
    for c in &checks {
        let Some(key) = keys.get(&c.node).filter(|k| seen.contains(k)) else {
            results.push(json!({
                "permission": c.permission, "node": c.node, "allowed": false,
                "reason": format!("no space {}", c.node), "path": [], "code": "not_found",
            }));
            continue;
        };
        let id = (c.permission.clone(), key.as_str().to_owned());
        if let Some(a) = answers.get(&id) {
            results.push(a.clone());
            continue;
        }
        let a = match state.access.explain(&who.user, &c.permission, key).await {
            Ok(ex) => json!({
                "permission": c.permission, "node": key.as_str(), "allowed": ex.allowed,
                "reason": ex.reason, "path": ex.path,
            }),
            Err(e) => return error(StatusCode::SERVICE_UNAVAILABLE, "access", e.to_string()),
        };
        answers.insert(id, a.clone());
        results.push(a);
    }
    Json(json!({ "user": who.user.as_str(), "results": results })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouped_checks_are_for_the_person_herself_and_bounded() {
        let ok = parse_checks(&json!({"checks": [
            {"permission": "view", "node": "acme~k1"}, {"permission": "manage", "node": "k2"}]}))
        .unwrap();
        assert_eq!(ok.len(), 2);
        assert_eq!(
            ok[1],
            Check {
                permission: "manage".into(),
                node: "k2".into()
            }
        );
        assert!(parse_checks(&json!({"checks": []})).unwrap().is_empty());
        for bad in [
            json!(null),
            json!({"checks": "view"}),
            json!({"checks": [{"permission": "view"}]}),
            json!({"checks": [{"permission": "", "node": "k"}]}),
            json!({"checks": [{"permission": "view", "node": "k", "user": "@bob:acme.example"}]}),
        ] {
            assert!(parse_checks(&bad).is_err(), "{bad}");
        }
        let many: Vec<Value> = (0..=MAX_CHECKS)
            .map(|i| json!({"permission": "view", "node": format!("k{i}")}))
            .collect();
        let e = parse_checks(&json!({ "checks": many })).unwrap_err();
        assert!(e.contains("at most 100"), "{e}");
    }
}
