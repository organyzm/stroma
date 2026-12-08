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
use crate::store::{AuthzError, Write, WriteCtx};

pub const ROLE_GRANT: &str = "role.grant";
pub const ROLE_REVOKE: &str = "role.revoke";
pub const SPACE_SET_VISIBILITY: &str = "space.set_visibility";
pub const SPACE_JOIN: &str = "space.join";
pub const MEMBER_JOIN: &str = "member.join";
pub use crate::invitations::MEMBER_INVITE;
/// Name of the executor in the catalog.
pub const EXECUTOR: &str = "authz";

/// Schemas of the actions of this crate, embedded at build time.
pub const AUTHZ_SCHEMAS: [(&str, &str); 5] = [
    (
        ROLE_GRANT,
        include_str!("../../../schemas/actions/role.grant.json"),
    ),
    (
        ROLE_REVOKE,
        include_str!("../../../schemas/actions/role.revoke.json"),
    ),
    (
        SPACE_SET_VISIBILITY,
        include_str!("../../../schemas/actions/space.set_visibility.json"),
    ),
    (
        SPACE_JOIN,
        include_str!("../../../schemas/actions/space.join.json"),
    ),
    (
        MEMBER_JOIN,
        include_str!("../../../schemas/actions/member.join.json"),
    ),
];

/// Adds the actions of roles and visibility to a catalog.
pub fn register(catalog: &mut Catalog) -> Result<(), CatalogError> {
    for (name, text) in AUTHZ_SCHEMAS {
        let schema: Value = serde_json::from_str(text).map_err(|e| CatalogError::Schema {
            action: name.to_owned(),
            message: e.to_string(),
        })?;
        catalog.register(schema, ExecutorRef(EXECUTOR.to_owned()))?;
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

fn field<'a>(input: &'a Value, name: &str) -> Result<&'a str, ExecError> {
    input
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| ExecError::Invalid(format!("{name} is required")))
}

impl AuthzExecutor {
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
        };
        let change = self
            .authz
            .store()
            .write(&w, &ctx)
            .await
            .map_err(|e| match e {
                AuthzError::LastOwner { .. } => {
                    ExecError::Store(StoreError::Conflict(e.to_string()))
                }
                AuthzError::NotFound(s) => ExecError::NotFound(s),
                AuthzError::Store(s) => ExecError::Store(s),
                AuthzError::Other(s) => ExecError::Store(StoreError::Backend(s)),
            })?;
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
