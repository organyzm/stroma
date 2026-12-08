// SPDX-License-Identifier: AGPL-3.0-or-later
//! `access.request` (stroma-08): a person who sees a space but may not act
//! there (a widget in read-only) asks for a right. Stroma tells the people who
//! hold `grant` on that space, in their command rooms (the approval flows'
//! notifier); it grants nothing by itself: one of them gives a role (`role.grant`,
//! the Tree widget). Through the write path like any action: authorized (the
//! model: `view` on the space), journaled with who was asked.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_actions::{
    Access, Catalog, CatalogError, ExecCall, ExecError, ExecMode, ExecOutput, Executor, ExecutorRef,
};
use stroma_graph::NodeRef;
use stroma_graph::ports::store::{CallStatus, GraphStore, JournalEntry};

use crate::runner::Notifier;

pub const ACCESS_REQUEST: &str = "access.request";
/// Name of this executor.
pub const EXECUTOR: &str = "access";
pub const SCHEMA: &str = include_str!("../../../schemas/actions/access.request.json");
/// The right asked for when the call names none.
pub const DEFAULT_PERMISSION: &str = "contribute";
/// Who is asked: the holders of this permission on the space.
pub const ASKED: &str = "grant";

/// Adds `access.request` to a catalog.
pub fn register(catalog: &mut Catalog) -> Result<(), CatalogError> {
    let schema: Value = serde_json::from_str(SCHEMA).map_err(|e| CatalogError::Schema {
        action: ACCESS_REQUEST.to_owned(),
        message: e.to_string(),
    })?;
    catalog.register(schema, ExecutorRef(EXECUTOR.to_owned()))
}

#[derive(Debug, Clone)]
pub struct AccessRequestExecutor {
    access: Arc<dyn Access>,
    graph: Arc<dyn GraphStore>,
    notifier: Arc<dyn Notifier>,
}

impl AccessRequestExecutor {
    pub fn new(
        access: Arc<dyn Access>,
        graph: Arc<dyn GraphStore>,
        notifier: Arc<dyn Notifier>,
    ) -> Self {
        Self {
            access,
            graph,
            notifier,
        }
    }
}

fn store(e: impl std::fmt::Display) -> ExecError {
    ExecError::Failed(e.to_string())
}

#[async_trait]
impl Executor for AccessRequestExecutor {
    async fn execute(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        if call.action != ACCESS_REQUEST {
            return Err(ExecError::Unsupported(call.action.clone()));
        }
        let raw = call
            .input
            .get("node")
            .and_then(Value::as_str)
            .ok_or_else(|| ExecError::Invalid("node is required".into()))?;
        let r = NodeRef::parse(raw).map_err(|e| ExecError::Invalid(e.to_string()))?;
        let mut tx = self.graph.begin().await.map_err(store)?;
        let node = match tx.resolve(&r).await.map_err(store)? {
            Some(res) => tx.node(&res.key).await.map_err(store)?,
            None => None,
        };
        let _ = tx.rollback().await;
        let node = node.ok_or_else(|| ExecError::NotFound(format!("no space {raw}")))?;
        let permission = call
            .input
            .get("permission")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_PERMISSION);
        let reason = call.input.get("reason").and_then(Value::as_str);
        let who = &call.actor.user;
        let audience = self
            .access
            .audience(&node.key)
            .await
            .map_err(|e| ExecError::Failed(e.to_string()))?;
        let mut holders = Vec::new();
        for u in audience.members {
            if &u != who
                && self
                    .access
                    .explain(&u, ASKED, &node.key)
                    .await
                    .is_ok_and(|e| e.allowed)
            {
                holders.push(u);
            }
        }
        let place = format!("\"{}\" ({})", node.name, node.id());
        let mut asked = Vec::new();
        let mut failed = Vec::new();
        if mode == ExecMode::Commit {
            let body = format!(
                "🙋 {who} asks for {permission} on {place}{}. Give a role there if you agree: !role.grant node={} user={who} role=member (or in the Tree widget). Stroma grants nothing by itself. Call {}.",
                reason.map(|r| format!(": \"{r}\"")).unwrap_or_default(),
                node.key,
                call.call_id,
            );
            for u in &holders {
                let content = json!({ "msgtype": "m.notice", "body": body });
                match self.notifier.send_to(u, content).await {
                    Ok(_) => asked.push(u.to_string()),
                    Err(e) => {
                        tracing::warn!(user = %u, error = %e, "access request not delivered");
                        failed.push(u.to_string());
                    }
                }
            }
        } else {
            asked = holders.iter().map(ToString::to_string).collect();
        }
        let output = json!({
            "node": node.key.as_str(), "permission": permission, "asked": asked, "not_reached": failed,
        });
        if mode == ExecMode::Commit {
            let mut entry = journal.clone();
            entry.status = CallStatus::Done;
            entry.output = Some(output.clone());
            let mut tx = self.graph.begin().await.map_err(store)?;
            tx.journal(&entry).await.map_err(store)?;
            tx.commit().await.map_err(store)?;
        }
        Ok(ExecOutput {
            node: Some(node.id()),
            changes: Vec::new(),
            output,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Mutex;

    use stroma_actions::{AccessError, Audience, Explanation};
    use stroma_graph::{Actor, NodeKey, UserId};

    use super::*;

    #[derive(Debug, Default)]
    struct Sent(Mutex<Vec<(String, String)>>);

    #[async_trait]
    impl Notifier for Sent {
        async fn send_to(&self, user: &UserId, content: Value) -> Result<(String, String), String> {
            let body = content["body"].as_str().unwrap_or_default().to_owned();
            self.0.lock().unwrap().push((user.to_string(), body));
            Ok(("!r:x".into(), "$e".into()))
        }
    }

    /// Alice owns (grant), Bob is a member, Carla a guest.
    #[derive(Debug)]
    struct Team;

    #[async_trait]
    impl Access for Team {
        async fn visible(
            &self,
            _u: &UserId,
            nodes: &[NodeKey],
        ) -> Result<BTreeSet<NodeKey>, AccessError> {
            Ok(nodes.iter().cloned().collect())
        }
        async fn audience(&self, _n: &NodeKey) -> Result<Audience, AccessError> {
            Ok(Audience {
                members: ["@alice:a.example", "@bob:a.example", "@carla:a.example"]
                    .iter()
                    .map(|u| UserId::parse(u).unwrap())
                    .collect(),
                moderators: BTreeSet::new(),
                invited: None,
            })
        }
        async fn explain(
            &self,
            u: &UserId,
            p: &str,
            _n: &NodeKey,
        ) -> Result<Explanation, AccessError> {
            let allowed = p == "view" || u.as_str() == "@alice:a.example";
            Ok(Explanation {
                allowed,
                reason: String::new(),
                path: Vec::new(),
            })
        }
    }

    #[tokio::test]
    async fn the_people_who_give_roles_are_told() {
        let graph = stroma_graph::mem::MemStore::new();
        let key = NodeKey::parse("k3x9a2").unwrap();
        let mut tx = graph.begin().await.unwrap();
        tx.insert_node(&stroma_graph::Node {
            key: key.clone(),
            slug: stroma_graph::Slug::parse("dupont").unwrap(),
            name: "Dupont".into(),
            kind: stroma_graph::KindName::parse("project").unwrap(),
            parents: Vec::new(),
            archived: false,
            hydration: stroma_graph::Hydration::Dormant,
            version: 0,
            description: None,
        })
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let sent = Arc::new(Sent::default());
        let ex = AccessRequestExecutor::new(Arc::new(Team), Arc::new(graph.clone()), sent.clone());
        let carla = Actor::person(UserId::parse("@carla:a.example").unwrap());
        let call = ExecCall {
            call_id: "c1".into(),
            actor: carla.clone(),
            action: ACCESS_REQUEST.into(),
            input: json!({ "node": key.as_str(), "permission": "contribute", "reason": "to send the quote" }),
            now_ms: 0,
        };
        let entry = stroma_actions::journal::entry("c1", ACCESS_REQUEST, &carla, &call.input, 0);
        let dry = ex.execute(&call, ExecMode::DryRun, &entry).await.unwrap();
        assert_eq!(dry.output["asked"], json!(["@alice:a.example"]));
        assert!(sent.0.lock().unwrap().is_empty(), "a dry run sends nothing");
        let out = ex.execute(&call, ExecMode::Commit, &entry).await.unwrap();
        assert_eq!(out.output["asked"], json!(["@alice:a.example"]));
        let got = sent.0.lock().unwrap().clone();
        assert_eq!(got.len(), 1);
        assert!(got[0].1.contains("@carla:a.example asks for contribute"));
        assert!(got[0].1.contains("to send the quote"));
    }
}
