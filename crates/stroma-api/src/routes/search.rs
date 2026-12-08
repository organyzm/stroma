// SPDX-License-Identifier: AGPL-3.0-or-later
//! `GET /search?q=<text>&root=<ref>&kind=<kind>&archived=<bool>&limit=<n>`:
//! the spaces the person may `view` whose name or slug contains `q`
//! (case-insensitive), under `root` when given, of `kind` when given; archived
//! ones only with `archived=true`. Each with its `path` (the names above it,
//! from the top it is seen under). Sorted by name; at most `limit` (50, at most
//! 500); `total` counts every match.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use stroma_graph::ids::check_ref_text;
use stroma_graph::ports::store::{StoreError, resolve_text};
use stroma_graph::{Node, NodeKey};

use super::nodes::view;
use super::{actor, error, store_error};
use crate::ApiState;

pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 500;

#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    pub q: String,
    pub root: Option<String>,
    pub kind: Option<String>,
    #[serde(default)]
    pub archived: bool,
    pub limit: Option<usize>,
}

/// Whether `node` matches the words of `q` (every word, in its name or slug).
pub fn matches(node: &Node, q: &str) -> bool {
    let name = node.name.to_lowercase();
    let slug = node.slug.to_string();
    q.split_whitespace()
        .map(str::to_lowercase)
        .all(|w| name.contains(&w) || slug.contains(&w) || node.key.as_str() == w)
}

/// The names above `key` along first visible parents, top first.
pub fn path_of(key: &NodeKey, nodes: &BTreeMap<NodeKey, Node>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = vec![key.clone()];
    let mut cur = nodes.get(key);
    while let Some(n) = cur {
        let Some(p) = n.parents.iter().find(|p| nodes.contains_key(*p)) else {
            break;
        };
        if seen.contains(p) {
            break;
        }
        seen.push(p.clone());
        cur = nodes.get(p);
        if let Some(pn) = cur {
            out.push(pn.name.clone());
        }
    }
    out.reverse();
    out
}

pub async fn search(
    State(state): State<ApiState>,
    Query(q): Query<SearchQuery>,
    headers: HeaderMap,
) -> Response {
    let who = match actor(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let root = match q
        .root
        .as_deref()
        .filter(|r| !r.is_empty())
        .map(|r| check_ref_text(r).map(|()| r.to_owned()))
    {
        None => None,
        Some(Ok(r)) => Some(r),
        Some(Err(e)) => return error(StatusCode::BAD_REQUEST, "invalid_input", e.to_string()),
    };
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let loaded = async {
        let mut tx = state.store.begin().await?;
        let tops: Vec<Node> = match &root {
            Some(r) => match resolve_text(tx.as_mut(), r).await? {
                Some(res) => tx.node(&res.key).await?.into_iter().collect(),
                None => {
                    tx.rollback().await?;
                    return Ok(None);
                }
            },
            None => tx.roots().await?,
        };
        let mut nodes: BTreeMap<NodeKey, Node> = BTreeMap::new();
        for t in &tops {
            for n in tx.nodes_below(&t.key).await? {
                nodes.insert(n.key.clone(), n);
            }
            nodes.insert(t.key.clone(), t.clone());
        }
        let above = match tops.first() {
            Some(t) if root.is_some() => tx.has_archived_ancestor(&t.key).await?,
            _ => false,
        };
        tx.rollback().await?;
        Ok::<_, StoreError>(Some((tops, nodes, above)))
    }
    .await;
    let (tops, nodes, above) = match loaded {
        Ok(Some(x)) => x,
        Ok(None) => return error(StatusCode::NOT_FOUND, "not_found", "no such root"),
        Err(e) => return store_error(&e),
    };
    let keys: Vec<NodeKey> = nodes.keys().cloned().collect();
    let seen = match state.access.visible(&who.user, &keys).await {
        Ok(s) => s,
        Err(e) => return error(StatusCode::SERVICE_UNAVAILABLE, "access", e.to_string()),
    };
    if root.is_some() && !tops.iter().any(|t| seen.contains(&t.key)) {
        return error(StatusCode::NOT_FOUND, "not_found", "no such root");
    }
    let nodes: BTreeMap<NodeKey, Node> = nodes
        .into_iter()
        .filter(|(k, _)| seen.contains(k))
        .collect();
    // Effectively archived: the node or a visible ancestor of it (or above the root).
    let archived = |key: &NodeKey| -> bool {
        let mut stack = vec![key.clone()];
        let mut done: Vec<NodeKey> = Vec::new();
        while let Some(k) = stack.pop() {
            if done.contains(&k) {
                continue;
            }
            let Some(n) = nodes.get(&k) else { continue };
            if n.archived {
                return true;
            }
            done.push(k);
            stack.extend(n.parents.iter().cloned());
        }
        above
    };
    let mut hits: Vec<&Node> = nodes
        .values()
        .filter(|n| matches(n, &q.q))
        .filter(|n| q.kind.as_deref().is_none_or(|k| n.kind.as_str() == k))
        .filter(|n| q.archived || !archived(&n.key))
        .collect();
    hits.sort_by_key(|n| (n.name.to_lowercase(), n.key.clone()));
    let total = hits.len();
    let out: Vec<Value> = hits
        .into_iter()
        .take(limit)
        .map(|n| {
            let parents = n
                .parents
                .iter()
                .map(|p| {
                    nodes
                        .get(p)
                        .map_or_else(|| p.to_string(), |pn| pn.id().to_string())
                })
                .collect();
            let mut v = view(n, parents, archived(&n.key), &state.via);
            v["path"] = json!(path_of(&n.key, &nodes));
            v
        })
        .collect();
    Json(json!({ "nodes": out, "total": total })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use stroma_graph::{Hydration, KindName, Slug};

    fn n(k: u64, name: &str, parents: &[u64]) -> Node {
        Node {
            key: NodeKey::from_entropy(k),
            slug: Slug::from_name(name),
            name: name.into(),
            kind: KindName::parse("x").unwrap(),
            parents: parents.iter().map(|p| NodeKey::from_entropy(*p)).collect(),
            archived: false,
            hydration: Hydration::Dormant,
            version: 1,
            description: None,
        }
    }

    #[test]
    fn every_word_in_the_name_or_slug_and_the_path_above() {
        let all = [
            n(1, "Acme Studio", &[]),
            n(2, "Clients", &[1]),
            n(3, "Dupont Bakery", &[2]),
        ];
        assert!(matches(&all[2], "bakery DUP"));
        assert!(matches(&all[2], "dupont-bakery"));
        assert!(!matches(&all[2], "bakery acme"));
        assert!(matches(&all[0], ""));
        let nodes: BTreeMap<NodeKey, Node> =
            all.iter().map(|x| (x.key.clone(), x.clone())).collect();
        assert_eq!(path_of(&all[2].key, &nodes), ["Acme Studio", "Clients"]);
        assert!(path_of(&all[0].key, &nodes).is_empty());
    }
}
