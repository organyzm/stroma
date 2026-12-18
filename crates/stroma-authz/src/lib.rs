// SPDX-License-Identifier: AGPL-3.0-or-later
//! stroma-authz: the authorization model of Stroma and its two outputs.
//!
//! The developer writes a model in YAML ([`model`], `models/default.yaml` is
//! `stroma/default`); Stroma derives from it the rights of every action,
//! inherited down the graph. **Postgres is the source of truth** (D7): roles
//! and visibility live there ([`store`]); OpenFGA evaluates the compiled
//! model ([`compile`]) over flattened ancestor tuples written by difference
//! ([`tuples`]); decisions are cached in memory and invalidated by writes;
//! everything in OpenFGA can be rebuilt and compared ([`compare`]).
//!
//! Outputs: the OpenFGA tuples, and the membership of the Matrix rooms
//! ([`rooms`]: invitations and removals of the people concerned when a role
//! changes, never the whole tree; rooms stay `invite`, D16).
//!
//! Plugged into the graph without changing it (wiring of the daemon): the
//! [`Authorizer`](stroma_actions::Authorizer) of the write path, the
//! [`Access`](stroma_actions::Access) port (tree filtered by `view`, room
//! audiences, explanations), an [`ImpactProvider`] for previews ([`impacts`]),
//! the `role.*` and `space.set_visibility` actions ([`executor`]), a kind
//! source from the model, and the one-time import of v0 power levels
//! ([`import`]).
//!
//! Federation-ready (not tested, decision 9): roles and invitations take full
//! Matrix IDs of any homeserver; `internal` means the members of the root,
//! never "accounts of our server".

pub mod authorizer;
pub mod compare;
pub mod compile;
pub mod engine;
pub mod executor;
pub mod fga;
pub mod impacts;
pub mod import;
pub mod invitations;
pub mod model;
pub mod rooms;
pub mod store;
pub mod tuple;
pub mod tuples;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use stroma_actions::{Access, AccessError, Audience, Explanation};
use stroma_graph::ports::store::{ChangeFeed, FeedStart, GraphStore};
use stroma_graph::{KindSet, NodeKey, UserId};
use stroma_matrix::MatrixApi;
use tokio::sync::Notify;

pub use engine::Engine;
pub use fga::{Fga, FgaConfig};
pub use model::{Model, Visibility};
pub use store::mem::MemAuthzStore;
pub use store::pg::PgAuthzStore;
pub use store::{AuthzChange, AuthzError, AuthzStore, Grant, Write, WriteCtx};

/// Outbox subscriber (and log reader) of the tuples writer.
pub const TUPLES: &str = "tuples";
/// Outbox subscriber (and log reader) of the room membership worker.
pub const ROOMS: &str = "rooms";
/// Outbox subscriber that makes the person who creates a root (or moves a
/// node to the top level) its owner.
pub const OWNERS: &str = "owners";

/// Cache entries kept at most (then cleared).
const CACHE_MAX: usize = 20_000;

type CacheKey = (UserId, String, NodeKey);

#[derive(Debug, Default)]
struct Cache {
    generation: u64,
    entries: HashMap<CacheKey, bool>,
}

/// The authorization model at work: one per daemon.
#[derive(Debug)]
pub struct Authz {
    pub engine: Engine,
    feed: Arc<dyn ChangeFeed>,
    fga: Option<Fga>,
    matrix: Option<Arc<dyn MatrixApi>>,
    /// Bumped by every write of roles or tuples: cached decisions older than
    /// it are dropped.
    generation: AtomicU64,
    cache: Mutex<Cache>,
    /// Wakes the tuples writer and the room worker after a role write.
    pub wake: Arc<Notify>,
    subscribed: std::sync::atomic::AtomicBool,
    /// The account of a node's own agent, `{key}` standing for the node's key
    /// (`[agents] node_agent`, e.g. `@glia-{key}:example.org`): given a role on
    /// a node of a kind never shared (`share: false`) despite it.
    node_agent: Option<String>,
}

impl Authz {
    pub fn new(
        model: Model,
        graph: Arc<dyn GraphStore>,
        feed: Arc<dyn ChangeFeed>,
        store: Arc<dyn AuthzStore>,
        fga: Option<Fga>,
        matrix: Option<Arc<dyn MatrixApi>>,
    ) -> Self {
        // The barriers (`inherit: false`) keep an owner like roots: the store checks it.
        if let Some(k) = &model.kinds {
            store.set_barrier_kinds(
                k.kinds
                    .iter()
                    .filter(|(_, d)| d.barrier())
                    .map(|(n, _)| n.clone())
                    .collect(),
            );
        }
        Self {
            engine: Engine::new(Arc::new(model), graph, store),
            feed,
            fga,
            matrix,
            generation: AtomicU64::new(1),
            cache: Mutex::new(Cache::default()),
            wake: Arc::new(Notify::new()),
            subscribed: std::sync::atomic::AtomicBool::new(false),
            node_agent: None,
        }
    }

    /// The account of each node's own agent (`{key}`: the node's key), let in a
    /// node of a kind never shared (`share: false`) by a `role.grant`.
    pub fn with_node_agent(mut self, template: Option<String>) -> Self {
        self.node_agent = template;
        self
    }

    /// The own agent of the node `key`, when the configuration names one.
    pub fn node_agent(&self, key: &NodeKey) -> Option<String> {
        self.node_agent
            .as_ref()
            .map(|t| t.replace("{key}", &key.to_string()))
    }

    /// The active kinds, when they are not the model's (`members:` of a kind).
    pub fn with_kinds(mut self, kinds: Arc<dyn stroma_graph::ports::kinds::KindSource>) -> Self {
        self.engine.kinds = Some(kinds);
        self.engine
            .store
            .set_barrier_kinds(self.engine.barrier_kinds());
        self
    }

    pub fn model(&self) -> &Model {
        &self.engine.model
    }

    pub fn store(&self) -> &Arc<dyn AuthzStore> {
        &self.engine.store
    }

    pub fn feed(&self) -> &Arc<dyn ChangeFeed> {
        &self.feed
    }

    pub fn fga(&self) -> Option<&Fga> {
        self.fga.as_ref()
    }

    pub fn matrix(&self) -> Option<&Arc<dyn MatrixApi>> {
        self.matrix.as_ref()
    }

    /// The kind set of the model, when it has one (else the configured kinds).
    pub fn kinds(&self) -> Option<KindSet> {
        self.engine.model.kinds.clone()
    }

    /// Registers the outbox subscribers (tuples and owners from the first
    /// change ever, rooms from now) and, with OpenFGA, makes sure the
    /// compiled model is there.
    pub async fn start(&self) -> Result<(), AuthzError> {
        self.subscribe_once().await?;
        if self.fga.is_some() {
            self.ensure_model().await?;
        }
        Ok(())
    }

    /// Registers the subscribers once per process (idempotent in the store).
    pub(crate) async fn subscribe_once(&self) -> Result<(), AuthzError> {
        if self.subscribed.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.feed.subscribe(TUPLES, FeedStart::Beginning).await?;
        self.feed.subscribe(OWNERS, FeedStart::Beginning).await?;
        self.feed.subscribe(ROOMS, FeedStart::Now).await?;
        self.subscribed.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Something changed: cached decisions are dropped.
    pub fn bump(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    fn cached(&self, key: &CacheKey) -> Option<bool> {
        let g = self.generation.load(Ordering::SeqCst);
        let mut c = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if c.generation != g {
            c.generation = g;
            c.entries.clear();
            return None;
        }
        c.entries.get(key).copied()
    }

    fn remember(&self, key: CacheKey, allowed: bool, generation: u64) {
        let mut c = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if c.generation != generation {
            return;
        }
        if c.entries.len() >= CACHE_MAX {
            c.entries.clear();
        }
        c.entries.insert(key, allowed);
    }

    /// Whether `user` holds `permission` on `node`: OpenFGA when the tuples
    /// are up to date with Postgres, else Postgres itself; cached.
    pub async fn allowed(
        &self,
        user: &UserId,
        permission: &str,
        node: &NodeKey,
    ) -> Result<bool, AuthzError> {
        let lagging = self.lagging().await?;
        let key = (user.clone(), permission.to_owned(), node.clone());
        let generation = self.generation.load(Ordering::SeqCst);
        if !lagging && let Some(hit) = self.cached(&key) {
            return Ok(hit);
        }
        let allowed = match (&self.fga, lagging) {
            (Some(fga), false) => {
                let fga_says = fga
                    .check(
                        &tuple::user_object(user),
                        permission,
                        &tuple::node_object(node),
                    )
                    .await
                    .map_err(|e| AuthzError::Other(e.to_string()))?;
                if fga_says {
                    true
                } else {
                    let pg = self.engine.explain(user, permission, node).await?;
                    if pg.allowed {
                        tracing::warn!(user = %user, permission, node = %node,
                            "authz: OpenFGA and Postgres disagree (Postgres decides; run stroma authz compare)");
                    }
                    pg.allowed
                }
            }
            _ => self.engine.explain(user, permission, node).await?.allowed,
        };
        if !lagging {
            self.remember(key, allowed, generation);
        }
        Ok(allowed)
    }
}

#[async_trait]
impl Access for Authz {
    async fn visible(
        &self,
        user: &UserId,
        nodes: &[NodeKey],
    ) -> Result<std::collections::BTreeSet<NodeKey>, AccessError> {
        self.catch_up_owners().await?;
        Ok(self.engine.visible(user, nodes).await?)
    }

    async fn audience(&self, node: &NodeKey) -> Result<Audience, AccessError> {
        self.catch_up_owners().await?;
        Ok(self.engine.audience(node).await?)
    }

    async fn explain(
        &self,
        user: &UserId,
        permission: &str,
        node: &NodeKey,
    ) -> Result<Explanation, AccessError> {
        self.catch_up_owners().await?;
        Ok(self.engine.explain(user, permission, node).await?)
    }

    async fn visibilities(
        &self,
        nodes: &[NodeKey],
    ) -> Result<std::collections::BTreeMap<NodeKey, &'static str>, AccessError> {
        let set = self.engine.store.visibilities().await?;
        let default = self.engine.model.visibility.default;
        Ok(nodes
            .iter()
            .map(|k| (k.clone(), set.get(k).copied().unwrap_or(default).as_str()))
            .collect())
    }

    async fn reach(&self, node: &NodeKey) -> Result<Vec<NodeKey>, AccessError> {
        Ok(match self.engine.path(node).await? {
            Some(p) => p.keys(),
            None => vec![node.clone()],
        })
    }
}
