// SPDX-License-Identifier: AGPL-3.0-or-later
//! The actions of roles and visibility (`role.grant`, `role.revoke`,
//! `space.set_visibility`) and entering a room on demand (`space.join`),
//! run by the `authz` executor through the same
//! write path as every action: catalog, schema, Authorizer, Gate, journal.
//! Each write is one transaction with its journal entry
//! ([`AuthzStore::write`](crate::store::AuthzStore::write)).

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_actions::{
    Catalog, CatalogError, ExecCall, ExecError, ExecMode, ExecOutput, Executor, ExecutorRef,
};
use stroma_graph::ports::store::{JournalEntry, StoreError};
use stroma_graph::{Hydration, NodeRef, RoomOrigin, UserId};

use crate::Authz;
use crate::model::Visibility;
use crate::store::{AuthzError, Grant, Write, WriteCtx};

pub const ROLE_GRANT: &str = "role.grant";
pub const ROLE_REVOKE: &str = "role.revoke";
pub const SPACE_SET_VISIBILITY: &str = "space.set_visibility";
pub const SPACE_JOIN: &str = "space.join";
pub const MEMBER_JOIN: &str = "member.join";
/// Every role of a person in a space and below it, barriers included (stroma-19).
pub const MEMBER_REMOVE: &str = "member.remove";
pub use crate::invitations::MEMBER_INVITE;
/// Name of the executor in the catalog.
pub const EXECUTOR: &str = "authz";

/// Schemas of the actions of this crate, embedded at build time.
pub const AUTHZ_SCHEMAS: [&str; 6] = [
    ROLE_GRANT,
    ROLE_REVOKE,
    SPACE_SET_VISIBILITY,
    SPACE_JOIN,
    MEMBER_JOIN,
    MEMBER_REMOVE,
];

/// Adds the actions of roles and visibility to a catalog.
pub fn register(catalog: &Catalog) -> Result<(), CatalogError> {
    for name in AUTHZ_SCHEMAS {
        catalog.register_socle(name, ExecutorRef(EXECUTOR.to_owned()))?;
    }
    Ok(())
}

/// The `authz` executor.
#[derive(Debug, Clone)]
pub struct AuthzExecutor {
    authz: Arc<Authz>,
}

impl AuthzExecutor {
    pub fn new(authz: Arc<Authz>) -> Self {
        Self { authz }
    }
}

fn write_err(e: AuthzError) -> ExecError {
    match e {
        AuthzError::LastOwner { .. } => ExecError::Store(StoreError::Conflict(e.to_string())),
        AuthzError::NotFound(s) => ExecError::NotFound(s),
        AuthzError::Store(s) => ExecError::Store(s),
        AuthzError::Other(s) => ExecError::Store(StoreError::Backend(s)),
    }
}

fn field<'a>(input: &'a Value, name: &str) -> Result<&'a str, ExecError> {
    input
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| ExecError::Invalid(format!("{name} is required")))
}

impl AuthzExecutor {
    /// `member.remove`: every role of the person on the node and below it,
    /// through barriers (`inherit: false`): who leaves an organisation keeps
    /// nothing in it, her own spaces included (decision of 2026-12-01). The
    /// node's own role first, so that the last owner of a root refuses before
    /// anything is removed; a barrier below may be left without owner (it stays,
    /// nobody's and seen by nobody, until the administrator gives it one:
    /// `stroma owner`).
    async fn remove(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
        node: &stroma_graph::Node,
    ) -> Result<ExecOutput, ExecError> {
        let user = UserId::parse(field(&call.input, "user")?)
            .map_err(|e| ExecError::Invalid(e.to_string()))?;
        let engine = &self.authz.engine;
        let below: Vec<stroma_graph::NodeKey> = engine
            .subtree(&node.key)
            .await
            .map_err(write_err)?
            .into_iter()
            .collect();
        let mut grants: Vec<Grant> = self
            .authz
            .store()
            .grants_on(&below)
            .await
            .map_err(write_err)?
            .into_iter()
            .filter(|g| g.user == user)
            .collect();
        grants.sort_by_key(|g| g.node != node.key);
        let mut nodes = std::collections::BTreeMap::new();
        {
            let mut tx = engine.graph.begin().await?;
            for g in &grants {
                if let Some(n) = tx.node(&g.node).await? {
                    nodes.insert(g.node.clone(), n);
                }
            }
            tx.rollback().await?;
        }
        let removed: Vec<Value> = grants
            .iter()
            .map(|g| {
                json!({ "node": nodes.get(&g.node).map_or_else(|| g.node.to_string(), |n| n.id().to_string()),
                        "role": g.role })
            })
            .collect();
        let mut output = json!({
            "node": node.id().to_string(), "user": user.as_str(), "removed": removed,
        });
        if mode == ExecMode::DryRun {
            return Ok(ExecOutput {
                node: Some(node.id()),
                changes: Vec::new(),
                output,
            });
        }
        let mut changed = false;
        for g in &grants {
            let ctx = WriteCtx {
                by: Some(call.actor.user.clone()),
                call_id: Some(call.call_id.clone()),
                orphan_barrier: g.node != node.key,
                ..WriteCtx::default()
            };
            let w = Write::Revoke {
                node: g.node.clone(),
                user: user.clone(),
            };
            match self.authz.store().write(&w, &ctx).await {
                Ok(c) => changed |= c.is_some(),
                // Removed meanwhile.
                Err(AuthzError::NotFound(_)) => {}
                Err(e) => return Err(write_err(e)),
            }
        }
        // The barriers she owned that nobody owns any more.
        let mut orphaned = Vec::new();
        for g in grants
            .iter()
            .filter(|g| g.role == crate::model::OWNER && g.node != node.key)
        {
            let Some(n) = nodes.get(&g.node) else {
                continue;
            };
            if !engine.is_barrier(&n.kind) {
                continue;
            }
            let owned = self
                .authz
                .store()
                .grants_on(std::slice::from_ref(&g.node))
                .await
                .map_err(write_err)?
                .iter()
                .any(|o| o.role == crate::model::OWNER);
            if !owned {
                orphaned.push(json!(n.id().to_string()));
            }
        }
        output["orphaned"] = json!(orphaned);
        output["changed"] = json!(changed);
        let mut entry = journal.clone();
        entry.output = Some(output.clone());
        stroma_actions::journal::record(engine.graph.as_ref(), &entry).await?;
        if changed {
            self.authz.bump();
            self.authz.wake.notify_waiters();
        }
        Ok(ExecOutput {
            node: Some(node.id()),
            changes: Vec::new(),
            output,
        })
    }

    /// `space.join`: the caller is invited to the room of the node (the
    /// Authorizer checked that a role of theirs holds there).
    async fn join(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
        node: &stroma_graph::Node,
    ) -> Result<ExecOutput, ExecError> {
        let (room, origin) = match &node.hydration {
            Hydration::Ready { room_id, origin } => (room_id.clone(), *origin),
            _ => {
                return Err(ExecError::Invalid(format!(
                    "{} has no room yet: open it first (space.hydrate)",
                    node.name
                )));
            }
        };
        if origin != RoomOrigin::Created {
            return Err(ExecError::Invalid(format!(
                "the room of {} was adopted: its administrators invite",
                node.name
            )));
        }
        let archived = {
            let mut tx = self.authz.engine.graph.begin().await?;
            let a = node.archived || tx.has_archived_ancestor(&node.key).await?;
            tx.rollback().await?;
            a
        };
        if archived {
            return Err(ExecError::Invalid(format!(
                "{} is archived: nobody enters its room",
                node.name
            )));
        }
        let user = &call.actor.user;
        let mut output = json!({
            "node": node.id().to_string(), "room": room.as_str(), "user": user.as_str(),
        });
        if mode == ExecMode::DryRun {
            return Ok(ExecOutput {
                node: Some(node.id()),
                changes: Vec::new(),
                output,
            });
        }
        let Some(matrix) = self.authz.matrix() else {
            return Err(ExecError::Failed("no Matrix connection".into()));
        };
        let state = matrix
            .room_state(&room)
            .await
            .map_err(|e| ExecError::Failed(e.to_string()))?;
        let now = state
            .iter()
            .find(|e| e.event_type == "m.room.member" && e.state_key == user.as_str())
            .and_then(|e| e.content.get("membership"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let invited = match now.as_deref() {
            Some("join" | "invite") => false,
            Some("ban") => {
                return Err(ExecError::Invalid(format!(
                    "{user} is banned from the room of {}",
                    node.name
                )));
            }
            _ => {
                matrix
                    .invite(&room, user)
                    .await
                    .map_err(|e| ExecError::Failed(e.to_string()))?;
                tracing::info!(room = %room, user = %user, node = %node.key, "authz: invited (on demand)");
                true
            }
        };
        output["invited"] = json!(invited);
        output["membership"] = json!(if invited {
            "invite"
        } else {
            now.as_deref().unwrap_or("invite")
        });
        let mut entry = journal.clone();
        entry.output = Some(output.clone());
        stroma_actions::journal::record(self.authz.engine.graph.as_ref(), &entry).await?;
        Ok(ExecOutput {
            node: Some(node.id()),
            changes: Vec::new(),
            output,
        })
    }
}

#[async_trait]
impl Executor for AuthzExecutor {
    async fn execute(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let r = NodeRef::parse(field(&call.input, "node")?)
            .map_err(|e| ExecError::Invalid(e.to_string()))?;
        let node = {
            let mut tx = self.authz.engine.graph.begin().await?;
            let resolved = tx.resolve(&r).await?;
            let node = match resolved {
                Some(res) => tx.node(&res.key).await?,
                None => None,
            };
            tx.rollback().await?;
            node.ok_or_else(|| ExecError::NotFound(r.to_string()))?
        };
        if call.action == SPACE_JOIN {
            return self.join(call, mode, journal, &node).await;
        }
        if call.action == MEMBER_REMOVE {
            return self.remove(call, mode, journal, &node).await;
        }
        let user = || {
            UserId::parse(field(&call.input, "user")?)
                .map_err(|e| ExecError::Invalid(e.to_string()))
        };
        if call.action == MEMBER_JOIN {
            // The person who joins is who asked (the journal's caller), even when
            // the call runs with the authority of who approved the request.
            let joiner = journal.actor.user.clone();
            let role = field(&call.input, "role")?;
            let current = self
                .authz
                .engine
                .role_of(&joiner, &node.key)
                .await
                .map_err(|e| ExecError::Failed(e.to_string()))?;
            if current
                .as_deref()
                .is_some_and(|c| self.authz.model().includes(c, role))
            {
                let output = json!({ "node": node.id().to_string(), "user": joiner.as_str(),
                                     "role": role, "changed": false, "held": current });
                if mode == ExecMode::Commit {
                    let mut entry = journal.clone();
                    entry.output = Some(output.clone());
                    stroma_actions::journal::record(self.authz.engine.graph.as_ref(), &entry)
                        .await?;
                }
                return Ok(ExecOutput {
                    node: Some(node.id()),
                    changes: Vec::new(),
                    output,
                });
            }
        }
        let w = match call.action.as_str() {
            MEMBER_JOIN => {
                let role = field(&call.input, "role")?;
                if !self.authz.model().joins.contains_key(role) {
                    return Err(ExecError::Invalid(format!("no entry for {role}")));
                }
                Write::Grant {
                    node: node.key.clone(),
                    user: journal.actor.user.clone(),
                    role: role.to_owned(),
                }
            }
            ROLE_GRANT => {
                let role = field(&call.input, "role")?;
                if !self.authz.model().has_role(role) {
                    return Err(ExecError::Invalid(format!("unknown role {role}")));
                }
                Write::Grant {
                    node: node.key.clone(),
                    user: user()?,
                    role: role.to_owned(),
                }
            }
            ROLE_REVOKE => Write::Revoke {
                node: node.key.clone(),
                user: user()?,
            },
            SPACE_SET_VISIBILITY => {
                let v = field(&call.input, "visibility")?;
                Write::SetVisibility {
                    node: node.key.clone(),
                    visibility: Visibility::parse(v)
                        .ok_or_else(|| ExecError::Invalid(format!("visibility {v}")))?,
                }
            }
            other => return Err(ExecError::Unsupported(other.to_owned())),
        };
        let mut output = json!({ "node": node.id().to_string() });
        match &w {
            Write::Grant { user, role, .. } => {
                output["user"] = json!(user.as_str());
                output["role"] = json!(role);
            }
            Write::Revoke { user, .. } => output["user"] = json!(user.as_str()),
            Write::SetVisibility { visibility, .. } => {
                output["visibility"] = json!(visibility.as_str());
            }
        }
        if mode == ExecMode::DryRun {
            return Ok(ExecOutput {
                node: Some(node.id()),
                changes: Vec::new(),
                output,
            });
        }
        let mut entry = journal.clone();
        entry.output = Some(output.clone());
        let ctx = WriteCtx {
            by: Some(call.actor.user.clone()),
            call_id: Some(call.call_id.clone()),
            journal: Some(entry),
            only_if_none: false,
            ..Default::default()
        };
        let change = self
            .authz
            .store()
            .write(&w, &ctx)
            .await
            .map_err(write_err)?;
        output["changed"] = json!(change.is_some());
        if change.is_some() {
            self.authz.bump();
            self.authz.wake.notify_waiters();
        }
        Ok(ExecOutput {
            node: Some(node.id()),
            changes: Vec::new(),
            output,
        })
    }
}
