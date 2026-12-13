// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reading is an action too (decision 13): `space.view`, `space.list`,
//! `space.tree` and `action.list` (`!help`) go through the same path as every
//! other action (catalog, schema, the model's Authorizer, the Gate), and are
//! not journaled when they succeed (`journal = false` in their manifests,
//! decision 18). Only what the person may see is answered (the `Access` port).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_graph::ports::store::{GraphStore, JournalEntry};
use stroma_graph::{Node, NodeKey, NodeRef, UserId};

use crate::catalog::{Catalog, CatalogError};
use crate::descriptor::ExecutorRef;
use crate::executor::{ExecCall, ExecError, ExecMode, ExecOutput, Executor};
use crate::journal;
use crate::manifest::Category;
use crate::ports::access::Access;

/// Name of this executor.
pub const READS_EXECUTOR: &str = "reads";
pub const SPACE_VIEW: &str = "space.view";
pub const SPACE_LIST: &str = "space.list";
pub const SPACE_TREE: &str = "space.tree";
pub const ACTION_LIST: &str = "action.list";
/// Who is in a space (stroma-18: the people a widget lets one pick).
pub const SPACE_PEOPLE: &str = "space.people";
pub const READS: [&str; 5] = [
    SPACE_VIEW,
    SPACE_LIST,
    SPACE_TREE,
    ACTION_LIST,
    SPACE_PEOPLE,
];

/// Most spaces `space.tree` answers by default, and at most.
pub const TREE_DEFAULT: usize = 300;
pub const TREE_MAX: usize = 1000;

/// Adds the reads to a catalog (once).
pub fn register(catalog: &Catalog) -> Result<(), CatalogError> {
    for name in READS {
        if catalog.get(name).is_some() {
            continue;
        }
        catalog.register_socle(name, ExecutorRef(READS_EXECUTOR.to_owned()))?;
    }
    Ok(())
}

/// Runs the reads.
#[derive(Debug, Clone)]
pub struct ReadExecutor {
    store: Arc<dyn GraphStore>,
    catalog: Arc<Catalog>,
    access: Option<Arc<dyn Access>>,
    names: Option<Arc<dyn crate::Names>>,
}

/// A node as the reads answer it.
pub fn node_json(n: &Node) -> Value {
    json!({
        "id": n.id().to_string(), "key": n.key.as_str(), "name": n.name, "kind": n.kind.as_str(),
        "archived": n.archived, "room": n.hydration.room_id().map(|r| r.as_str().to_owned()),
        "description": n.description,
        "parents": n.parents.iter().map(NodeKey::as_str).collect::<Vec<_>>(),
    })
}

impl ReadExecutor {
    pub fn new(
        store: Arc<dyn GraphStore>,
        catalog: Arc<Catalog>,
        access: Option<Arc<dyn Access>>,
    ) -> Self {
        Self {
            store,
            catalog,
            access,
            names: None,
        }
    }

    /// People's display names in `space.people`.
    pub fn with_names(mut self, names: Arc<dyn crate::Names>) -> Self {
        self.names = Some(names);
        self
    }

    /// `space.people`: everyone whose role holds on the space (who may be in its room),
    /// with their display names; the moderators marked.
    async fn people(&self, call: &ExecCall) -> Result<Value, ExecError> {
        let node = self
            .node(&call.input)
            .await?
            .ok_or_else(|| ExecError::Invalid("node is required".into()))?;
        let mut people = Vec::new();
        if let Some(access) = &self.access {
            let aud = access
                .audience(&node.key)
                .await
                .map_err(|e| ExecError::Failed(e.to_string()))?;
            for u in &aud.members {
                let name = match &self.names {
                    Some(n) => n.person(u).await,
                    None => None,
                };
                people.push(json!({ "user": u.as_str(), "name": name,
                                    "moderator": aud.moderators.contains(u) }));
            }
        }
        people.sort_by_key(|p| {
            p["name"]
                .as_str()
                .or_else(|| p["user"].as_str())
                .unwrap_or_default()
                .to_lowercase()
        });
        Ok(json!({ "id": node.id().to_string(), "name": node.name, "people": people }))
    }

    async fn visible(&self, user: &UserId, nodes: Vec<Node>) -> Result<Vec<Node>, ExecError> {
        let Some(access) = &self.access else {
            return Ok(nodes);
        };
        let keys: Vec<NodeKey> = nodes.iter().map(|n| n.key.clone()).collect();
        let seen = access
            .visible(user, &keys)
            .await
            .map_err(|e| ExecError::Failed(e.to_string()))?;
        Ok(nodes
            .into_iter()
            .filter(|n| seen.contains(&n.key))
            .collect())
    }

    async fn node(&self, input: &Value) -> Result<Option<Node>, ExecError> {
        let Some(text) = input.get("node").and_then(Value::as_str) else {
            return Ok(None);
        };
        let r = NodeRef::parse(text).map_err(|e| ExecError::Invalid(e.to_string()))?;
        let mut tx = self.store.begin().await?;
        let found = match tx.resolve(&r).await? {
            Some(res) => tx.node(&res.key).await?,
            None => None,
        };
        tx.rollback().await?;
        found
            .map(Some)
            .ok_or_else(|| ExecError::NotFound(text.to_owned()))
    }

    async fn view(&self, call: &ExecCall) -> Result<Value, ExecError> {
        let node = self
            .node(&call.input)
            .await?
            .ok_or_else(|| ExecError::Invalid("node is required".into()))?;
        let mut tx = self.store.begin().await?;
        let mut parents = Vec::new();
        for p in &node.parents {
            if let Some(n) = tx.node(p).await? {
                parents.push(n);
            }
        }
        let mut children = Vec::new();
        for c in tx.children(&node.key).await? {
            if let Some(n) = tx.node(&c).await? {
                children.push(n);
            }
        }
        tx.rollback().await?;
        let parents = self.visible(&call.actor.user, parents).await?;
        let mut children = self.visible(&call.actor.user, children).await?;
        children.sort_by_key(|n| (n.archived, n.name.to_lowercase()));
        let mut out = node_json(&node);
        out["parents"] = json!(
            parents
                .iter()
                .map(|p| json!({ "id": p.id().to_string(), "name": p.name }))
                .collect::<Vec<_>>()
        );
        out["children"] = json!(children.iter().map(node_json).collect::<Vec<_>>());
        Ok(out)
    }

    async fn list(&self, call: &ExecCall) -> Result<Value, ExecError> {
        let parent = self.node(&call.input).await?;
        let mut tx = self.store.begin().await?;
        let nodes = match &parent {
            Some(p) => {
                let mut v = Vec::new();
                for c in tx.children(&p.key).await? {
                    if let Some(n) = tx.node(&c).await? {
                        v.push(n);
                    }
                }
                v
            }
            None => tx.roots().await?,
        };
        tx.rollback().await?;
        let mut nodes = self.visible(&call.actor.user, nodes).await?;
        if parent.is_none() {
            // At the top level: also the spaces whose parents are all hidden from the person.
            let mut tx = self.store.begin().await?;
            let mut below = Vec::new();
            for r in tx.roots().await? {
                below.extend(tx.nodes_below(&r.key).await?);
            }
            tx.rollback().await?;
            let below = self.visible(&call.actor.user, below).await?;
            let shown: BTreeSet<NodeKey> = nodes.iter().map(|n| n.key.clone()).collect();
            let seen: BTreeSet<NodeKey> = below.iter().map(|n| n.key.clone()).collect();
            for n in below {
                if !shown.contains(&n.key)
                    && !n
                        .parents
                        .iter()
                        .any(|p| seen.contains(p) || shown.contains(p))
                {
                    nodes.push(n);
                }
            }
        }
        nodes.sort_by_key(|n| (n.archived, n.name.to_lowercase()));
        nodes.dedup_by(|a, b| a.key == b.key);
        Ok(json!({
            "node": parent.as_ref().map(|p| p.id().to_string()),
            "spaces": nodes.iter().map(node_json).collect::<Vec<_>>(),
        }))
    }

    async fn tree(&self, call: &ExecCall) -> Result<Value, ExecError> {
        let max = call
            .input
            .get("max")
            .and_then(Value::as_u64)
            .map_or(TREE_DEFAULT, |m| {
                usize::try_from(m).unwrap_or(TREE_MAX).min(TREE_MAX)
            });
        let root = self.node(&call.input).await?;
        let mut tx = self.store.begin().await?;
        let mut all = match &root {
            Some(r) => {
                let mut v = tx.nodes_below(&r.key).await?;
                v.push(r.clone());
                v
            }
            None => {
                let roots = tx.roots().await?;
                let mut v = Vec::new();
                for r in &roots {
                    v.extend(tx.nodes_below(&r.key).await?);
                }
                v.extend(roots);
                v
            }
        };
        tx.rollback().await?;
        all.sort_by(|a, b| a.key.cmp(&b.key));
        all.dedup_by(|a, b| a.key == b.key);
        let all = self.visible(&call.actor.user, all).await?;
        let by_key: BTreeMap<NodeKey, &Node> = all.iter().map(|n| (n.key.clone(), n)).collect();
        // Breadth-first from the tops (nodes none of whose parents is shown), by name.
        let mut tops: Vec<&Node> = all
            .iter()
            .filter(|n| !n.parents.iter().any(|p| by_key.contains_key(p)))
            .collect();
        tops.sort_by_key(|n| (n.archived, n.name.to_lowercase()));
        let mut children: BTreeMap<&NodeKey, Vec<&Node>> = BTreeMap::new();
        for n in &all {
            for p in &n.parents {
                if by_key.contains_key(p) {
                    children.entry(p).or_default().push(n);
                }
            }
        }
        for v in children.values_mut() {
            v.sort_by_key(|n| (n.archived, n.name.to_lowercase()));
        }
        let mut out = Vec::new();
        let mut seen: BTreeSet<&NodeKey> = BTreeSet::new();
        let mut stack: Vec<(&Node, usize)> = tops.into_iter().rev().map(|n| (n, 0)).collect();
        let mut truncated = false;
        while let Some((n, depth)) = stack.pop() {
            if !seen.insert(&n.key) {
                continue;
            }
            if out.len() >= max {
                truncated = true;
                break;
            }
            let mut v = node_json(n);
            v["depth"] = json!(depth);
            out.push(v);
            if let Some(cs) = children.get(&n.key) {
                for c in cs.iter().rev() {
                    stack.push((c, depth + 1));
                }
            }
        }
        Ok(json!({
            "node": root.as_ref().map(|r| r.id().to_string()),
            "spaces": out, "truncated": truncated,
        }))
    }

    fn actions(&self, call: &ExecCall) -> Value {
        let up_to = match call.input.get("category").and_then(Value::as_str) {
            Some("expert") => Category::Expert,
            Some("all") => Category::Internal,
            _ => Category::Main,
        };
        let actions: Vec<Value> = self
            .catalog
            .offered(up_to)
            .iter()
            .filter(|d| self.catalog.unavailable(&d.name).is_none())
            .map(|d| {
                json!({
                    "name": d.name, "command": d.command, "aliases": d.aliases,
                    "category": d.category.as_str(), "summary": d.summary,
                    "args": d.args, "fields": fields(&d.input_schema),
                })
            })
            .collect();
        json!({ "category": up_to.as_str(), "actions": actions })
    }
}

/// The input fields of a schema: required ones as they are, optional ones in brackets.
pub fn fields(schema: &Value) -> Vec<String> {
    let required: BTreeSet<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|p| {
            p.keys()
                .map(|k| {
                    if required.contains(k.as_str()) {
                        k.clone()
                    } else {
                        format!("[{k}]")
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

#[async_trait]
impl Executor for ReadExecutor {
    async fn execute(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        entry: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let output = match call.action.as_str() {
            SPACE_VIEW => self.view(call).await?,
            SPACE_LIST => self.list(call).await?,
            SPACE_TREE => self.tree(call).await?,
            ACTION_LIST => self.actions(call),
            SPACE_PEOPLE => self.people(call).await?,
            other => return Err(ExecError::Unsupported(other.to_owned())),
        };
        if mode == ExecMode::Commit && call.journal {
            // Journaled on request (`journal = true` in a model's own copy): the read, not what it answered.
            let mut e = entry.clone();
            e.output = Some(json!({ "read": true }));
            journal::record(self.store.as_ref(), &e).await?;
        }
        Ok(ExecOutput {
            node: None,
            changes: Vec::new(),
            output,
        })
    }
}
