// SPDX-License-Identifier: AGPL-3.0-or-later
//! Routes of the capabilities, under `/_stroma/v1` and its alias `/_stroma/v0` (merged by the daemon):
//!
//! - `GET /capabilities`: the loaded manifests (actions, account kind, secret field names).
//! - `GET /capabilities/at/{node}`: what holds on a space (needs `view`): each instance, enabled or not,
//!   where it was enabled, its settings, and where its account was set with the field names. Never a value.
//! - `GET /capabilities/{name}/where`: the spaces the caller sees where `name` is enabled (each instance's
//!   installation): a widget opened in a command center lets the person pick one.
//! - `GET /accounts`: the caller's own accounts (capability, field names, when, her own settings).
//! - `POST /accounts/{capability}/connect`: `{ authorize_url }` to connect one's account by OAuth.
//! - `GET /accounts/callback?state&code`: the provider's redirect; the account is stored through the write
//!   path (`account.connect`, journaled without its values).
//!
//! Enabling, disabling and setting accounts are actions (`POST /actions/capability.enable`, formerly `action.enable`…).

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use stroma_actions::{CallOutcome, CallRequest};
use stroma_api::routes::{actor, error, store_error};
use stroma_api::{API_V0, ApiState, versioned};
use stroma_graph::Actor;

use crate::mgmt::ACCOUNT_CONNECT;
use crate::registry::Registry;
use crate::resolve;
use crate::store::CapStore;

/// How long an OAuth connection may take.
const STATE_MAX_AGE_MS: i64 = 15 * 60 * 1000;

#[derive(Debug, Clone)]
pub struct CapApi {
    pub api: ApiState,
    pub registry: Arc<Registry>,
    pub store: Arc<dyn CapStore>,
    /// Public base URL of Stroma (`[api] public_url`), for the OAuth redirect.
    pub public_url: Option<String>,
}

pub fn router(state: CapApi) -> Router {
    versioned(
        Router::new()
            .route("/capabilities", get(list))
            .route("/capabilities/at/{node}", get(at_node))
            .route("/capabilities/{name}/where", get(where_enabled))
            .route("/accounts", get(accounts))
            .route("/accounts/{capability}/connect", post(connect))
            .route("/accounts/callback", get(callback))
            .with_state(state),
    )
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

async fn list(State(s): State<CapApi>, headers: HeaderMap) -> Response {
    if let Err(r) = actor(&s.api, &headers) {
        return r;
    }
    Json(json!({ "capabilities": s.registry.describe() })).into_response()
}

async fn at_node(
    State(s): State<CapApi>,
    Path(node): Path<String>,
    headers: HeaderMap,
) -> Response {
    let who = match actor(&s.api, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Ok(()) = stroma_graph::ids::check_ref_text(&node) else {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            format!("not a node: {node}"),
        );
    };
    let key = match s.api.store.begin().await {
        Ok(mut tx) => {
            let found = stroma_graph::ports::store::resolve_text(tx.as_mut(), &node).await;
            let _ = tx.rollback().await;
            match found {
                Ok(Some(res)) => res.key,
                Ok(None) => return error(StatusCode::NOT_FOUND, "not_found", node),
                Err(e) => return store_error(&e),
            }
        }
        Err(e) => return store_error(&e),
    };
    match s.api.access.explain(&who.user, "view", &key).await {
        Ok(ex) if ex.allowed => {}
        Ok(_) => return error(StatusCode::NOT_FOUND, "not_found", node),
        Err(e) => return error(StatusCode::SERVICE_UNAVAILABLE, "access", e.to_string()),
    }
    let installs = match s.store.installs_above(&key, None).await {
        Ok(i) => i,
        Err(e) => return store_error(&e),
    };
    let mut out = Vec::new();
    for svc in s.registry.services() {
        let cap = &svc.manifest.name;
        for (instance, i) in resolve::effective(&installs, cap) {
            let account = match s.store.space_account(&key, cap, instance).await {
                Ok(a) => a.map(|a| json!({ "set_on": a.scope.owner(), "fields": a.fields, "updated_at_ms": a.updated_at_ms })),
                Err(e) => return store_error(&e),
            };
            out.push(json!({
                "capability": cap, "instance": instance, "enabled": i.enabled,
                "installed_on": i.node.as_str(), "settings": i.settings,
                "account_kind": svc.manifest.account.as_str(), "account": account,
            }));
        }
    }
    Json(json!({ "node": key.as_str(), "capabilities": out })).into_response()
}

/// The most spaces looked at below a hidden installation (`/where`).
const WHERE_BELOW_MAX: usize = 5_000;

async fn where_enabled(
    State(s): State<CapApi>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    let who = match actor(&s.api, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if s.registry.get(&name).is_none() {
        return error(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("capability {name}"),
        );
    }
    let rows = match s.store.enabled_installs(&name).await {
        Ok(r) => r,
        Err(e) => return store_error(&e),
    };
    let keys: Vec<stroma_graph::NodeKey> = rows.iter().map(|i| i.node.clone()).collect();
    let seen = match s.api.access.visible(&who.user, &keys).await {
        Ok(v) => v,
        Err(e) => return error(StatusCode::SERVICE_UNAVAILABLE, "access", e.to_string()),
    };
    let mut tx = match s.api.store.begin().await {
        Ok(tx) => tx,
        Err(e) => return store_error(&e),
    };
    let mut out = Vec::new();
    for i in rows.iter().filter(|i| seen.contains(&i.node)) {
        match tx.node(&i.node).await {
            Ok(Some(n)) if !n.archived => out.push(json!({
                "node": n.key.as_str(), "id": n.id().to_string(), "name": n.name,
                "kind": n.kind.as_str(), "instance": i.instance,
            })),
            Ok(_) => {}
            Err(e) => {
                let _ = tx.rollback().await;
                return store_error(&e);
            }
        }
    }
    // stroma-16: the widget lives in the command center, without a space. A person
    // with a role only below the space where it is enabled (that space hidden from
    // her) picks among the highest spaces she sees below it, where it holds too.
    for i in rows.iter().filter(|i| !seen.contains(&i.node)) {
        let below = match tx.nodes_below(&i.node).await {
            Ok(b) => b,
            Err(e) => {
                let _ = tx.rollback().await;
                return store_error(&e);
            }
        };
        let below: Vec<_> = below
            .into_iter()
            .filter(|n| !n.archived)
            .take(WHERE_BELOW_MAX)
            .collect();
        let keys: Vec<stroma_graph::NodeKey> = below.iter().map(|n| n.key.clone()).collect();
        let vis = match s.api.access.visible(&who.user, &keys).await {
            Ok(v) => v,
            Err(e) => return error(StatusCode::SERVICE_UNAVAILABLE, "access", e.to_string()),
        };
        for n in below
            .iter()
            .filter(|n| vis.contains(&n.key) && !n.parents.iter().any(|p| vis.contains(p)))
        {
            out.push(json!({
                "node": n.key.as_str(), "id": n.id().to_string(), "name": n.name,
                "kind": n.kind.as_str(), "instance": i.instance,
            }));
        }
    }
    let _ = tx.rollback().await;
    Json(json!({ "capability": name, "spaces": out })).into_response()
}

async fn accounts(State(s): State<CapApi>, headers: HeaderMap) -> Response {
    let who = match actor(&s.api, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    match s.store.user_accounts(&who.user).await {
        Ok(list) => Json(json!({
            "accounts": list.iter().map(|a| json!({
                "capability": a.capability, "fields": a.fields, "updated_at_ms": a.updated_at_ms,
                "settings": a.settings,
            })).collect::<Vec<Value>>(),
        }))
        .into_response(),
        Err(e) => store_error(&e),
    }
}

/// The OAuth redirect URI, registered with providers: it stays on the first version's prefix (both serve it).
fn redirect_uri(s: &CapApi) -> Option<String> {
    s.public_url
        .as_ref()
        .map(|u| format!("{}{API_V0}/accounts/callback", u.trim_end_matches('/')))
}

async fn connect(
    State(s): State<CapApi>,
    Path(capability): Path<String>,
    headers: HeaderMap,
) -> Response {
    let who = match actor(&s.api, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(svc) = s.registry.get(&capability) else {
        return error(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("capability {capability}"),
        );
    };
    let Some(oauth) = &svc.oauth else {
        if svc.manifest.oauth_scopes.is_some() {
            // Its accounts connect by OAuth, but the server has no application at the provider yet.
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "oauth_not_configured",
                format!(
                    "{capability} connects accounts by OAuth; this server has no application at its provider yet"
                ),
            );
        }
        return error(
            StatusCode::BAD_REQUEST,
            "no_oauth",
            format!("{capability} has no OAuth provider: set your account with account.connect"),
        );
    };
    let Some(redirect) = redirect_uri(&s) else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "no_public_url",
            "[api] public_url is not set",
        );
    };
    let state = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    if let Err(e) = s
        .store
        .put_oauth_state(&state, &who.user, &capability, now_ms())
        .await
    {
        return store_error(&e);
    }
    Json(json!({ "authorize_url": oauth.authorize_url(&state, &redirect), "redirect_uri": redirect })).into_response()
}

#[derive(Debug, Deserialize)]
struct Callback {
    state: Option<String>,
    code: Option<String>,
    error: Option<String>,
}

fn page(status: StatusCode, title: &str, text: &str) -> Response {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    (
        status,
        Html(format!(
            "<!doctype html><meta charset=utf-8><title>{t}</title><h1>{t}</h1><p>{x}</p>",
            t = esc(title),
            x = esc(text)
        )),
    )
        .into_response()
}

async fn callback(State(s): State<CapApi>, Query(q): Query<Callback>) -> Response {
    if let Some(e) = q.error {
        return page(
            StatusCode::BAD_REQUEST,
            "Not connected",
            &format!("The provider answered: {e}"),
        );
    }
    let (Some(state), Some(code)) = (q.state, q.code) else {
        return page(
            StatusCode::BAD_REQUEST,
            "Not connected",
            "state and code are required",
        );
    };
    let (user, capability) = match s
        .store
        .take_oauth_state(&state, now_ms(), STATE_MAX_AGE_MS)
        .await
    {
        Ok(Some(x)) => x,
        Ok(None) => {
            return page(
                StatusCode::BAD_REQUEST,
                "Not connected",
                "unknown or expired state: start again",
            );
        }
        Err(e) => {
            return page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Not connected",
                &e.to_string(),
            );
        }
    };
    let Some(oauth) = s
        .registry
        .get(&capability)
        .and_then(|svc| svc.oauth.clone())
    else {
        return page(
            StatusCode::BAD_REQUEST,
            "Not connected",
            "this capability has no OAuth provider any more",
        );
    };
    let Some(redirect) = redirect_uri(&s) else {
        return page(
            StatusCode::SERVICE_UNAVAILABLE,
            "Not connected",
            "[api] public_url is not set",
        );
    };
    let account = match oauth.exchange(&code, &redirect).await {
        Ok(a) => a,
        Err(e) => return page(StatusCode::BAD_GATEWAY, "Not connected", &e),
    };
    let req = CallRequest {
        actor: Actor::person(user.clone()),
        action: ACCOUNT_CONNECT.into(),
        input: json!({ "capability": capability, "account": account }),
    };
    match s.api.pipeline.call(req).await {
        Ok(CallOutcome::Done { .. }) => page(
            StatusCode::OK,
            "Connected",
            &format!(
                "Your {capability} account is connected to Stroma for {user}. You can close this page."
            ),
        ),
        Ok(CallOutcome::Held { .. }) => page(
            StatusCode::ACCEPTED,
            "Waiting",
            "the connection waits for an approval",
        ),
        Err(f) => page(StatusCode::FORBIDDEN, "Not connected", &f.error.to_string()),
    }
}
