// SPDX-License-Identifier: AGPL-3.0-or-later
//! The store port: transactions over the graph (Postgres in stroma-store,
//! [`MemStore`](crate::mem::MemStore) for tests).
//!
//! Every write of the graph runs in one [`GraphTx`]: lock the roots
//! involved ([`GraphTx::lock_for`]), read and check under the lock, write
//! nodes and edges (the store keeps the ancestors table in step), append the
//! changes to the outbox and the call to the journal, commit. Subscribers
//! read the outbox through [`ChangeFeed`], each at its own cursor.

use std::collections::BTreeSet;
use std::fmt;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::actor::{Actor, UserId};
use crate::change::Change;
use crate::ids::{Alias, NodeKey, NodeRef, Resolved, Slug, SlugMatch};
use crate::node::{Node, RoomId};
use crate::ports::held::{HeldCall, HeldEvent, HeldState, Solicitation};

/// A store failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    /// Transient (deadlock, serialization failure, concurrent commit): the
    /// whole transaction may be retried.
    #[error("transient failure, retry: {0}")]
    Retry(String),
    #[error("store failure: {0}")]
    Backend(String),
}

/// Final status of an action call, as journaled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallStatus {
    /// Unknown action, invalid input, unknown node.
    Rejected,
    /// The Authorizer refused.
    Refused,
    /// The Gate denied.
    Denied,
    /// The Gate holds the call (approval, stroma-approval).
    Held,
    Done,
    /// A rule of the graph or the store refused it while executing.
    Failed,
}

impl CallStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Rejected => "rejected",
            Self::Refused => "refused",
            Self::Denied => "denied",
            Self::Held => "held",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [
            Self::Rejected,
            Self::Refused,
            Self::Denied,
            Self::Held,
            Self::Done,
            Self::Failed,
        ]
        .into_iter()
        .find(|x| x.as_str() == s)
    }
}

/// One journaled action call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalEntry {
    pub call_id: String,
    pub action: String,
    pub actor: Actor,
    pub input: serde_json::Value,
    pub status: CallStatus,
    pub reason: Option<String>,
    pub output: Option<serde_json::Value>,
    pub at_ms: i64,
    /// The call of the composed action this call is a step of (executor `actions`).
    pub parent_call: Option<String>,
}

#[async_trait]
pub trait GraphStore: Send + Sync + fmt::Debug {
    async fn begin(&self) -> Result<Box<dyn GraphTx>, StoreError>;
}

/// One transaction. Dropping it without commit rolls it back.
#[async_trait]
pub trait GraphTx: Send + fmt::Debug {
    /// Takes the write lock of every root above the given nodes (a node
    /// without parent is its own root), held until the end of the
    /// transaction. Two writes under a common root run one after the other:
    /// two concurrent moves cannot close a cycle.
    async fn lock_for(&mut self, nodes: &[NodeKey]) -> Result<(), StoreError>;

    async fn node(&mut self, key: &NodeKey) -> Result<Option<Node>, StoreError>;
    async fn resolve(&mut self, r: &NodeRef) -> Result<Option<Resolved>, StoreError>;
    /// Children, in the order they were attached.
    async fn children(&mut self, key: &NodeKey) -> Result<Vec<NodeKey>, StoreError>;
    async fn ancestors(&mut self, key: &NodeKey) -> Result<BTreeSet<NodeKey>, StoreError>;
    async fn is_ancestor(&mut self, ancestor: &NodeKey, node: &NodeKey)
    -> Result<bool, StoreError>;
    async fn descendants(&mut self, key: &NodeKey) -> Result<Vec<NodeKey>, StoreError>;
    /// Some strict ancestor of `key` is archived.
    async fn has_archived_ancestor(&mut self, key: &NodeKey) -> Result<bool, StoreError>;

    /// Nodes without parent.
    async fn roots(&mut self) -> Result<Vec<Node>, StoreError>;
    /// The node whose room is `room_id`, if any.
    async fn node_by_room(&mut self, room_id: &RoomId) -> Result<Option<Node>, StoreError>;
    /// Every node that has a room.
    async fn hydrated(&mut self) -> Result<Vec<Node>, StoreError>;
    /// Every strict descendant of `key`, as full nodes (any order). Stores
    /// override the default (one read per node) with one query.
    async fn nodes_below(&mut self, key: &NodeKey) -> Result<Vec<Node>, StoreError> {
        let mut out = Vec::new();
        for k in self.descendants(key).await? {
            if let Some(n) = self.node(&k).await? {
                out.push(n);
            }
        }
        Ok(out)
    }

    /// Inserts a node without parents (`node.parents` is ignored): edges are
    /// added with [`GraphTx::add_edge`].
    async fn insert_node(&mut self, node: &Node) -> Result<(), StoreError>;
    /// Updates slug, name, kind, archive flag and hydration; increments the
    /// version. Parents are changed only through edges.
    async fn update_node(&mut self, node: &Node) -> Result<(), StoreError>;
    /// Appends `parent` to the parents of `child` and updates the ancestors table.
    async fn add_edge(&mut self, parent: &NodeKey, child: &NodeKey) -> Result<(), StoreError>;
    async fn remove_edge(&mut self, parent: &NodeKey, child: &NodeKey) -> Result<(), StoreError>;
    /// Replaces parent `from` by `to` at the same position (the carrier stays first).
    async fn replace_edge(
        &mut self,
        child: &NodeKey,
        from: &NodeKey,
        to: &NodeKey,
    ) -> Result<(), StoreError>;
    /// Remembers a former slug so that `old-slug~key` keeps resolving as such.
    async fn record_slug(&mut self, key: &NodeKey, old: &Slug) -> Result<(), StoreError>;

    /// The node an alias names (a former identifier given at import, D46).
    async fn alias(&mut self, alias: &Alias) -> Result<Option<NodeKey>, StoreError> {
        let _ = alias;
        Ok(None)
    }
    /// Records an alias of `key` (nothing when it already names `key`);
    /// [`StoreError::Conflict`] when it names another node.
    async fn add_alias(&mut self, alias: &Alias, key: &NodeKey) -> Result<(), StoreError> {
        let _ = (alias, key);
        Err(StoreError::Backend("this store keeps no aliases".into()))
    }
    /// The aliases of a node, sorted.
    async fn aliases(&mut self, key: &NodeKey) -> Result<Vec<Alias>, StoreError> {
        let _ = key;
        Ok(Vec::new())
    }

    /// Records the room a transferred node had on the server it comes from:
    /// its new room names it as predecessor (`stroma.package.v1`).
    async fn set_predecessor(&mut self, key: &NodeKey, room: &RoomId) -> Result<(), StoreError> {
        let _ = (key, room);
        Err(StoreError::Backend(
            "this store keeps no predecessors".into(),
        ))
    }
    /// The room a transferred node had on the server it comes from.
    async fn predecessor(&mut self, key: &NodeKey) -> Result<Option<RoomId>, StoreError> {
        let _ = key;
        Ok(None)
    }
    /// The transfer that holds `key` (itself or an ancestor) on this server:
    /// a branch exported and frozen, or closed (moved to another server).
    /// Such a branch stays archived: restoring it is refused.
    async fn transfer_hold(&mut self, key: &NodeKey) -> Result<Option<String>, StoreError> {
        let _ = key;
        Ok(None)
    }

    /// Appends a change to the outbox; returns its sequence number. Sequence
    /// numbers follow commit order.
    async fn append_change(&mut self, change: &Change) -> Result<i64, StoreError>;
    /// Inserts or updates a journal entry (by `call_id`).
    async fn journal(&mut self, entry: &JournalEntry) -> Result<(), StoreError>;

    /// The journaled status of a call, if it was journaled.
    async fn call_status(&mut self, call_id: &str) -> Result<Option<CallStatus>, StoreError>;

    /// One journaled call (stroma-09, `GET /calls/{id}`).
    async fn call(&mut self, call_id: &str) -> Result<Option<JournalEntry>, StoreError>;

    /// The calls of `user`, newest first (`at_ms` then `call_id`, descending),
    /// strictly after `before` in that order when given; at most `limit`.
    async fn calls_of(
        &mut self,
        user: &UserId,
        before: Option<(i64, String)>,
        limit: u32,
    ) -> Result<Vec<JournalEntry>, StoreError>;

    /// Records a held call (stroma-06), with the journal entry of the call
    /// in the same transaction.
    async fn insert_held(&mut self, held: &HeldCall) -> Result<(), StoreError>;
    /// A held call, locked until the end of the transaction (Postgres:
    /// `FOR UPDATE`), so that two decisions on it are serial.
    async fn held(&mut self, call_id: &str) -> Result<Option<HeldCall>, StoreError>;
    /// Updates the state, decision, output and flow state of a held call.
    async fn update_held(&mut self, held: &HeldCall) -> Result<(), StoreError>;
    /// Held calls in one of `states`, changed at or after `since_ms`,
    /// oldest first.
    async fn held_calls(
        &mut self,
        states: &[HeldState],
        since_ms: i64,
        limit: u32,
    ) -> Result<Vec<HeldCall>, StoreError>;
    /// Appends a line to the history of a held call.
    async fn held_event(&mut self, event: &HeldEvent) -> Result<(), StoreError>;
    /// The history of a held call, in order.
    async fn held_events(&mut self, call_id: &str) -> Result<Vec<HeldEvent>, StoreError>;
    /// Remembers a message asking a person to decide.
    async fn add_solicitation(&mut self, s: &Solicitation) -> Result<(), StoreError>;
    /// The solicitation sent as event `event_id`, if any.
    async fn solicitation(&mut self, event_id: &str) -> Result<Option<Solicitation>, StoreError>;
    /// Solicitations sent to `user`, newest first.
    async fn solicitations_of(
        &mut self,
        user: &UserId,
        limit: u32,
    ) -> Result<Vec<Solicitation>, StoreError>;

    async fn commit(self: Box<Self>) -> Result<(), StoreError>;
    async fn rollback(self: Box<Self>) -> Result<(), StoreError>;
}

/// Resolves the text a person or a program gave for a node: a key or
/// `slug~key` first (as [`GraphTx::resolve`]), then an alias
/// ([`SlugMatch::Alias`]). `None` when nothing matches.
pub async fn resolve_text(
    tx: &mut dyn GraphTx,
    text: &str,
) -> Result<Option<Resolved>, StoreError> {
    let text = text.trim();
    if let Ok(r) = NodeRef::parse(text)
        && let Some(found) = tx.resolve(&r).await?
    {
        return Ok(Some(found));
    }
    let Ok(alias) = Alias::parse(text) else {
        return Ok(None);
    };
    let Some(key) = tx.alias(&alias).await? else {
        return Ok(None);
    };
    Ok(tx.node(&key).await?.map(|n| Resolved {
        canonical: n.id(),
        key,
        slug: SlugMatch::Alias,
    }))
}

/// Where a new subscriber starts reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedStart {
    /// From the first change ever recorded.
    Beginning,
    /// From the next change.
    Now,
}

/// A change read from the outbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedItem {
    pub seq: i64,
    pub change: Change,
}

/// The outbox, read by subscribers (Matrix projection, authorization tuples,
/// webhooks), each with its own cursor: at-least-once delivery, replay by
/// moving the cursor back.
#[async_trait]
pub trait ChangeFeed: Send + Sync + fmt::Debug {
    /// Registers a subscriber if unknown; returns its cursor.
    async fn subscribe(&self, subscriber: &str, from: FeedStart) -> Result<i64, StoreError>;
    /// Changes after the subscriber's cursor, in order.
    async fn poll(&self, subscriber: &str, limit: u32) -> Result<Vec<FeedItem>, StoreError>;
    /// Moves the cursor forward to `seq` (never backward).
    async fn ack(&self, subscriber: &str, seq: i64) -> Result<(), StoreError>;
    /// Moves the cursor to `seq`, forward or back (replay).
    async fn rewind(&self, subscriber: &str, seq: i64) -> Result<(), StoreError>;
}
