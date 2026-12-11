// SPDX-License-Identifier: AGPL-3.0-or-later
//! Room membership from roles (second output of the model; replaces the v0
//! rule of `stroma-matrix/src/projection/membership.rs`).
//!
//! The rooms @stroma created stay `invite` (D16): @stroma invites the people
//! who have a role on the node or above it, removes those who no longer
//! have one, and gives level 50 to those who moderate (owners). It acts only
//! for the **people concerned**, never the whole tree:
//!
//! - a role given or removed (log reader `rooms`): that person, in the rooms
//!   of the node and below it;
//! - a node moved, or a parent added or removed (outbox subscriber `rooms`):
//!   the people with a role on the ancestors gained or lost, in the rooms of
//!   the moved subtree.
//!
//! A role given also tells the person's own rooms with Stroma ([`Arrivals`],
//! stroma-16): their command center and Impulse are opened when they have
//! none, and Impulse says what they received.
//!
//! New rooms get their members from the projection (`Access::audience`).
//! Adopted rooms keep their own members: their admins decide. Leaving a room
//! never removes a role (the model keeps "every root has an owner"; anyone can
//! leave a room, D-stroma-00 C5). Works for people of any homeserver
//! (federation: designed for, not tested).

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_graph::{ChangeEvent, Hydration, NodeKey, RoomId, RoomOrigin, UserId};
use stroma_matrix::{MatrixApi, StateEvent};

use crate::store::AuthzError;
use crate::{Authz, ROOMS};

/// Level of the moderators of a room (invite, D23).
pub const MODERATOR: i64 = 50;

fn membership<'s>(state: &'s [StateEvent], user: &str) -> Option<&'s str> {
    state
        .iter()
        .find(|e| e.event_type == "m.room.member" && e.state_key == user)
        .and_then(|e| e.content.get("membership"))
        .and_then(Value::as_str)
}

fn matrix_err(e: stroma_matrix::MatrixError) -> AuthzError {
    if e.is_transient() {
        AuthzError::Store(stroma_graph::ports::store::StoreError::Retry(e.to_string()))
    } else {
        AuthzError::Other(e.to_string())
    }
}

/// What happens for a person who receives a role (stroma-16: their command
/// center opened, the news in Impulse). Called in a task of its own: it never
/// holds the membership worker.
#[async_trait]
pub trait Arrivals: Send + Sync + fmt::Debug {
    async fn granted(&self, user: &UserId, node: &NodeKey, role: &str, by: Option<&UserId>);
}

/// The room membership worker.
#[derive(Debug, Clone)]
pub struct Rooms {
    authz: Arc<Authz>,
    matrix: Arc<dyn MatrixApi>,
    arrivals: Option<Arc<dyn Arrivals>>,
}

/// What one step did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RoomsReport {
    pub changes: usize,
    pub invited: usize,
    pub removed: usize,
    pub levels: usize,
}

impl Rooms {
    pub fn new(authz: Arc<Authz>, matrix: Arc<dyn MatrixApi>) -> Self {
        Self {
            authz,
            matrix,
            arrivals: None,
        }
    }

    /// Tells `arrivals` of every role given.
    pub fn with_arrivals(mut self, arrivals: Arc<dyn Arrivals>) -> Self {
        self.arrivals = Some(arrivals);
        self
    }

    /// One step: up to `limit` entries of the log, then of the outbox. Stops
    /// at the first transient failure without moving the cursor past it.
    pub async fn run_once(&self, limit: u32) -> Result<RoomsReport, AuthzError> {
        self.authz.subscribe_once().await?;
        let mut report = RoomsReport::default();
        for (seq, c) in self.authz.store().log_poll(ROOMS, limit).await? {
            if let Some(user) = c.user() {
                self.apply(c.node(), &BTreeSet::from([user.clone()]), &mut report)
                    .await?;
            }
            if let (
                Some(a),
                crate::store::AuthzChange::RoleGranted {
                    node,
                    user,
                    role,
                    by,
                    ..
                },
            ) = (&self.arrivals, &c)
            {
                let (a, node, user, role, by) = (
                    a.clone(),
                    node.clone(),
                    user.clone(),
                    role.clone(),
                    by.clone(),
                );
                tokio::spawn(async move { a.granted(&user, &node, &role, by.as_ref()).await });
            }
            self.authz.store().log_ack(ROOMS, seq).await?;
            report.changes += 1;
        }
        for item in self.authz.feed().poll(ROOMS, limit).await? {
            let concerned = match &item.change.event {
                ChangeEvent::ParentAdded { key, gained, .. } => Some((key, gained.clone())),
                ChangeEvent::ParentRemoved { key, lost, .. } => Some((key, lost.clone())),
                ChangeEvent::NodeMoved {
                    key, gained, lost, ..
                } => Some((key, gained.iter().chain(lost).cloned().collect())),
                _ => None,
            };
            if let Some((key, above)) = concerned
                && !above.is_empty()
            {
                let people: BTreeSet<UserId> = self
                    .authz
                    .store()
                    .grants_on(&above)
                    .await?
                    .into_iter()
                    .map(|g| g.user)
                    .collect();
                if !people.is_empty() {
                    self.apply(key, &people, &mut report).await?;
                }
            }
            self.authz.feed().ack(ROOMS, item.seq).await?;
            report.changes += 1;
        }
        Ok(report)
    }

    /// The rooms @stroma created at `key` and below it, and whether each is
    /// (effectively) archived: nobody is invited to an archived room.
    async fn rooms_below(
        &self,
        key: &NodeKey,
    ) -> Result<Vec<(NodeKey, String, RoomId, bool)>, AuthzError> {
        let mut tx = self.authz.engine.graph.begin().await?;
        let mut nodes = tx.nodes_below(key).await?;
        if let Some(n) = tx.node(key).await? {
            nodes.push(n);
        }
        let mut out = Vec::new();
        for n in nodes {
            if let Hydration::Ready {
                room_id,
                origin: RoomOrigin::Created,
            } = n.hydration
            {
                let archived = n.archived || tx.has_archived_ancestor(&n.key).await?;
                out.push((n.key, n.name, room_id, archived));
            }
        }
        tx.rollback().await?;
        Ok(out)
    }

    /// Brings `people` in line in the rooms at `key` and below.
    pub async fn apply(
        &self,
        key: &NodeKey,
        people: &BTreeSet<UserId>,
        report: &mut RoomsReport,
    ) -> Result<(), AuthzError> {
        let me = self.matrix.me().to_string();
        for (node, name, room, archived) in self.rooms_below(key).await? {
            let audience = self.authz.engine.audience(&node).await?;
            let state = self.matrix.room_state(&room).await.map_err(matrix_err)?;
            for u in people {
                if u.as_str() == me {
                    continue;
                }
                // May be there (a role that holds on the node); invited by Stroma
                // itself unless the kind says `members: here` and the role is above.
                let want = audience.members.contains(u);
                let invite = audience.to_invite().contains(u);
                let now = membership(&state, u.as_str());
                let result = if invite
                    && !archived
                    && !matches!(now, Some("join" | "invite" | "ban"))
                {
                    report.invited += 1;
                    tracing::info!(room = %room, user = %u, node = %node, "authz: invited (role)");
                    self.matrix.invite(&room, u).await
                } else if !want && matches!(now, Some("join" | "invite")) {
                    report.removed += 1;
                    tracing::info!(room = %room, user = %u, node = %node, "authz: removed (no role)");
                    self.matrix
                        .kick(&room, u, &format!("no role on {name} any more"))
                        .await
                } else {
                    Ok(())
                };
                if let Err(e) = result {
                    if e.is_transient() {
                        return Err(matrix_err(e));
                    }
                    tracing::warn!(room = %room, user = %u, error = %e, "authz: membership not changed");
                }
            }
            // Moderators: level 50 for those who hold `moderate`, nothing for the others.
            let Some(pl) = state
                .iter()
                .find(|e| e.event_type == "m.room.power_levels" && e.state_key.is_empty())
            else {
                continue;
            };
            let mut content = pl.content.clone();
            let mut changed = false;
            {
                let users = content
                    .as_object_mut()
                    .map(|o| o.entry("users").or_insert_with(|| json!({})));
                if let Some(Value::Object(users)) = users {
                    for u in people {
                        if u.as_str() == me {
                            continue;
                        }
                        let have = users.get(u.as_str()).and_then(Value::as_i64);
                        let want = audience.moderators.contains(u).then_some(MODERATOR);
                        if have != want {
                            changed = true;
                            match want {
                                Some(l) => {
                                    users.insert(u.to_string(), json!(l));
                                }
                                None => {
                                    users.remove(u.as_str());
                                }
                            }
                        }
                    }
                }
            }
            if changed {
                report.levels += 1;
                if let Err(e) = self
                    .matrix
                    .put_state(&room, "m.room.power_levels", "", &content)
                    .await
                {
                    if e.is_transient() {
                        return Err(matrix_err(e));
                    }
                    tracing::warn!(room = %room, error = %e, "authz: power levels not changed");
                }
            }
        }
        Ok(())
    }
}
