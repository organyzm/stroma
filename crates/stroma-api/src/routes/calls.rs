// SPDX-License-Identifier: AGPL-3.0-or-later
//! The person's own journal: `GET /calls?cursor=&limit=` (newest first, pages
//! of `limit`, 50 by default, at most 500; `next_cursor` until the last page)
//! and `GET /calls/{call_id}` (one call, with its held call when it waited for
//! an approval). Secrets are journaled as `[secret]`: never read back here.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use stroma_graph::ports::store::{JournalEntry, StoreError};

use super::{actor, error, store_error};
use crate::ApiState;

pub const DEFAULT_LIMIT: u32 = 50;
pub const MAX_LIMIT: u32 = 500;

#[derive(Debug, Deserialize)]
pub struct CallsQuery {
    pub cursor: Option<String>,
    pub limit: Option<u32>,
}

/// The JSON view of a journaled call.
pub fn view(e: &JournalEntry) -> Value {
    let mut actor = json!({
        "user": e.actor.user.as_str(),
        "kind": e.actor.kind.as_str(),
        "via": if e.actor.proof.is_server() { "server" } else { "device" },
    });
    if let Some(a) = &e.actor.agent {
        actor["agent"] = json!(a.as_str());
    }
    if let Some(call) = e.actor.proof.through() {
        // Sent by a capability with the bounded token of that call, which the person sent from her device (D123).
        actor["through"] = json!(call);
    }
    json!({
        "call_id": e.call_id,
        "action": e.action,
        "actor": actor,
        "input": e.input,
        "status": e.status.as_str(),
        "reason": e.reason,
        "output": e.output,
        "at_ms": e.at_ms,
    })
}

/// `<at_ms>.<call_id>` of the last entry of a page.
pub fn cursor_of(e: &JournalEntry) -> String {
    format!("{}.{}", e.at_ms, e.call_id)
}

pub fn parse_cursor(c: &str) -> Option<(i64, String)> {
    let (at, id) = c.split_once('.')?;
    Some((at.parse().ok()?, id.to_owned()))
}

pub async fn list(
    State(state): State<ApiState>,
    Query(q): Query<CallsQuery>,
    headers: HeaderMap,
) -> Response {
    let who = match actor(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let before = match q.cursor.as_deref().filter(|c| !c.is_empty()) {
        None => None,
        Some(c) => match parse_cursor(c) {
            Some(b) => Some(b),
            None => return error(StatusCode::BAD_REQUEST, "invalid_input", "bad cursor"),
        },
    };
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let page = async {
        let mut tx = state.store.begin().await?;
        let out = tx.calls_of(&who.user, before, limit + 1).await?;
        tx.rollback().await?;
        Ok::<_, StoreError>(out)
    }
    .await;
    let mut page = match page {
        Ok(p) => p,
        Err(e) => return store_error(&e),
    };
    let more = page.len() > limit as usize;
    page.truncate(limit as usize);
    let next = if more {
        page.last().map(cursor_of)
    } else {
        None
    };
    let calls: Vec<Value> = page.iter().map(view).collect();
    Json(json!({ "calls": calls, "next_cursor": next })).into_response()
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
    let entry = async {
        let mut tx = state.store.begin().await?;
        let out = tx.call(&call_id).await?;
        tx.rollback().await?;
        Ok::<_, StoreError>(out)
    }
    .await;
    let entry = match entry {
        Ok(Some(e)) if e.actor.user == who.user => e,
        Ok(_) => {
            return error(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("no call {call_id}"),
            );
        }
        Err(e) => return store_error(&e),
    };
    let mut v = view(&entry);
    if let Ok(Some(h)) = state.pipeline.held_call(&call_id).await {
        v["held"] = super::approvals::view(&state, &h).await;
    }
    Json(v).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursors_round_trip() {
        assert_eq!(parse_cursor("12.0193-ab"), Some((12, "0193-ab".into())));
        assert_eq!(parse_cursor("x.y"), None);
        assert_eq!(parse_cursor("12"), None);
    }
}
