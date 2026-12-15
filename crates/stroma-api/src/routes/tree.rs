// SPDX-License-Identifier: AGPL-3.0-or-later
//! `GET /_stroma/v0/tree?root=<ref>&cursor=<n>&limit=<n>`: the tree (every
//! root, or the subtree of `root`) as a flat list in depth-first order, each
//! entry with its `depth` and the `parent` it is shown under (a node with
//! several parents appears under each). Children are sorted by name. Pages of
//! `limit` entries (default 500, at most 2000); `next_cursor` is absent on
//! the last page. Each entry says the visibility set on the node by itself
//! (`visibility`: private, internal or public), when the model keeps them.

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

pub const DEFAULT_LIMIT: usize = 500;
pub const MAX_LIMIT: usize = 2000;

#[derive(Debug, Deserialize)]
pub struct TreeQuery {
    pub root: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

/// One entry of the flat tree.
#[derive(Debug, Clone)]
pub struct Entry {
    pub key: NodeKey,
    pub depth: usize,
    pub parent: Option<NodeKey>,
    pub archived_effective: bool,
}

/// Depth-first order of the nodes under `tops` (children by name).
pub fn flatten(tops: &[Node], nodes: &BTreeMap<NodeKey, Node>) -> Vec<Entry> {
    let mut children: BTreeMap<&NodeKey, Vec<&Node>> = BTreeMap::new();
    for n in nodes.values() {
        for p in &n.parents {
            children.entry(p).or_default().push(n);
        }
    }
    for v in children.values_mut() {
        v.sort_by_key(|n| (n.name.to_lowercase(), n.key.clone()));
    }
    let mut out = Vec::new();
    let mut tops: Vec<&Node> = tops.iter().collect();
    tops.sort_by_key(|n| (n.name.to_lowercase(), n.key.clone()));
    // (node, depth, parent, archived above, path)
    let mut stack: Vec<(&Node, usize, Option<NodeKey>, bool)> = tops
        .into_iter()
        .rev()
        .map(|t| (t, 0, None, false))
        .collect();
    let mut path: Vec<NodeKey> = Vec::new();
    while let Some((n, depth, parent, above)) = stack.pop() {
        path.truncate(depth);
        if path.contains(&n.key) {
            continue;
        }
        let archived = above || n.archived;
        out.push(Entry {
            key: n.key.clone(),
            depth,
            parent,
            archived_effective: archived,
        });
        path.push(n.key.clone());
        if let Some(cs) = children.get(&n.key) {
            for c in cs.iter().rev() {
                stack.push((c, depth + 1, Some(n.key.clone()), archived));
            }
        }
    }
    out
}

pub async fn tree(
    State(state): State<ApiState>,
    Query(q): Query<TreeQuery>,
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
    let offset: usize = match q.cursor.as_deref().map(str::parse) {
        None => 0,
        Some(Ok(n)) => n,
        Some(Err(_)) => return error(StatusCode::BAD_REQUEST, "invalid_input", "bad cursor"),
    };
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let loaded = async {
        let mut tx = state.store.begin().await?;
        let tops = match &root {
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
    // Only what the person may view (D25 closed by stroma-authz): a node
    // whose parents are all hidden is shown at the top.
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
    let tops: Vec<Node> = nodes
        .values()
        .filter(|n| !n.parents.iter().any(|p| nodes.contains_key(p)))
        .cloned()
        .collect();
    // the visibility set on each node by itself (an app ranges the spaces made
    // public apart); a model without visibilities gives none
    let shown: Vec<NodeKey> = nodes.keys().cloned().collect();
    let visibilities = match state.access.visibilities(&shown).await {
        Ok(v) => v,
        Err(e) => return error(StatusCode::SERVICE_UNAVAILABLE, "access", e.to_string()),
    };
    let entries = flatten(&tops, &nodes);
    let total = entries.len();
    let page: Vec<Value> = entries
        .iter()
        .skip(offset)
        .take(limit)
        .filter_map(|e| {
            let n = nodes.get(&e.key)?;
            let parents = n
                .parents
                .iter()
                .map(|p| {
                    nodes
                        .get(p)
                        .map_or_else(|| p.to_string(), |pn| pn.id().to_string())
                })
                .collect();
            let mut v = view(n, parents, e.archived_effective || above, &state.via);
            v["depth"] = json!(e.depth);
            if let Some(vis) = visibilities.get(&e.key) {
                v["visibility"] = json!(vis);
            }
            v["parent"] = json!(
                e.parent
                    .as_ref()
                    .and_then(|p| nodes.get(p))
                    .map(|p| p.id().to_string())
            );
            Some(v)
        })
        .collect();
    let next = (offset + limit < total).then(|| (offset + limit).to_string());
    Json(json!({ "nodes": page, "total": total, "next_cursor": next })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use stroma_graph::{Hydration, KindName, Slug};

    fn n(k: u64, name: &str, parents: &[u64], archived: bool) -> Node {
        Node {
            key: NodeKey::from_entropy(k),
            slug: Slug::from_name(name),
            name: name.into(),
            kind: KindName::parse("x").unwrap(),
            parents: parents.iter().map(|p| NodeKey::from_entropy(*p)).collect(),
            archived,
            hydration: Hydration::Dormant,
            version: 1,
            description: None,
        }
    }

    #[test]
    fn depth_first_by_name_with_several_parents() {
        let all = [
            n(1, "Acme", &[], false),
            n(2, "Zeta", &[1], true),
            n(3, "Beta", &[1], false),
            n(4, "Shared", &[2, 3], false),
        ];
        let nodes: BTreeMap<NodeKey, Node> =
            all.iter().map(|x| (x.key.clone(), x.clone())).collect();
        let out = flatten(&all[..1], &nodes);
        let names: Vec<(&str, usize, bool)> = out
            .iter()
            .map(|e| (nodes[&e.key].name.as_str(), e.depth, e.archived_effective))
            .collect();
        assert_eq!(
            names,
            vec![
                ("Acme", 0, false),
                ("Beta", 1, false),
                ("Shared", 2, false),
                ("Zeta", 1, true),
                ("Shared", 2, true)
            ]
        );
    }
}
