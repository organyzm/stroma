// SPDX-License-Identifier: AGPL-3.0-or-later
//! `GET /_stroma/v0/nodes/{ref}`: one node (`slug~key`, any former slug, or
//! the key alone).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use stroma_graph::ids::check_ref_text;
use stroma_graph::ports::store::resolve_text;
use stroma_graph::{Hydration, Node};

use super::{actor, error, store_error};
use crate::ApiState;

/// The JSON view of a node.
pub fn view(node: &Node, parent_ids: Vec<String>, archived_effective: bool, via: &str) -> Value {
    let (room_id, origin) = match &node.hydration {
        Hydration::Ready { room_id, origin } => (Some(room_id.to_string()), Some(origin.as_str())),
        _ => (None, None),
    };
    json!({
        "id": node.id().to_string(),
        "key": node.key.to_string(),
        "slug": node.slug.to_string(),
        "name": node.name,
        "kind": node.kind.to_string(),
        "parents": parent_ids,
        "archived": node.archived,
        "archived_effective": archived_effective,
        "hydration": node.hydration.state(),
        "room_id": room_id,
        "origin": origin,
        "link": room_id.as_ref().map(|r| format!("https://matrix.to/#/{r}?via={via}")),
        "version": node.version,
    })
}

pub async fn node(
    State(state): State<ApiState>,
    Path(node): Path<String>,
    headers: HeaderMap,
) -> Response {
    let who = match actor(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if let Err(e) = check_ref_text(&node) {
        return error(StatusCode::BAD_REQUEST, "invalid_input", e.to_string());
    }
    let result = async {
        let mut tx = state.store.begin().await?;
        let out = match resolve_text(tx.as_mut(), &node).await? {
            None => None,
            Some(res) => match tx.node(&res.key).await? {
                None => None,
                Some(n) => {
                    let mut parents = Vec::new();
                    for p in &n.parents {
                        if let Some(pn) = tx.node(p).await? {
                            parents.push(pn.id().to_string());
                        }
                    }
                    let archived = n.archived || tx.has_archived_ancestor(&n.key).await?;
                    Some((n, parents, archived, res.slug))
                }
            },
        };
        tx.rollback().await?;
        Ok::<_, stroma_graph::ports::store::StoreError>(out)
    }
    .await;
    match result {
        Ok(Some((n, parents, archived, slug))) => {
            // Hidden nodes are answered as unknown ones.
            match state
                .access
                .visible(&who.user, std::slice::from_ref(&n.key))
                .await
            {
                Ok(seen) if seen.contains(&n.key) => {}
                Ok(_) => {
                    return error(
                        StatusCode::NOT_FOUND,
                        "not_found",
                        format!("no space {node}"),
                    );
                }
                Err(e) => return error(StatusCode::SERVICE_UNAVAILABLE, "access", e.to_string()),
            }
            let mut v = view(&n, parents, archived, &state.via);
            v["slug_match"] = json!(slug);
            Json(v).into_response()
        }
        Ok(None) => error(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("no space {node}"),
        ),
        Err(e) => store_error(&e),
    }
}
