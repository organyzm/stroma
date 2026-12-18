// SPDX-License-Identifier: AGPL-3.0-or-later
//! Access: the read side of the authorization model, for the parts that are
//! not action calls: what a person may see (the tree, a node), who belongs in
//! the room of a node, and why a permission holds or not.
//!
//! Implemented by stroma-authz (04) from its model; [`OpenAccess`] (everyone
//! sees everything, nobody is invited by a role) exists for tests only.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use async_trait::async_trait;
use serde::Serialize;
use stroma_graph::{NodeKey, UserId};

/// The people who belong in the room of a node.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Audience {
    /// Everyone with a role that holds on the node (on it, or above it for a
    /// role of `scope: below`): who may be in its room.
    pub members: BTreeSet<UserId>,
    /// Those among them who moderate the room (power level 50).
    pub moderators: BTreeSet<UserId>,
    /// Those Stroma invites by itself, when not every member (a kind of
    /// `members: here`: those with a role on the node itself; the others
    /// enter on demand, `space.join`). `None`: every member.
    pub invited: Option<BTreeSet<UserId>>,
}

impl Audience {
    /// Who Stroma invites to the room by itself.
    pub fn to_invite(&self) -> &BTreeSet<UserId> {
        self.invited.as_ref().unwrap_or(&self.members)
    }
}

/// Why a permission holds, or not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Explanation {
    pub allowed: bool,
    /// One line for people, e.g. `member on Web (3 levels above)`.
    pub reason: String,
    /// The nodes from the asked one up to where the right comes from (ids).
    pub path: Vec<String>,
}

/// A failure to read the model's facts: callers fail closed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("access: {0}")]
pub struct AccessError(pub String);

#[async_trait]
pub trait Access: Send + Sync + fmt::Debug {
    /// The nodes among `nodes` that `user` may see (permission `view`).
    async fn visible(
        &self,
        user: &UserId,
        nodes: &[NodeKey],
    ) -> Result<BTreeSet<NodeKey>, AccessError>;

    /// Who belongs in the room of `node`.
    async fn audience(&self, node: &NodeKey) -> Result<Audience, AccessError>;

    /// Whether `user` holds `permission` on `node`, and why.
    async fn explain(
        &self,
        user: &UserId,
        permission: &str,
        node: &NodeKey,
    ) -> Result<Explanation, AccessError>;

    /// The visibility set on each of `nodes` by itself (`private`, `internal`,
    /// `public`; the model's default where none was set), not what it draws
    /// from its ancestors: what a client shows next to a node it may see (an
    /// app ranges the spaces made public apart). Empty when the model keeps
    /// no visibilities.
    async fn visibilities(
        &self,
        _nodes: &[NodeKey],
    ) -> Result<BTreeMap<NodeKey, &'static str>, AccessError> {
        Ok(BTreeMap::new())
    }

    /// The node and its ancestors whose roles reach it (never past a barrier, a kind
    /// `inherit: false`): where something given "here and below" holds for it. By default the node
    /// alone.
    async fn reach(&self, node: &NodeKey) -> Result<Vec<NodeKey>, AccessError> {
        Ok(vec![node.clone()])
    }
}

/// Everyone sees everything; nobody belongs in a room by a role. For tests
/// only: never wired by the daemon.
#[derive(Debug, Clone, Copy, Default)]
pub struct OpenAccess;

#[async_trait]
impl Access for OpenAccess {
    async fn visible(
        &self,
        _user: &UserId,
        nodes: &[NodeKey],
    ) -> Result<BTreeSet<NodeKey>, AccessError> {
        Ok(nodes.iter().cloned().collect())
    }

    async fn audience(&self, _node: &NodeKey) -> Result<Audience, AccessError> {
        Ok(Audience::default())
    }

    async fn explain(
        &self,
        _user: &UserId,
        permission: &str,
        _node: &NodeKey,
    ) -> Result<Explanation, AccessError> {
        Ok(Explanation {
            allowed: true,
            reason: format!("open access ({permission})"),
            path: Vec::new(),
        })
    }
}
