// SPDX-License-Identifier: AGPL-3.0-or-later
//! `GET /_stroma/v1/delegations` (stroma-12): the delegations of the signed-in
//! account, those it **gave** (as a person, to its agents) and those it
//! **received** (as an agent, from people). Live ones only, unless
//! `all=true` (then revoked and expired ones too, with `live: false`).
//! Newest first. An API session (never an MCP token) signs in, as for every
//! route of `/_stroma/v1`; granting and revoking stay actions
//! (`delegation.grant` from the person's device, `delegation.revoke`).

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header::AUTHORIZATION};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use stroma_api::Sessions;
use stroma_api::routes::error;

use crate::delegation::Delegation;
use crate::store::McpStore;
use crate::util::now_ms;

#[derive(Debug, Clone)]
struct DelegationsState {
    store: Arc<dyn McpStore>,
    sessions: Sessions,
}

#[derive(Debug, Deserialize)]
struct DelegationsQuery {
    all: Option<bool>,
}

/// The route, under `/_stroma/v1` and its alias `/_stroma/v0`.
pub fn router(store: Arc<dyn McpStore>, sessions: Sessions) -> Router {
    stroma_api::versioned(
        Router::new()
            .route("/delegations", get(delegations))
            .with_state(DelegationsState { store, sessions }),
    )
}

/// Newest first; live ones only unless `all`.
fn page(mut list: Vec<Delegation>, all: bool, now: i64) -> Vec<Value> {
    list.retain(|d| all || d.live(now));
    list.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| b.id.cmp(&a.id))
    });
    list.iter().map(|d| d.view(now)).collect()
}

async fn delegations(
    State(st): State<DelegationsState>,
    Query(q): Query<DelegationsQuery>,
    headers: HeaderMap,
) -> Response {
    let token = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);
    let Some(actor) = token.and_then(|t| st.sessions.actor(t)) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
    };
    let me = &actor.user;
    let (given, received) = match (
        st.store.delegations_from(me).await,
        st.store.delegations_to(me).await,
    ) {
        (Ok(g), Ok(r)) => (g, r),
        (Err(e), _) | (_, Err(e)) => {
            return error(StatusCode::SERVICE_UNAVAILABLE, "store", e.to_string());
        }
    };
    let all = q.all.unwrap_or(false);
    let now = now_ms();
    Json(json!({
        "given": page(given, all, now),
        "received": page(received, all, now),
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use stroma_graph::{Actor, NodeKey, UserId};
    use tower::ServiceExt;

    use super::*;
    use crate::store::MemMcpStore;

    fn u(s: &str) -> UserId {
        UserId::parse(s).unwrap()
    }

    fn d(id: &str, from: &str, agent: &str, created: i64, expires: i64) -> Delegation {
        Delegation {
            id: id.into(),
            delegator: u(from),
            agent: u(agent),
            node: NodeKey::parse("k3x9a2").unwrap(),
            actions: vec!["space.create".into()],
            note: None,
            created_at_ms: created,
            expires_at_ms: expires,
            revoked_at_ms: None,
            revoked_by: None,
            call_id: format!("call-{id}"),
        }
    }

    async fn get(app: &Router, uri: &str, token: Option<&str>) -> (StatusCode, Value) {
        let mut req = Request::get(uri);
        if let Some(t) = token {
            req = req.header(AUTHORIZATION, format!("Bearer {t}"));
        }
        let res = app
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn given_and_received_live_by_default_all_on_demand() {
        let store = Arc::new(MemMcpStore::new());
        let now = now_ms();
        let tom = "@tom:acme.example";
        let claude = "@stroma_agent_claude:acme.example";
        // Tom to Claude: one live, one expired, one revoked; Lea to Tom (Tom as an
        // agent): live; Lea to Claude: none of Tom's business.
        let entry = |id: &str| {
            stroma_actions::journal::entry(
                id,
                "delegation.grant",
                &Actor::person(u(tom)),
                &json!({}),
                0,
            )
        };
        for x in [
            d("dlg_live", tom, claude, now - 10_000, now + 3_600_000),
            d("dlg_old", tom, claude, now - 90_000, now - 1_000),
            d("dlg_rev", tom, claude, now - 50_000, now + 3_600_000),
            d(
                "dlg_in",
                "@lea:acme.example",
                tom,
                now - 5_000,
                now + 3_600_000,
            ),
            d(
                "dlg_other",
                "@lea:acme.example",
                claude,
                now - 1_000,
                now + 3_600_000,
            ),
        ] {
            store.grant(&x, &entry(&x.id)).await.unwrap();
        }
        store
            .revoke(&["dlg_rev".into()], &u(tom), now - 2_000, &entry("rev"))
            .await
            .unwrap();
        let sessions = Sessions::new(Duration::from_secs(60));
        let token = sessions.issue(Actor::person(u(tom)));
        let app = router(store, sessions);

        let (s, _) = get(&app, "/_stroma/v1/delegations", None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);

        let (s, body) = get(&app, "/_stroma/v1/delegations", Some(&token)).await;
        assert_eq!(s, StatusCode::OK);
        let ids = |k: &str, b: &Value| -> Vec<String> {
            b[k].as_array()
                .unwrap()
                .iter()
                .map(|x| x["id"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(ids("given", &body), ["dlg_live"]);
        assert_eq!(ids("received", &body), ["dlg_in"]);
        assert_eq!(body["given"][0]["agent"], claude);
        assert_eq!(body["given"][0]["live"], true);
        assert_eq!(body["received"][0]["from"], "@lea:acme.example");

        // all=true: ended ones too, newest first; the alias v0 answers the same.
        let (s, body) = get(&app, "/_stroma/v0/delegations?all=true", Some(&token)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(ids("given", &body), ["dlg_live", "dlg_rev", "dlg_old"]);
        assert_eq!(body["given"][1]["live"], false);
        assert_eq!(body["given"][1]["revoked_at_ms"], now - 2_000);
    }
}
