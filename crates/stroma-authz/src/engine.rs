// SPDX-License-Identifier: AGPL-3.0-or-later
//! The model evaluated over Postgres facts: the ancestors table (through the
//! graph's store port) and the roles and visibility of [`AuthzStore`].
//!
//! The same rules as the compiled OpenFGA model ([`crate::compile`]):
//!
//! - a role given on a node holds on it and everything below it (on that
//!   node only for a role of `scope: here`); a role holds the roles it
//!   includes;
//! - a permission holds when one of its roles does, or, for the permissions
//!   visibility opens (`view`), when the node is public, or internal and the
//!   person is an *insider* of one of its roots (has a role somewhere in that
//!   root's tree, from any homeserver);
//! - a node is as open as the most open of itself and its ancestors;
//! - a **barrier** (a node of a kind `inherit: false`) stops all of it: no
//!   role given above it holds on it or below it, nor the visibility of the
//!   spaces above; it counts as a root (its people are its insiders, not the
//!   insiders of the roots above it). A node with several parents still
//!   inherits through the parents that are not behind a barrier.
//!
//! Also what the tuples of a node are ([`Engine::tuples_of`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

use stroma_actions::{AccessError, Audience, Explanation};
use stroma_graph::kinds::MembersPolicy;
use stroma_graph::ports::kinds::KindSource;
use stroma_graph::ports::store::{GraphStore, GraphTx, StoreError};
use stroma_graph::{KindName, Node, NodeKey, UserId};

use crate::compile::SHARED_BY;
use crate::model::{Model, Visibility};
use crate::store::{AuthzError, AuthzStore, Grant};
use crate::tuple::{ANY_USER, Tuple, node_object, user_object};

impl From<AuthzError> for AccessError {
    fn from(e: AuthzError) -> Self {
        AccessError(e.to_string())
    }
}

/// A node and what is above it, nearest first.
#[derive(Debug, Clone)]
pub struct Path {
    pub node: Node,
    /// Strict ancestors whose roles reach the node (not past a barrier), with
    /// their distance (1 = a parent), nearest first.
    pub above: Vec<(Node, usize)>,
    /// Strict ancestors reached only through a barrier: their roles stop there.
    pub beyond: Vec<(Node, usize)>,
    /// The barriers met: the node itself, or ancestors of a kind `inherit: false`.
    pub barriers: BTreeSet<NodeKey>,
}

impl Path {
    /// The node and its ancestors.
    pub fn keys(&self) -> Vec<NodeKey> {
        let mut v = vec![self.node.key.clone()];
        v.extend(self.above.iter().map(|(n, _)| n.key.clone()));
        v
    }

    /// The roots of the node for its rights: the roots above it and the
    /// barriers it meets (a barrier counts as a root).
    pub fn roots(&self) -> BTreeSet<NodeKey> {
        let mut out: BTreeSet<NodeKey> = self
            .above
            .iter()
            .filter(|(n, _)| n.parents.is_empty() || self.barriers.contains(&n.key))
            .map(|(n, _)| n.key.clone())
            .collect();
        if self.node.parents.is_empty() || self.barriers.contains(&self.node.key) {
            out.insert(self.node.key.clone());
        }
        out
    }

    /// The roots of the graph above the node (or the node), barriers or not.
    pub fn top_roots(&self) -> BTreeSet<NodeKey> {
        let mut out: BTreeSet<NodeKey> = self
            .above
            .iter()
            .chain(self.beyond.iter())
            .filter(|(n, _)| n.parents.is_empty())
            .map(|(n, _)| n.key.clone())
            .collect();
        if self.node.parents.is_empty() {
            out.insert(self.node.key.clone());
        }
        out
    }

    /// The nearest barrier the node meets (itself, or above it), if any.
    pub fn nearest_barrier(&self) -> Option<&Node> {
        if self.barriers.contains(&self.node.key) {
            return Some(&self.node);
        }
        self.above
            .iter()
            .find(|(n, _)| self.barriers.contains(&n.key))
            .map(|(n, _)| n)
    }

    fn get(&self, key: &NodeKey) -> Option<(&Node, usize)> {
        if *key == self.node.key {
            return Some((&self.node, 0));
        }
        self.above
            .iter()
            .find(|(n, _)| n.key == *key)
            .map(|(n, d)| (n, *d))
    }
}

/// Reads a node's path, without barriers (every ancestor's roles reach it).
pub async fn path(tx: &mut dyn GraphTx, key: &NodeKey) -> Result<Option<Path>, StoreError> {
    path_in(tx, key, &BTreeSet::new()).await
}

/// Reads a node's path: the ancestors table for the set, a walk over the
/// parents (only those) for distances; the ancestors past a node of one of
/// `barrier_kinds` (`inherit: false`) go to [`Path::beyond`].
pub async fn path_in(
    tx: &mut dyn GraphTx,
    key: &NodeKey,
    barrier_kinds: &BTreeSet<KindName>,
) -> Result<Option<Path>, StoreError> {
    let Some(node) = tx.node(key).await? else {
        return Ok(None);
    };
    let ancestors = tx.ancestors(key).await?;
    let mut dist: HashMap<NodeKey, usize> = HashMap::new();
    let mut nodes: HashMap<NodeKey, Node> = HashMap::new();
    let mut queue: VecDeque<(NodeKey, usize)> =
        node.parents.iter().map(|p| (p.clone(), 1)).collect();
    while let Some((k, d)) = queue.pop_front() {
        if dist.contains_key(&k) || !ancestors.contains(&k) {
            continue;
        }
        dist.insert(k.clone(), d);
        if let Some(n) = tx.node(&k).await? {
            queue.extend(n.parents.iter().map(|p| (p.clone(), d + 1)));
            nodes.insert(k, n);
        }
    }
    // The ancestors reached without crossing a barrier (a barrier is reached, not crossed).
    let mut barriers: BTreeSet<NodeKey> = BTreeSet::new();
    let mut reach: BTreeSet<NodeKey> = BTreeSet::new();
    if barrier_kinds.contains(&node.kind) {
        barriers.insert(node.key.clone());
    } else {
        let mut stack: Vec<NodeKey> = node.parents.clone();
        while let Some(k) = stack.pop() {
            let Some(n) = nodes.get(&k) else {
                continue;
            };
            if !reach.insert(k.clone()) {
                continue;
            }
            if barrier_kinds.contains(&n.kind) {
                barriers.insert(k);
            } else {
                stack.extend(n.parents.iter().cloned());
            }
        }
    }
    let mut all: Vec<(Node, usize)> = nodes
        .into_iter()
        .map(|(k, n)| {
            let d = dist.get(&k).copied().unwrap_or(usize::MAX);
            (n, d)
        })
        .collect();
    all.sort_by(|a, b| (a.1, &a.0.key).cmp(&(b.1, &b.0.key)));
    let (above, beyond) = all.into_iter().partition(|(n, _)| reach.contains(&n.key));
    Ok(Some(Path {
        node,
        above,
        beyond,
        barriers,
    }))
}

/// Every strict descendant of `key` that the roles given on `key` reach:
/// not a node of one of `barrier_kinds`, nor what is reached only through one.
/// One read (`nodes_below`) and a walk in memory.
pub async fn descendants_in(
    tx: &mut dyn GraphTx,
    key: &NodeKey,
    barrier_kinds: &BTreeSet<KindName>,
) -> Result<Vec<NodeKey>, StoreError> {
    if barrier_kinds.is_empty() {
        return tx.descendants(key).await;
    }
    let below = tx.nodes_below(key).await?;
    if !below.iter().any(|n| barrier_kinds.contains(&n.kind)) {
        return Ok(below.into_iter().map(|n| n.key).collect());
    }
    let mut kids: HashMap<&NodeKey, Vec<&Node>> = HashMap::new();
    for n in &below {
        for p in &n.parents {
            kids.entry(p).or_default().push(n);
        }
    }
    let mut out: BTreeSet<NodeKey> = BTreeSet::new();
    let mut stack: Vec<&NodeKey> = vec![key];
    while let Some(k) = stack.pop() {
        for c in kids.get(k).into_iter().flatten() {
            if c.key == *key || barrier_kinds.contains(&c.kind) || !out.insert(c.key.clone()) {
                continue;
            }
            stack.push(&c.key);
        }
    }
    Ok(out.into_iter().collect())
}

/// The model over the facts.
#[derive(Debug, Clone)]
pub struct Engine {
    pub model: Arc<Model>,
    pub graph: Arc<dyn GraphStore>,
    pub store: Arc<dyn AuthzStore>,
    /// The active kinds (`members:` of a kind); else the model's kinds.
    pub kinds: Option<Arc<dyn KindSource>>,
}

fn levels(d: usize) -> String {
    match d {
        0 => "here".to_owned(),
        1 => "1 level above".to_owned(),
        n => format!("{n} levels above"),
    }
}

impl Engine {
    pub fn new(model: Arc<Model>, graph: Arc<dyn GraphStore>, store: Arc<dyn AuthzStore>) -> Self {
        Self {
            model,
            graph,
            store,
            kinds: None,
        }
    }

    /// The definition of a kind in the active kind set.
    pub fn kind_def(&self, kind: &stroma_graph::KindName) -> Option<stroma_graph::kinds::KindDef> {
        match &self.kinds {
            Some(k) => k.kind_set().get(kind).cloned(),
            None => self.model.kinds.as_ref().and_then(|k| k.get(kind).cloned()),
        }
    }

    /// Who Stroma invites to the room of a node of this kind by itself.
    fn members_policy(&self, node: &Node) -> MembersPolicy {
        let def = match &self.kinds {
            Some(k) => k.kind_set().get(&node.kind).map(|d| d.members),
            None => self
                .model
                .kinds
                .as_ref()
                .and_then(|k| k.get(&node.kind).map(|d| d.members)),
        };
        def.unwrap_or_default()
    }

    /// The kinds of `inherit: false` (barriers) in the active kind set.
    pub fn barrier_kinds(&self) -> BTreeSet<KindName> {
        let pick = |set: &stroma_graph::KindSet| -> BTreeSet<KindName> {
            set.kinds
                .iter()
                .filter(|(_, d)| d.barrier())
                .map(|(k, _)| k.clone())
                .collect()
        };
        match &self.kinds {
            Some(k) => pick(&k.kind_set()),
            None => self.model.kinds.as_ref().map(pick).unwrap_or_default(),
        }
    }

    /// Whether a node of this kind is a barrier (`inherit: false`).
    pub fn is_barrier(&self, kind: &KindName) -> bool {
        self.kind_def(kind).is_some_and(|d| d.barrier())
    }

    /// The path of a node for its rights (barriers apply).
    pub async fn path(&self, key: &NodeKey) -> Result<Option<Path>, AuthzError> {
        let barriers = self.barrier_kinds();
        let mut tx = self.graph.begin().await?;
        let p = path_in(tx.as_mut(), key, &barriers).await?;
        tx.rollback().await?;
        Ok(p)
    }

    /// The node, itself or above it, whose kind may not be shared (`share: false`), if any.
    pub async fn unshared(&self, key: &NodeKey) -> Result<Option<Node>, AuthzError> {
        let Some(p) = self.path(key).await? else {
            return Err(AuthzError::NotFound(format!("node {key}")));
        };
        let here = p.node.key.clone();
        let mut chain = vec![p.node];
        chain.extend(p.above.into_iter().map(|(n, _)| n));
        // `share: false` above a barrier still holds: never shared is about the content.
        chain.extend(p.beyond.into_iter().map(|(n, _)| n));
        // `share_below`: the node itself is never shared, the spaces below it may be.
        Ok(chain.into_iter().find(|n| {
            self.kind_def(&n.kind)
                .is_some_and(|d| !d.share && (n.key == here || !d.share_below))
        }))
    }

    /// Whether the roles of `scope: here` held on a parent hold on a node of this kind (`from_parents`).
    pub fn from_parents(&self, kind: &stroma_graph::KindName) -> bool {
        self.kind_def(kind).is_some_and(|d| d.from_parents)
    }

    /// The nodes above `p.node` whose roles of `scope: here` hold on it through
    /// kinds of `from_parents`: the parents of such a node, and theirs when they
    /// are such nodes too (an action, its parent action, the spaces of both).
    pub fn sharers(&self, p: &Path) -> BTreeSet<NodeKey> {
        let mut out = BTreeSet::new();
        let mut stack = vec![&p.node];
        while let Some(n) = stack.pop() {
            // A barrier takes nothing from its parents, `from_parents` or not.
            if !self.from_parents(&n.kind) || p.barriers.contains(&n.key) {
                continue;
            }
            for parent in &n.parents {
                if out.insert(parent.clone())
                    && let Some((pn, _)) = p.get(parent)
                {
                    stack.push(pn);
                }
            }
        }
        out
    }

    /// Whether a role given on `on` (at distance `d` above `p.node`) holds on it.
    fn holds(&self, role: &str, on: &NodeKey, d: usize, sharers: &BTreeSet<NodeKey>) -> bool {
        self.model.reaches(role, d) || sharers.contains(on)
    }

    /// The effective visibility of a path.
    fn visibility(&self, p: &Path, vis: &BTreeMap<NodeKey, Visibility>) -> Visibility {
        p.keys()
            .iter()
            .filter_map(|k| vis.get(k).copied())
            .max()
            .unwrap_or(self.model.visibility.default)
            .max(self.model.visibility.default)
    }

    /// The effective visibility of a node (the most open of it and its ancestors).
    pub async fn effective_visibility(&self, key: &NodeKey) -> Result<Visibility, AuthzError> {
        let Some(p) = self.path(key).await? else {
            return Err(AuthzError::NotFound(format!("node {key}")));
        };
        let vis = self.store.visibilities().await?;
        Ok(self.visibility(&p, &vis))
    }

    /// The roots `user` is an insider of (has a role at or below).
    async fn insider_roots(&self, user: &UserId) -> Result<BTreeSet<NodeKey>, AuthzError> {
        let grants = self.store.grants_of(user).await?;
        let barriers = self.barrier_kinds();
        let mut out = BTreeSet::new();
        let mut tx = self.graph.begin().await?;
        for g in grants {
            if let Some(p) = path_in(tx.as_mut(), &g.node, &barriers).await? {
                out.extend(p.roots());
            }
        }
        tx.rollback().await?;
        Ok(out)
    }

    /// Whether `user` holds `permission` on `key`, and why.
    pub async fn explain(
        &self,
        user: &UserId,
        permission: &str,
        key: &NodeKey,
    ) -> Result<Explanation, AuthzError> {
        let Some(p) = self.path(key).await? else {
            return Err(AuthzError::NotFound(format!("node {key}")));
        };
        let grants: Vec<Grant> = self
            .store
            .grants_on(&p.keys())
            .await?
            .into_iter()
            .filter(|g| g.user == *user)
            .collect();
        let ids = |upto: Option<&NodeKey>| -> Vec<String> {
            let mut v = vec![p.node.id().to_string()];
            if let Some(u) = upto {
                for (n, _) in &p.above {
                    v.push(n.id().to_string());
                    if n.key == *u {
                        break;
                    }
                }
            }
            v
        };
        let holders = self.model.roles_with(permission);
        let sharers = self.sharers(&p);
        // The nearest role that holds it.
        let mut best: Option<(&Grant, usize)> = None;
        for g in &grants {
            if !holders.contains(&g.role) {
                continue;
            }
            if let Some((_, d)) = p.get(&g.node)
                && self.holds(&g.role, &g.node, d, &sharers)
                && best.is_none_or(|(_, bd)| d < bd)
            {
                best = Some((g, d));
            }
        }
        if let Some((g, d)) = best {
            let (n, _) = p.get(&g.node).unwrap_or((&p.node, 0));
            let shared = if d > 0 && !self.model.reaches(&g.role, d) {
                format!(", shared with {} by its parents", p.node.name)
            } else {
                String::new()
            };
            return Ok(Explanation {
                allowed: true,
                reason: format!("{} on {} ({}{shared})", g.role, n.name, levels(d)),
                path: ids(Some(&g.node)),
            });
        }
        if self.model.visibility.grants.iter().any(|x| x == permission) {
            let vis = self.store.visibilities().await?;
            match self.visibility(&p, &vis) {
                Visibility::Public => {
                    return Ok(Explanation {
                        allowed: true,
                        reason: format!("{} is public", p.node.name),
                        path: ids(None),
                    });
                }
                Visibility::Internal => {
                    let mine = self.insider_roots(user).await?;
                    if let Some(r) = p.roots().intersection(&mine).next() {
                        let name = p
                            .get(r)
                            .map_or_else(|| r.to_string(), |(n, _)| n.name.clone());
                        return Ok(Explanation {
                            allowed: true,
                            reason: format!(
                                "{} is internal and {user} is a member of {name}",
                                p.node.name
                            ),
                            path: ids(Some(r)),
                        });
                    }
                }
                Visibility::Private => {}
            }
        }
        let need = self.model.describe_need(permission);
        // Nothing held on the way, but a role above a barrier: the barrier says no.
        if grants.is_empty()
            && let Some(b) = p.nearest_barrier()
            && !p.beyond.is_empty()
        {
            let keys: Vec<NodeKey> = p.beyond.iter().map(|(n, _)| n.key.clone()).collect();
            let cut = self.store.grants_on(&keys).await?;
            if let Some((g, n, d)) = cut
                .iter()
                .filter(|g| g.user == *user)
                .filter_map(|g| {
                    p.beyond
                        .iter()
                        .find(|(n, _)| n.key == g.node)
                        .map(|(n, d)| (g, n, *d))
                })
                .min_by_key(|(_, _, d)| *d)
            {
                let which = if b.key == p.node.key {
                    format!("{} is", b.name)
                } else {
                    format!("{} is under {}, which is", p.node.name, b.name)
                };
                return Ok(Explanation {
                    allowed: false,
                    reason: format!(
                        "{user} has {} on {} ({}), which stops at a barrier: {which} a {} (inherit: false), where nothing held above it holds; {permission} needs {need} given on {} or below it",
                        g.role,
                        n.name,
                        levels(d),
                        b.kind,
                        b.name
                    ),
                    path: ids(None),
                });
            }
        }
        let reason = match grants
            .iter()
            .filter_map(|g| p.get(&g.node).map(|(n, d)| (g, n, d)))
            .min_by_key(|(_, _, d)| *d)
        {
            Some((g, n, d)) if !self.holds(&g.role, &g.node, d, &sharers) => format!(
                "{user} has {} on {} ({}), which holds there only, not below; {permission} needs {need} here",
                g.role,
                n.name,
                levels(d)
            ),
            Some((g, n, d)) => format!(
                "{user} has {} on {} ({}); {permission} needs {need}",
                g.role,
                n.name,
                levels(d)
            ),
            None => format!(
                "{user} has no role on {} or above it; {permission} needs {need}",
                p.node.name
            ),
        };
        Ok(Explanation {
            allowed: false,
            reason,
            path: ids(None),
        })
    }

    /// The strongest role `user` holds on `key` (by inheritance), if any.
    pub async fn role_of(
        &self,
        user: &UserId,
        key: &NodeKey,
    ) -> Result<Option<String>, AuthzError> {
        let Some(p) = self.path(key).await? else {
            return Ok(None);
        };
        let sharers = self.sharers(&p);
        let roles: Vec<String> = self
            .store
            .grants_on(&p.keys())
            .await?
            .into_iter()
            .filter(|g| g.user == *user)
            .filter(|g| {
                p.get(&g.node)
                    .is_some_and(|(_, d)| self.holds(&g.role, &g.node, d, &sharers))
            })
            .map(|g| g.role)
            .collect();
        Ok(self
            .model
            .roles_by_rank()
            .into_iter()
            .find(|r| roles.iter().any(|h| self.model.includes(h, r))))
    }

    /// Who belongs in the room of `key`: everyone with a role that holds on
    /// it (given on it, or above it for a role of `scope: below`);
    /// moderators: those holding `moderate`. For a kind of `members: here`,
    /// Stroma invites by itself only those with a role on the node itself;
    /// the others may enter on demand (`space.join`).
    pub async fn audience(&self, key: &NodeKey) -> Result<Audience, AuthzError> {
        let Some(p) = self.path(key).await? else {
            return Ok(Audience::default());
        };
        let mut out = Audience::default();
        let here_only = self.members_policy(&p.node) == MembersPolicy::Here;
        let sharers = self.sharers(&p);
        let mut invited = std::collections::BTreeSet::new();
        for g in self.store.grants_on(&p.keys()).await? {
            let Some((_, d)) = p.get(&g.node) else {
                continue;
            };
            if !self.holds(&g.role, &g.node, d, &sharers) {
                continue;
            }
            if self.model.role_has(&g.role, "moderate") {
                out.moderators.insert(g.user.clone());
            }
            if d == 0 {
                invited.insert(g.user.clone());
            }
            out.members.insert(g.user);
        }
        if here_only {
            out.invited = Some(invited);
        }
        Ok(out)
    }

    /// The nodes among `nodes` that `user` may view.
    pub async fn visible(
        &self,
        user: &UserId,
        nodes: &[NodeKey],
    ) -> Result<BTreeSet<NodeKey>, AuthzError> {
        let viewers = self.model.roles_with("view");
        let opens_view = self.model.visibility.grants.iter().any(|g| g == "view");
        let mut seen: BTreeSet<NodeKey> = BTreeSet::new();
        // Read before the transaction opens: the roles and visibilities come through the pool too, and taking a
        // second connection while holding the first ran a small pool dry under a few requests at once (503 "pool
        // timed out", D121).
        let mine = self.store.grants_of(user).await?;
        let barriers = self.barrier_kinds();
        let visibilities = if opens_view {
            self.store.visibilities().await?
        } else {
            BTreeMap::new()
        };
        let mut tx = self.graph.begin().await?;
        let mut my_roots: BTreeSet<NodeKey> = BTreeSet::new();
        let mut expanded: BTreeSet<NodeKey> = BTreeSet::new();
        for g in &mine {
            if let Some(p) = path_in(tx.as_mut(), &g.node, &barriers).await? {
                my_roots.extend(p.roots());
            }
            if viewers.contains(&g.role) {
                seen.insert(g.node.clone());
                // `scope: here`: the node only, and the nodes of kinds `from_parents` below it, through such nodes.
                // Never past a barrier (`inherit: false`).
                if self.model.scope_of(&g.role).is_below() {
                    if expanded.insert(g.node.clone()) {
                        seen.extend(descendants_in(tx.as_mut(), &g.node, &barriers).await?);
                    }
                } else {
                    let mut stack = vec![g.node.clone()];
                    let mut walked: BTreeSet<NodeKey> = BTreeSet::new();
                    while let Some(k) = stack.pop() {
                        if !walked.insert(k.clone()) {
                            continue;
                        }
                        for c in tx.children(&k).await? {
                            if let Some(n) = tx.node(&c).await?
                                && self.from_parents(&n.kind)
                                && !barriers.contains(&n.kind)
                            {
                                seen.insert(c.clone());
                                stack.push(c);
                            }
                        }
                    }
                }
            }
        }
        if opens_view {
            let default = self.model.visibility.default;
            if default == Visibility::Public {
                seen.extend(nodes.iter().cloned());
            }
            for (k, v) in visibilities {
                let open = match v.max(default) {
                    Visibility::Public => true,
                    Visibility::Internal => match path_in(tx.as_mut(), &k, &barriers).await? {
                        // Below an internal node, every path keeps its roots.
                        Some(p) => p.roots().iter().any(|r| my_roots.contains(r)),
                        None => false,
                    },
                    Visibility::Private => false,
                };
                if open {
                    seen.insert(k.clone());
                    seen.extend(descendants_in(tx.as_mut(), &k, &barriers).await?);
                }
            }
            if default == Visibility::Internal {
                for r in &my_roots {
                    seen.insert(r.clone());
                    seen.extend(descendants_in(tx.as_mut(), r, &barriers).await?);
                }
            }
        }
        tx.rollback().await?;
        Ok(nodes.iter().filter(|k| seen.contains(k)).cloned().collect())
    }

    /// The tuples that describe these nodes in OpenFGA, from Postgres.
    pub async fn tuples_of(&self, keys: &BTreeSet<NodeKey>) -> Result<BTreeSet<Tuple>, AuthzError> {
        let mut out = BTreeSet::new();
        if keys.is_empty() {
            return Ok(out);
        }
        let vis = self.store.visibilities().await?;
        let barriers = self.barrier_kinds();
        let list: Vec<NodeKey> = keys.iter().cloned().collect();
        let mut grants: BTreeMap<NodeKey, Vec<Grant>> = BTreeMap::new();
        for chunk in list.chunks(5000) {
            for g in self.store.grants_on(chunk).await? {
                grants.entry(g.node.clone()).or_default().push(g);
            }
        }
        let mut tx = self.graph.begin().await?;
        let mut parents_of: HashMap<NodeKey, bool> = HashMap::new();
        for key in keys {
            let Some(node) = tx.node(key).await? else {
                continue;
            };
            let object = node_object(key);
            let barrier = barriers.contains(&node.kind);
            // The ancestors whose roles reach the node: none past a barrier.
            let mut met: BTreeSet<NodeKey> = BTreeSet::new();
            let ancestors: BTreeSet<NodeKey> = if barriers.is_empty() {
                tx.ancestors(key).await?
            } else {
                match path_in(tx.as_mut(), key, &barriers).await? {
                    Some(p) => {
                        met = p.barriers;
                        p.above.into_iter().map(|(n, _)| n.key).collect()
                    }
                    None => BTreeSet::new(),
                }
            };
            let mut roots = BTreeSet::new();
            let mut eff = vis
                .get(key)
                .copied()
                .unwrap_or(self.model.visibility.default);
            for a in &ancestors {
                out.insert(Tuple::new(object.clone(), "ancestor", node_object(a)));
                let is_root = match parents_of.get(a) {
                    Some(r) => *r,
                    None => {
                        let r = tx.node(a).await?.is_some_and(|n| n.parents.is_empty());
                        parents_of.insert(a.clone(), r);
                        r
                    }
                };
                if is_root || met.contains(a) {
                    roots.insert(a.clone());
                }
                if let Some(v) = vis.get(a) {
                    eff = eff.max(*v);
                }
            }
            // A kind of `from_parents`: the roles of `scope: here` of each parent hold here too
            // (never on a barrier).
            if self.from_parents(&node.kind) && !barrier {
                for p in &node.parents {
                    out.insert(Tuple::new(object.clone(), SHARED_BY, node_object(p)));
                }
            }
            for g in grants.get(key).into_iter().flatten() {
                out.insert(Tuple::new(
                    object.clone(),
                    &format!("{}_here", g.role),
                    user_object(&g.user),
                ));
            }
            // A root, or a barrier (a root for rights): its insiders, from what its roles reach.
            if node.parents.is_empty() || barrier {
                roots.insert(key.clone());
                let mut below = descendants_in(tx.as_mut(), key, &barriers).await?;
                below.push(key.clone());
                let mut insiders = BTreeSet::new();
                for chunk in below.chunks(5000) {
                    for g in self.store.grants_on(chunk).await? {
                        insiders.insert(g.user);
                    }
                }
                for u in insiders {
                    out.insert(Tuple::new(object.clone(), "insider", user_object(&u)));
                }
            }
            match eff {
                Visibility::Public => {
                    out.insert(Tuple::new(object.clone(), "public", ANY_USER.to_owned()));
                }
                Visibility::Internal => {
                    for r in roots {
                        out.insert(Tuple::new(object.clone(), "internal_in", node_object(&r)));
                    }
                }
                Visibility::Private => {}
            }
        }
        tx.rollback().await?;
        Ok(out)
    }

    /// Every node of the graph.
    pub async fn all_nodes(&self) -> Result<BTreeSet<NodeKey>, AuthzError> {
        let mut tx = self.graph.begin().await?;
        let mut out = BTreeSet::new();
        for r in tx.roots().await? {
            out.extend(tx.descendants(&r.key).await?);
            out.insert(r.key);
        }
        tx.rollback().await?;
        Ok(out)
    }

    /// The roots above (or equal to) `key`.
    pub async fn roots_of(&self, key: &NodeKey) -> Result<BTreeSet<NodeKey>, AuthzError> {
        Ok(self.path(key).await?.map(|p| p.roots()).unwrap_or_default())
    }

    /// Every ancestor of `key`, barriers or not.
    pub async fn ancestors_all(&self, key: &NodeKey) -> Result<BTreeSet<NodeKey>, AuthzError> {
        let mut tx = self.graph.begin().await?;
        let out = tx.ancestors(key).await?;
        tx.rollback().await?;
        Ok(out)
    }

    /// `key` and everything below it.
    pub async fn subtree(&self, key: &NodeKey) -> Result<BTreeSet<NodeKey>, AuthzError> {
        let mut tx = self.graph.begin().await?;
        let mut out: BTreeSet<NodeKey> = tx.descendants(key).await?.into_iter().collect();
        tx.rollback().await?;
        out.insert(key.clone());
        Ok(out)
    }
}
