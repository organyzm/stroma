// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tuples writer: the `tuples` subscriber of the change outbox and of the
//! authorization log. For each batch it collects the nodes whose tuples may
//! have changed, recomputes their tuples from Postgres ([`Engine::tuples_of`]),
//! and writes **only the difference** with what OpenFGA holds (the mirror,
//! `authz_tuples`), by batches of 100. If a batch fails, the cursors do not
//! move: the whole step is taken again (writes are idempotent:
//! `on_duplicate: ignore`, `on_missing: ignore`).
//!
//! Also here: root owners (the person who creates a root, or moves a node to
//! the top level, becomes its owner when it has none; subscriber `owners`),
//! and the creator's role of a kind (`creator:`: the person who creates a node
//! of that kind gets that role there when she holds none given there; never
//! for a node written by an import, whose file says all its roles),
//! and whether OpenFGA is behind Postgres.

use std::collections::BTreeSet;

use serde_json::json;
use stroma_graph::{Actor, ChangeEvent, NodeKey};

use crate::compile::{compile, fingerprint};
use crate::model::OWNER;
use crate::store::{AuthzChange, AuthzError, Write, WriteCtx};
use crate::tuple::{Tuple, node_object};
use crate::{Authz, OWNERS, TUPLES};

/// Meta key of the OpenFGA model in use.
pub const META_MODEL: &str = "fga_model";

impl Authz {
    /// Gives the owner role of a root to the person who made it a root, when
    /// it has no owner (idempotent; also run before each decision so that a
    /// root can be used at once).
    pub async fn catch_up_owners(&self) -> Result<usize, AuthzError> {
        self.subscribe_once().await?;
        let mut done = 0;
        loop {
            let items = self.feed().poll(OWNERS, 500).await?;
            let Some(last) = items.last().map(|i| i.seq) else {
                return Ok(done);
            };
            for item in &items {
                let key = match &item.change.event {
                    ChangeEvent::NodeCreated { node } if node.parents.is_empty() => {
                        node.key.clone()
                    }
                    // an import writes the file's roles and nothing else: its operator is no creator
                    ChangeEvent::NodeCreated { .. } if item.change.imported => continue,
                    // A barrier (`inherit: false`) keeps an owner like a root: its creator.
                    ChangeEvent::NodeCreated { node } if self.engine.is_barrier(&node.kind) => {
                        node.key.clone()
                    }
                    // A node that becomes a barrier: who made it one runs it, when nobody does.
                    ChangeEvent::KindChanged { key, from, to }
                        if self.engine.is_barrier(to) && !self.engine.is_barrier(from) =>
                    {
                        key.clone()
                    }
                    ChangeEvent::NodeCreated { node } => {
                        let role = self.engine.kind_def(&node.kind).and_then(|d| d.creator);
                        if let (Some(role), Some(actor)) = (role, &item.change.actor)
                            && self
                                .give_creator_role(
                                    &node.key,
                                    actor,
                                    &role,
                                    item.change.call_id.clone(),
                                )
                                .await?
                        {
                            done += 1;
                        }
                        continue;
                    }
                    ChangeEvent::NodeMoved { key, to: None, .. } => key.clone(),
                    _ => continue,
                };
                if let Some(actor) = &item.change.actor
                    && self
                        .make_owner_if_none(&key, actor, item.change.call_id.clone())
                        .await?
                {
                    done += 1;
                }
            }
            self.feed().ack(OWNERS, last).await?;
        }
    }

    /// The role a kind gives to the person who creates a node of it
    /// (`creator:`), unless she already holds a role given on that node.
    async fn give_creator_role(
        &self,
        key: &NodeKey,
        actor: &Actor,
        role: &str,
        call_id: Option<String>,
    ) -> Result<bool, AuthzError> {
        if !self.model().roles.contains_key(role) {
            tracing::warn!(role, node = %key, "authz: the kind's creator role is not a role of the model");
            return Ok(false);
        }
        let held = self
            .store()
            .grants_on(std::slice::from_ref(key))
            .await?
            .iter()
            .any(|g| g.user == actor.user);
        if held {
            return Ok(false);
        }
        let w = Write::Grant {
            node: key.clone(),
            user: actor.user.clone(),
            role: role.to_owned(),
        };
        let ctx = WriteCtx {
            by: Some(actor.user.clone()),
            call_id,
            journal: None,
            only_if_none: false,
            ..Default::default()
        };
        match self.store().write(&w, &ctx).await {
            Ok(c) => {
                if c.is_some() {
                    self.bump();
                    self.wake.notify_waiters();
                }
                Ok(c.is_some())
            }
            Err(AuthzError::NotFound(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    async fn make_owner_if_none(
        &self,
        key: &NodeKey,
        actor: &Actor,
        call_id: Option<String>,
    ) -> Result<bool, AuthzError> {
        let has_owner = self
            .store()
            .grants_on(std::slice::from_ref(key))
            .await?
            .iter()
            .any(|g| g.role == OWNER);
        if has_owner {
            return Ok(false);
        }
        let w = Write::Grant {
            node: key.clone(),
            user: actor.user.clone(),
            role: OWNER.to_owned(),
        };
        let ctx = WriteCtx {
            by: Some(actor.user.clone()),
            call_id,
            journal: None,
            only_if_none: false,
            ..Default::default()
        };
        match self.store().write(&w, &ctx).await {
            Ok(c) => {
                if c.is_some() {
                    self.bump();
                    self.wake.notify_waiters();
                }
                Ok(c.is_some())
            }
            Err(AuthzError::NotFound(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Some change of Postgres has not been through the tuples writer yet
    /// (OpenFGA may be behind; cached decisions may be stale).
    pub async fn lagging(&self) -> Result<bool, AuthzError> {
        self.subscribe_once().await?;
        Ok(!self.feed().poll(TUPLES, 1).await?.is_empty()
            || !self.store().log_poll(TUPLES, 1).await?.is_empty())
    }

    /// Makes sure OpenFGA has the compiled model (written only when it changed).
    pub async fn ensure_model(&self) -> Result<String, AuthzError> {
        let Some(fga) = self.fga() else {
            return Err(AuthzError::Other("no OpenFGA configured".into()));
        };
        if let Some(id) = fga.model_id() {
            return Ok(id);
        }
        let compiled = compile(self.model());
        let fp = fingerprint(&compiled);
        if let Some(m) = self.store().meta_get(META_MODEL).await?
            && m.get("store").and_then(|v| v.as_str()) == Some(fga.store_id())
            && m.get("fingerprint").and_then(|v| v.as_str()) == Some(fp.as_str())
            && let Some(id) = m.get("id").and_then(|v| v.as_str())
        {
            fga.set_model_id(id.to_owned());
            return Ok(id.to_owned());
        }
        let id = fga
            .write_model(&compiled)
            .await
            .map_err(|e| AuthzError::Other(e.to_string()))?;
        self.store()
            .meta_set(
                META_MODEL,
                &json!({ "store": fga.store_id(), "fingerprint": fp, "id": id, "model": self.model().name }),
            )
            .await?;
        tracing::info!(model = %self.model().name, id, "authz: model written to OpenFGA");
        Ok(id)
    }

    /// One step of the tuples writer: up to `limit` changes of each source.
    /// Returns how many changes were taken into account.
    pub async fn tuples_once(&self, limit: u32) -> Result<usize, AuthzError> {
        self.catch_up_owners().await?;
        let items = self.feed().poll(TUPLES, limit).await?;
        let logs = self.store().log_poll(TUPLES, limit).await?;
        if items.is_empty() && logs.is_empty() {
            return Ok(0);
        }
        let mut dirty: BTreeSet<NodeKey> = BTreeSet::new();
        for item in &items {
            match &item.change.event {
                ChangeEvent::NodeCreated { node } => {
                    dirty.insert(node.key.clone());
                }
                ChangeEvent::ParentAdded { key, gained, .. } => {
                    dirty.extend(self.engine.subtree(key).await?);
                    dirty.extend(gained.iter().cloned());
                }
                ChangeEvent::ParentRemoved { key, lost, .. } => {
                    dirty.extend(self.engine.subtree(key).await?);
                    dirty.extend(lost.iter().cloned());
                }
                ChangeEvent::NodeMoved {
                    key, gained, lost, ..
                } => {
                    dirty.extend(self.engine.subtree(key).await?);
                    dirty.extend(gained.iter().cloned());
                    dirty.extend(lost.iter().cloned());
                }
                // `from_parents` of the kind: its `shared_by` tuples; `inherit`: what reaches
                // it and below it, and the insiders of the roots above it.
                ChangeEvent::KindChanged { key, from, to } => {
                    dirty.insert(key.clone());
                    if self.engine.is_barrier(from) != self.engine.is_barrier(to) {
                        dirty.extend(self.engine.subtree(key).await?);
                        dirty.extend(self.engine.ancestors_all(key).await?);
                    }
                }
                _ => {}
            }
        }
        for (_, c) in &logs {
            match c {
                AuthzChange::RoleGranted { node, .. } | AuthzChange::RoleRevoked { node, .. } => {
                    dirty.insert(node.clone());
                    dirty.extend(self.engine.roots_of(node).await?);
                }
                AuthzChange::VisibilitySet { node, .. } => {
                    dirty.extend(self.engine.subtree(node).await?);
                }
            }
        }
        if let Some(fga) = self.fga() {
            self.ensure_model().await?;
            let desired = self.engine.tuples_of(&dirty).await?;
            let objects: Vec<String> = dirty.iter().map(node_object).collect();
            let have = self.store().mirror(Some(&objects)).await?;
            let add: Vec<Tuple> = desired.difference(&have).cloned().collect();
            let remove: Vec<Tuple> = have.difference(&desired).cloned().collect();
            if !add.is_empty() || !remove.is_empty() {
                let store = self.store().clone();
                fga.write(&add, &remove, |a, r| {
                    let store = store.clone();
                    async move {
                        store
                            .mirror_apply(&a, &r)
                            .await
                            .map_err(|e| crate::fga::FgaError(e.to_string()))
                    }
                })
                .await
                .map_err(|e| AuthzError::Other(e.to_string()))?;
                tracing::info!(
                    nodes = dirty.len(),
                    added = add.len(),
                    removed = remove.len(),
                    "authz: tuples written"
                );
            }
        }
        if let Some(last) = items.last() {
            self.feed().ack(TUPLES, last.seq).await?;
        }
        if let Some((seq, _)) = logs.last() {
            self.store().log_ack(TUPLES, *seq).await?;
        }
        self.bump();
        Ok(items.len() + logs.len())
    }
}
