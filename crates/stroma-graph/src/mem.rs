// SPDX-License-Identifier: AGPL-3.0-or-later
//! In-memory store, for tests and examples. Same contract as the Postgres
//! store, with optimistic concurrency: a transaction works on a copy and its
//! commit fails with [`StoreError::Retry`] if another one committed since it
//! began. Locks are therefore not needed and [`GraphTx::lock_for`] does
//! nothing. Not meant for large graphs (each transaction copies the state).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;

use crate::actor::UserId;
use crate::ancestors::Closure;
use crate::change::Change;
use crate::ids::{Alias, NodeId, NodeKey, NodeRef, Resolved, Slug, SlugMatch};
use crate::node::{Node, RoomId};
use crate::ports::held::{HeldCall, HeldEvent, HeldState, Solicitation};
use crate::ports::store::{
    CallStatus, ChangeFeed, FeedItem, FeedStart, GraphStore, GraphTx, JournalEntry, StoreError,
};

#[derive(Debug, Clone, Default)]
struct MemState {
    nodes: BTreeMap<NodeKey, Node>,
    children: BTreeMap<NodeKey, Vec<NodeKey>>,
    closure: Closure,
    former_slugs: BTreeMap<NodeKey, BTreeSet<Slug>>,
    aliases: BTreeMap<Alias, NodeKey>,
    outbox: Vec<FeedItem>,
    journal: BTreeMap<String, JournalEntry>,
    held: BTreeMap<String, HeldCall>,
    held_log: Vec<HeldEvent>,
    solicitations: BTreeMap<String, Solicitation>,
    cursors: BTreeMap<String, i64>,
    generation: u64,
}

/// In-memory [`GraphStore`] and [`ChangeFeed`].
#[derive(Debug, Clone, Default)]
pub struct MemStore {
    inner: Arc<Mutex<MemState>>,
}

impl MemStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, MemState> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn node(&self, key: &NodeKey) -> Option<Node> {
        self.lock().nodes.get(key).cloned()
    }

    pub fn nodes(&self) -> Vec<Node> {
        self.lock().nodes.values().cloned().collect()
    }

    /// Parent lists of every node (roots have an empty list).
    pub fn parents(&self) -> BTreeMap<NodeKey, Vec<NodeKey>> {
        self.lock()
            .nodes
            .iter()
            .map(|(k, n)| (k.clone(), n.parents.clone()))
            .collect()
    }

    /// The incrementally maintained ancestors table.
    pub fn closure(&self) -> Closure {
        self.lock().closure.clone()
    }

    pub fn changes(&self) -> Vec<FeedItem> {
        self.lock().outbox.clone()
    }

    pub fn journal_entries(&self) -> Vec<JournalEntry> {
        self.lock().journal.values().cloned().collect()
    }

    /// Every held call (any state).
    pub fn held_entries(&self) -> Vec<HeldCall> {
        self.lock().held.values().cloned().collect()
    }

    /// The history of every held call, in order.
    pub fn held_log(&self) -> Vec<HeldEvent> {
        self.lock().held_log.clone()
    }
}

#[async_trait]
impl GraphStore for MemStore {
    async fn begin(&self) -> Result<Box<dyn GraphTx>, StoreError> {
        let state = self.lock().clone();
        Ok(Box::new(MemTx {
            base: state.generation,
            state,
            shared: self.inner.clone(),
        }))
    }
}

#[async_trait]
impl ChangeFeed for MemStore {
    async fn subscribe(&self, subscriber: &str, from: FeedStart) -> Result<i64, StoreError> {
        let mut s = self.lock();
        let last = s.outbox.last().map_or(0, |i| i.seq);
        let cursor = *s
            .cursors
            .entry(subscriber.to_owned())
            .or_insert(match from {
                FeedStart::Beginning => 0,
                FeedStart::Now => last,
            });
        Ok(cursor)
    }

    async fn poll(&self, subscriber: &str, limit: u32) -> Result<Vec<FeedItem>, StoreError> {
        let s = self.lock();
        let cursor = *s
            .cursors
            .get(subscriber)
            .ok_or_else(|| StoreError::NotFound(format!("subscriber {subscriber}")))?;
        Ok(s.outbox
            .iter()
            .filter(|i| i.seq > cursor)
            .take(limit as usize)
            .cloned()
            .collect())
    }

    async fn ack(&self, subscriber: &str, seq: i64) -> Result<(), StoreError> {
        let mut s = self.lock();
        let c = s
            .cursors
            .get_mut(subscriber)
            .ok_or_else(|| StoreError::NotFound(format!("subscriber {subscriber}")))?;
        *c = (*c).max(seq);
        Ok(())
    }

    async fn rewind(&self, subscriber: &str, seq: i64) -> Result<(), StoreError> {
        let mut s = self.lock();
        let c = s
            .cursors
            .get_mut(subscriber)
            .ok_or_else(|| StoreError::NotFound(format!("subscriber {subscriber}")))?;
        *c = seq.max(0);
        Ok(())
    }
}

/// A transaction of [`MemStore`].
#[derive(Debug)]
pub struct MemTx {
    shared: Arc<Mutex<MemState>>,
    state: MemState,
    base: u64,
}

impl MemTx {
    fn get(&self, key: &NodeKey) -> Result<&Node, StoreError> {
        self.state
            .nodes
            .get(key)
            .ok_or_else(|| StoreError::NotFound(key.to_string()))
    }
}

#[async_trait]
impl GraphTx for MemTx {
    async fn lock_for(&mut self, _nodes: &[NodeKey]) -> Result<(), StoreError> {
        Ok(())
    }

    async fn node(&mut self, key: &NodeKey) -> Result<Option<Node>, StoreError> {
        Ok(self.state.nodes.get(key).cloned())
    }

    async fn resolve(&mut self, r: &NodeRef) -> Result<Option<Resolved>, StoreError> {
        let Some(n) = self.state.nodes.get(r.key()) else {
            return Ok(None);
        };
        let slug = match r {
            NodeRef::Key(_) => SlugMatch::Absent,
            NodeRef::Id(id) if id.slug == n.slug => SlugMatch::Current,
            NodeRef::Id(id)
                if self
                    .state
                    .former_slugs
                    .get(&n.key)
                    .is_some_and(|s| s.contains(&id.slug)) =>
            {
                SlugMatch::Former
            }
            NodeRef::Id(_) => SlugMatch::Unknown,
        };
        Ok(Some(Resolved {
            key: n.key.clone(),
            canonical: NodeId::new(n.slug.clone(), n.key.clone()),
            slug,
        }))
    }

    async fn children(&mut self, key: &NodeKey) -> Result<Vec<NodeKey>, StoreError> {
        Ok(self.state.children.get(key).cloned().unwrap_or_default())
    }

    async fn ancestors(&mut self, key: &NodeKey) -> Result<BTreeSet<NodeKey>, StoreError> {
        Ok(self.state.closure.ancestors(key))
    }

    async fn is_ancestor(
        &mut self,
        ancestor: &NodeKey,
        node: &NodeKey,
    ) -> Result<bool, StoreError> {
        Ok(self.state.closure.is_ancestor(ancestor, node))
    }

    async fn descendants(&mut self, key: &NodeKey) -> Result<Vec<NodeKey>, StoreError> {
        Ok(self.state.closure.descendants(key).into_iter().collect())
    }

    async fn has_archived_ancestor(&mut self, key: &NodeKey) -> Result<bool, StoreError> {
        Ok(self
            .state
            .closure
            .ancestors(key)
            .iter()
            .any(|a| self.state.nodes.get(a).is_some_and(|n| n.archived)))
    }

    async fn roots(&mut self) -> Result<Vec<Node>, StoreError> {
        Ok(self
            .state
            .nodes
            .values()
            .filter(|n| n.parents.is_empty())
            .cloned()
            .collect())
    }

    async fn node_by_room(&mut self, room_id: &RoomId) -> Result<Option<Node>, StoreError> {
        Ok(self
            .state
            .nodes
            .values()
            .find(|n| n.hydration.room_id() == Some(room_id))
            .cloned())
    }

    async fn hydrated(&mut self) -> Result<Vec<Node>, StoreError> {
        Ok(self
            .state
            .nodes
            .values()
            .filter(|n| n.hydration.room_id().is_some())
            .cloned()
            .collect())
    }

    async fn insert_node(&mut self, node: &Node) -> Result<(), StoreError> {
        if let Some(room) = node.hydration.room_id()
            && self
                .state
                .nodes
                .values()
                .any(|n| n.hydration.room_id() == Some(room))
        {
            return Err(StoreError::Conflict(format!(
                "room {room} is already a node's"
            )));
        }
        if self.state.nodes.contains_key(&node.key) {
            return Err(StoreError::Conflict(format!("node {} exists", node.key)));
        }
        let mut n = node.clone();
        n.parents.clear();
        n.version = 1;
        self.state.nodes.insert(n.key.clone(), n);
        Ok(())
    }

    async fn update_node(&mut self, node: &Node) -> Result<(), StoreError> {
        let cur = self
            .state
            .nodes
            .get_mut(&node.key)
            .ok_or_else(|| StoreError::NotFound(node.key.to_string()))?;
        let parents = std::mem::take(&mut cur.parents);
        let version = cur.version + 1;
        *cur = node.clone();
        cur.parents = parents;
        cur.version = version;
        Ok(())
    }

    async fn add_edge(&mut self, parent: &NodeKey, child: &NodeKey) -> Result<(), StoreError> {
        self.get(parent)?;
        if self.get(child)?.parents.contains(parent) {
            return Err(StoreError::Conflict(format!(
                "edge {parent} -> {child} exists"
            )));
        }
        if parent == child {
            return Err(StoreError::Conflict("self edge".into()));
        }
        if let Some(c) = self.state.nodes.get_mut(child) {
            c.parents.push(parent.clone());
        }
        self.state
            .children
            .entry(parent.clone())
            .or_default()
            .push(child.clone());
        self.state.closure.link(parent, child);
        Ok(())
    }

    async fn remove_edge(&mut self, parent: &NodeKey, child: &NodeKey) -> Result<(), StoreError> {
        if !self.get(child)?.parents.contains(parent) {
            return Err(StoreError::NotFound(format!("edge {parent} -> {child}")));
        }
        if let Some(c) = self.state.nodes.get_mut(child) {
            c.parents.retain(|p| p != parent);
        }
        if let Some(ch) = self.state.children.get_mut(parent) {
            ch.retain(|c| c != child);
        }
        self.state.closure.unlink(parent, child);
        Ok(())
    }

    async fn replace_edge(
        &mut self,
        child: &NodeKey,
        from: &NodeKey,
        to: &NodeKey,
    ) -> Result<(), StoreError> {
        self.get(to)?;
        let c = self.get(child)?;
        if !c.parents.contains(from) {
            return Err(StoreError::NotFound(format!("edge {from} -> {child}")));
        }
        if c.parents.contains(to) {
            return Err(StoreError::Conflict(format!("edge {to} -> {child} exists")));
        }
        if let Some(c) = self.state.nodes.get_mut(child) {
            for p in &mut c.parents {
                if p == from {
                    *p = to.clone();
                }
            }
        }
        if let Some(ch) = self.state.children.get_mut(from) {
            ch.retain(|c| c != child);
        }
        self.state
            .children
            .entry(to.clone())
            .or_default()
            .push(child.clone());
        self.state.closure.unlink(from, child);
        self.state.closure.link(to, child);
        Ok(())
    }

    async fn record_slug(&mut self, key: &NodeKey, old: &Slug) -> Result<(), StoreError> {
        self.state
            .former_slugs
            .entry(key.clone())
            .or_default()
            .insert(old.clone());
        Ok(())
    }

    async fn alias(&mut self, alias: &Alias) -> Result<Option<NodeKey>, StoreError> {
        Ok(self.state.aliases.get(alias).cloned())
    }

    async fn add_alias(&mut self, alias: &Alias, key: &NodeKey) -> Result<(), StoreError> {
        self.get(key)?;
        match self.state.aliases.get(alias) {
            Some(k) if k == key => Ok(()),
            Some(k) => Err(StoreError::Conflict(format!(
                "alias {alias} already names {k}"
            ))),
            None => {
                self.state.aliases.insert(alias.clone(), key.clone());
                Ok(())
            }
        }
    }

    async fn aliases(&mut self, key: &NodeKey) -> Result<Vec<Alias>, StoreError> {
        Ok(self
            .state
            .aliases
            .iter()
            .filter(|(_, k)| *k == key)
            .map(|(a, _)| a.clone())
            .collect())
    }

    async fn append_change(&mut self, change: &Change) -> Result<i64, StoreError> {
        let seq = self.state.outbox.last().map_or(1, |i| i.seq + 1);
        self.state.outbox.push(FeedItem {
            seq,
            change: change.clone(),
        });
        Ok(seq)
    }

    async fn journal(&mut self, entry: &JournalEntry) -> Result<(), StoreError> {
        self.state
            .journal
            .insert(entry.call_id.clone(), entry.clone());
        Ok(())
    }

    async fn call_status(&mut self, call_id: &str) -> Result<Option<CallStatus>, StoreError> {
        Ok(self.state.journal.get(call_id).map(|e| e.status))
    }

    async fn call(&mut self, call_id: &str) -> Result<Option<JournalEntry>, StoreError> {
        Ok(self.state.journal.get(call_id).cloned())
    }

    async fn calls_of(
        &mut self,
        user: &UserId,
        before: Option<(i64, String)>,
        limit: u32,
    ) -> Result<Vec<JournalEntry>, StoreError> {
        let mut out: Vec<JournalEntry> = self
            .state
            .journal
            .values()
            .filter(|e| &e.actor.user == user)
            .filter(|e| {
                before
                    .as_ref()
                    .is_none_or(|(at, id)| (e.at_ms, &e.call_id) < (*at, id))
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| (b.at_ms, &b.call_id).cmp(&(a.at_ms, &a.call_id)));
        out.truncate(limit as usize);
        Ok(out)
    }

    async fn insert_held(&mut self, held: &HeldCall) -> Result<(), StoreError> {
        if self.state.held.contains_key(&held.call_id) {
            return Err(StoreError::Conflict(format!("held call {}", held.call_id)));
        }
        self.state.held.insert(held.call_id.clone(), held.clone());
        Ok(())
    }

    async fn held(&mut self, call_id: &str) -> Result<Option<HeldCall>, StoreError> {
        Ok(self.state.held.get(call_id).cloned())
    }

    async fn update_held(&mut self, held: &HeldCall) -> Result<(), StoreError> {
        match self.state.held.get_mut(&held.call_id) {
            Some(h) => {
                *h = held.clone();
                Ok(())
            }
            None => Err(StoreError::NotFound(format!("held call {}", held.call_id))),
        }
    }

    async fn held_calls(
        &mut self,
        states: &[HeldState],
        since_ms: i64,
        limit: u32,
    ) -> Result<Vec<HeldCall>, StoreError> {
        let mut out: Vec<HeldCall> = self
            .state
            .held
            .values()
            .filter(|h| states.contains(&h.state) && h.updated_at_ms >= since_ms)
            .cloned()
            .collect();
        out.sort_by(|a, b| (a.held_at_ms, &a.call_id).cmp(&(b.held_at_ms, &b.call_id)));
        out.truncate(limit as usize);
        Ok(out)
    }

    async fn held_event(&mut self, event: &HeldEvent) -> Result<(), StoreError> {
        self.state.held_log.push(event.clone());
        Ok(())
    }

    async fn held_events(&mut self, call_id: &str) -> Result<Vec<HeldEvent>, StoreError> {
        Ok(self
            .state
            .held_log
            .iter()
            .filter(|e| e.call_id == call_id)
            .cloned()
            .collect())
    }

    async fn add_solicitation(&mut self, s: &Solicitation) -> Result<(), StoreError> {
        self.state
            .solicitations
            .insert(s.event_id.clone(), s.clone());
        Ok(())
    }

    async fn solicitation(&mut self, event_id: &str) -> Result<Option<Solicitation>, StoreError> {
        Ok(self.state.solicitations.get(event_id).cloned())
    }

    async fn solicitations_of(
        &mut self,
        user: &UserId,
        limit: u32,
    ) -> Result<Vec<Solicitation>, StoreError> {
        let mut out: Vec<Solicitation> = self
            .state
            .solicitations
            .values()
            .filter(|s| &s.user == user)
            .cloned()
            .collect();
        out.sort_by_key(|s| std::cmp::Reverse(s.at_ms));
        out.truncate(limit as usize);
        Ok(out)
    }

    async fn commit(self: Box<Self>) -> Result<(), StoreError> {
        let this = *self;
        let mut shared = this.shared.lock().unwrap_or_else(|e| e.into_inner());
        if shared.generation != this.base {
            return Err(StoreError::Retry(
                "another transaction committed first".into(),
            ));
        }
        let mut state = this.state;
        state.generation = this.base + 1;
        // Subscriber cursors live outside transactions.
        state.cursors = std::mem::take(&mut shared.cursors);
        *shared = state;
        Ok(())
    }

    async fn rollback(self: Box<Self>) -> Result<(), StoreError> {
        Ok(())
    }
}
