// SPDX-License-Identifier: AGPL-3.0-or-later
//! The account mandate (`[agents.mandate]`): called from a private place of a
//! person's own root (e.g. her account and its private spaces), a node's own
//! agent acts for her with **all** her rights, everywhere she has access, and
//! the waits the model sets for her own agreement (`by: self`, level server)
//! run at once.
//!
//! - where: the agent is the node's own agent (`[agents] node_agent`) of a
//!   place whose kind is one of `places`, not archived, under (or being) a root
//!   of kind `root_kind`, and the person is the only human with a role on that
//!   place and on that root (an agent's call from any other place: unchanged);
//! - switch: on by default (`default_on`), turned off and on by the person
//!   herself (`agent.mandate`, never by an agent): rows of the delegations table
//!   from her to her root's own agent, id `mdt_…`, the latest one telling (its
//!   actions `["*"]`: on; empty, or revoked: off). These rows are never taken for
//!   ordinary delegations;
//! - limit: the Authorizer still judges every call as the person (never more
//!   than her rights); actions never for an agent stay refused; a wait for her
//!   own device (level device), or for someone else, stays.

use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::{Value, json};
use stroma_actions::{Access, Agents};
use stroma_graph::ports::store::GraphStore;
use stroma_graph::{Node, NodeKey, UserId};

use crate::delegation::Delegation;
use crate::store::McpStore;

/// The id prefix of the rows of the mandate's switch.
pub const MANDATE_PREFIX: &str = "mdt_";
/// The action that turns the mandate off and on (the person herself).
pub const AGENT_MANDATE: &str = "agent.mandate";

/// Whether a row of the delegations table is a mandate's switch (never an
/// ordinary delegation).
pub fn is_mandate(d: &Delegation) -> bool {
    d.id.starts_with(MANDATE_PREFIX)
}

/// `[agents.mandate]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MandateConfig {
    /// The kind of a person's own root (e.g. `account`).
    pub root_kind: String,
    /// The kinds of the places it is called from (the root's kind included
    /// when the root itself is one).
    pub places: Vec<String>,
    /// On for everyone until the person turns it off.
    pub default_on: bool,
}

/// What the mandate says for an agent's call for a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MandateState {
    /// It holds: the agent acts with all her rights.
    Holds { root: NodeKey, place: NodeKey },
    /// A private place of her root, but she turned it off.
    Off { root: NodeKey, place: NodeKey },
    /// Not a call from a private place of her own root (why).
    NotHere(String),
}

impl MandateState {
    pub fn holds(&self) -> bool {
        matches!(self, Self::Holds { .. })
    }

    /// For an agent (tools/list, whoami).
    pub fn view(&self) -> Value {
        match self {
            Self::Holds { root, place } => {
                json!({ "holds": true, "root": root.as_str(), "place": place.as_str(),
                        "note": "Account mandate: you act with all the rights of this person, in every space she has access to (her rights are checked at each call); her own agreement is not asked." })
            }
            Self::Off { root, place } => {
                json!({ "holds": false, "switched_off": true, "root": root.as_str(), "place": place.as_str() })
            }
            Self::NotHere(why) => json!({ "holds": false, "why": why }),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Mandate {
    cfg: MandateConfig,
    /// `[agents] node_agent` split around `{key}`.
    before: String,
    after: String,
    store: Arc<dyn McpStore>,
    graph: Arc<dyn GraphStore>,
    access: Arc<dyn Access>,
    agents: Arc<dyn Agents>,
}

impl Mandate {
    /// `None` without a node agent template naming `{key}`.
    pub fn new(
        cfg: MandateConfig,
        node_agent: &str,
        store: Arc<dyn McpStore>,
        graph: Arc<dyn GraphStore>,
        access: Arc<dyn Access>,
        agents: Arc<dyn Agents>,
    ) -> Option<Self> {
        let (before, after) = node_agent.split_once("{key}")?;
        Some(Self {
            cfg,
            before: before.to_owned(),
            after: after.to_owned(),
            store,
            graph,
            access,
            agents,
        })
    }

    pub fn config(&self) -> &MandateConfig {
        &self.cfg
    }

    /// The own agent of node `key`.
    pub fn agent_of(&self, key: &NodeKey) -> Option<UserId> {
        UserId::parse(&format!("{}{}{}", self.before, key.as_str(), self.after)).ok()
    }

    /// The node an agent is the own agent of.
    pub fn place_of(&self, agent: &UserId) -> Option<NodeKey> {
        let k = agent
            .as_str()
            .strip_prefix(self.before.as_str())?
            .strip_suffix(self.after.as_str())?;
        NodeKey::parse(k).ok()
    }

    async fn node(&self, key: &NodeKey) -> Option<Node> {
        let mut tx = self.graph.begin().await.ok()?;
        let n = tx.node(key).await.ok().flatten();
        let _ = tx.rollback().await;
        n
    }

    /// The root of kind `root_kind` of a place: itself, or an ancestor.
    async fn root_of(&self, place: &Node) -> Option<NodeKey> {
        if place.kind.as_str() == self.cfg.root_kind && place.parents.is_empty() {
            return Some(place.key.clone());
        }
        let mut tx = self.graph.begin().await.ok()?;
        let above = tx.ancestors(&place.key).await.ok()?;
        let mut found = None;
        for k in above {
            if let Ok(Some(n)) = tx.node(&k).await
                && n.kind.as_str() == self.cfg.root_kind
                && n.parents.is_empty()
            {
                found = Some(n.key);
                break;
            }
        }
        let _ = tx.rollback().await;
        found
    }

    /// The person is the only human with a role on the node (agents aside).
    async fn alone(&self, person: &UserId, node: &NodeKey) -> bool {
        let Ok(a) = self.access.audience(node).await else {
            return false;
        };
        let mut humans = BTreeSet::new();
        for m in &a.members {
            if self.place_of(m).is_some() || self.agents.is_agent(m).await {
                continue;
            }
            humans.insert(m.clone());
        }
        humans.len() == 1 && humans.contains(person)
    }

    /// Her switch: the latest mandate row from her to the root's own agent.
    pub async fn switched_on(&self, person: &UserId, root: &NodeKey) -> bool {
        let Some(agent) = self.agent_of(root) else {
            return false;
        };
        let rows = self
            .store
            .delegations_between(person, &agent)
            .await
            .unwrap_or_default();
        match rows
            .iter()
            .filter(|d| is_mandate(d) && &d.node == root)
            .max_by_key(|d| (d.created_at_ms, d.id.clone()))
        {
            None => self.cfg.default_on,
            Some(d) => d.revoked_at_ms.is_none() && d.actions.iter().any(|a| a == "*"),
        }
    }

    /// Whether `root` is a root of `root_kind` where `person` is the only
    /// human (what `agent.mandate` switches).
    pub async fn own_root(&self, person: &UserId, root: &NodeKey) -> Result<(), String> {
        let n = self
            .node(root)
            .await
            .ok_or_else(|| format!("no space {root}"))?;
        if n.kind.as_str() != self.cfg.root_kind || !n.parents.is_empty() {
            return Err(format!(
                "{root} is not a person's own root (kind {})",
                self.cfg.root_kind
            ));
        }
        if !self.alone(person, root).await {
            return Err(format!("{root} is not {person}'s own root"));
        }
        Ok(())
    }

    /// What the mandate says for `agent` acting for `person`.
    pub async fn state(&self, agent: &UserId, person: &UserId) -> MandateState {
        let Some(key) = self.place_of(agent) else {
            return MandateState::NotHere(format!("{agent} is not a space's own agent"));
        };
        let Some(place) = self.node(&key).await else {
            return MandateState::NotHere(format!("no space {key}"));
        };
        if !self.cfg.places.iter().any(|k| k == place.kind.as_str()) {
            return MandateState::NotHere(format!(
                "{key} is a {}, not one of the private places of a person's own root",
                place.kind.as_str()
            ));
        }
        let archived = match self.graph.begin().await {
            Ok(mut tx) => {
                let a = tx.has_archived_ancestor(&key).await.unwrap_or(true);
                let _ = tx.rollback().await;
                a || place.archived
            }
            Err(_) => true,
        };
        if archived {
            return MandateState::NotHere(format!("{key} is archived"));
        }
        let Some(root) = self.root_of(&place).await else {
            return MandateState::NotHere(format!(
                "{key} is under no root of kind {}",
                self.cfg.root_kind
            ));
        };
        if !self.alone(person, &key).await || !self.alone(person, &root).await {
            return MandateState::NotHere(format!("{key} is not a place of {person} alone"));
        }
        if !self.switched_on(person, &root).await {
            return MandateState::Off { root, place: key };
        }
        MandateState::Holds { root, place: key }
    }
}
