// SPDX-License-Identifier: AGPL-3.0-or-later
//! Delegations: what a person lets one of their agents do for them.
//!
//! A delegation names an agent account, a node (it holds there and below),
//! actions (names or patterns) and a deadline. It is sent by the person
//! (`delegation.grant`, device-only in `stroma/default`: from their own verified
//! device, or confirmed there when asked through the API). It never exceeds the
//! person's rights: an agent's call is authorized as the person, at every call
//! (rights lost are lost for the agent too). What it does not cover waits for
//! the person's approval ([`crate::gate`]); once every delegation to the agent
//! has expired or been revoked, its calls are refused.
//!
//! Some actions are never exposed to an agent nor delegable ([`never_for_agents`]):
//! `account.*` and every action with a write-only field (the secret would pass
//! through the model), `approval.decide` (an agent never approves),
//! `member.vouch`, and `delegation.*` / `agent.*` (an agent never delegates).

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use serde::Serialize;
use serde_json::{Value, json};
use stroma_actions::{
    Agents, Catalog, CatalogError, ExecCall, ExecError, ExecMode, ExecOutput, Executor, ExecutorRef,
};
use stroma_graph::ports::store::{CallStatus, GraphStore, JournalEntry};
use stroma_graph::{NodeKey, NodeRef, UserId};

use crate::store::McpStore;
use crate::util::{matches, parse_date_ms, parse_duration_ms};

pub const DELEGATION_GRANT: &str = "delegation.grant";
pub const DELEGATION_REVOKE: &str = "delegation.revoke";
pub const AGENT_REGISTER: &str = "agent.register";
pub const AGENT_UNREGISTER: &str = "agent.unregister";
/// Name of this executor.
pub const EXECUTOR: &str = "delegation";

pub const SCHEMAS: [&str; 5] = [
    DELEGATION_GRANT,
    DELEGATION_REVOKE,
    AGENT_REGISTER,
    AGENT_UNREGISTER,
    crate::mandate::AGENT_MANDATE,
];

/// Actions (patterns) never exposed to an agent and never delegated.
pub const NEVER: [&str; 5] = [
    "account.*",
    "approval.decide",
    "member.vouch",
    "delegation.*",
    "agent.*",
];

/// Default lifetime of a delegation, and the longest one.
pub const DEFAULT_DURATION_MS: i64 = 30 * 86_400_000;
pub const MAX_DURATION_MS: i64 = 366 * 86_400_000;

/// The actions of a catalog that carry secrets (a write-only field).
pub fn with_secrets(catalog: &Catalog) -> BTreeSet<String> {
    catalog
        .list()
        .filter(|d| catalog.has_secrets(&d.name))
        .map(|d| d.name.clone())
        .collect()
}

/// Why `action` is never for an agent, if it is not (`secrets`: the
/// actions with write-only fields, [`with_secrets`]).
pub fn never_for_agents(secrets: &BTreeSet<String>, action: &str) -> Option<String> {
    if let Some(p) = NEVER.iter().find(|p| matches(p, action)) {
        return Some(match *p {
            "approval.decide" => "an agent never approves".to_owned(),
            "account.*" => format!("{action} carries an account's secrets: never through an agent"),
            "delegation.*" | "agent.*" => {
                "an agent never delegates nor registers agents".to_owned()
            }
            _ => format!("{action} is never for an agent"),
        });
    }
    if secrets.contains(action) {
        return Some(format!(
            "{action} has write-only fields (secrets): never through an agent, the secret would pass through its model"
        ));
    }
    None
}

/// Adds the actions of delegations and agents to a catalog.
pub fn register(catalog: &Catalog) -> Result<(), CatalogError> {
    for name in SCHEMAS {
        catalog.register_socle(name, ExecutorRef(EXECUTOR.to_owned()))?;
    }
    Ok(())
}

/// One delegation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Delegation {
    pub id: String,
    pub delegator: UserId,
    pub agent: UserId,
    pub node: NodeKey,
    pub actions: Vec<String>,
    pub note: Option<String>,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
    pub revoked_at_ms: Option<i64>,
    pub revoked_by: Option<UserId>,
    pub call_id: String,
}

impl Delegation {
    pub fn live(&self, now_ms: i64) -> bool {
        self.revoked_at_ms.is_none() && self.expires_at_ms > now_ms
    }

    pub fn covers_action(&self, action: &str) -> bool {
        self.actions.iter().any(|p| matches(p, action))
    }

    pub fn view(&self, now_ms: i64) -> Value {
        json!({
            "id": self.id, "from": self.delegator.as_str(), "agent": self.agent.as_str(),
            "node": self.node.as_str(), "actions": self.actions, "note": self.note,
            "created_at_ms": self.created_at_ms, "expires_at_ms": self.expires_at_ms,
            "revoked_at_ms": self.revoked_at_ms, "live": self.live(now_ms),
            "mandate": crate::mandate::is_mandate(self),
        })
    }
}

/// Why no live delegation lets `agent` act for `person`: none at all, or how
/// the one that ended last ended (revoked, or expired).
pub fn why_none(all: &[Delegation], person: &UserId, agent: &UserId, now_ms: i64) -> String {
    // When each delegation stopped holding, and whether by a revocation.
    let end = |d: &Delegation| match d.revoked_at_ms {
        Some(r) if r < d.expires_at_ms => (r, true),
        _ => (d.expires_at_ms, false),
    };
    let Some((at, revoked)) = all.iter().map(end).max() else {
        return format!("{person} delegated nothing to {agent}");
    };
    let ago = (now_ms - at).max(0) / 1000;
    if revoked {
        format!("the delegation from {person} to {agent} was revoked ({ago} s ago)")
    } else {
        format!(
            "the delegation from {person} to {agent} expired ({ago} s ago): ask {person} to delegate again"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(created: i64, expires: i64, revoked: Option<i64>) -> Delegation {
        Delegation {
            id: format!("dlg_{created}"),
            delegator: UserId::parse("@bob:acme.example").unwrap(),
            agent: UserId::parse("@stroma_agent_eve:acme.example").unwrap(),
            node: NodeKey::parse("k3x9a2").unwrap(),
            actions: vec!["space.*".into()],
            note: None,
            created_at_ms: created,
            expires_at_ms: expires,
            revoked_at_ms: revoked,
            revoked_by: None,
            call_id: "c".into(),
        }
    }

    #[test]
    fn the_last_delegation_to_end_says_why() {
        let bob = UserId::parse("@bob:acme.example").unwrap();
        let eve = UserId::parse("@stroma_agent_eve:acme.example").unwrap();
        assert!(why_none(&[], &bob, &eve, 0).contains("delegated nothing"));
        // An older one expired, the last one was revoked: revoked.
        let all = [d(0, 40_000, None), d(100_000, 900_000, Some(200_000))];
        assert!(why_none(&all, &bob, &eve, 300_000).contains("revoked"));
        // An older one revoked, the last one expired: expired.
        let all = [d(0, 900_000, Some(10_000)), d(100_000, 140_000, None)];
        assert!(why_none(&all, &bob, &eve, 300_000).contains("expired (160 s ago)"));
        // Revoked after its deadline: it had expired.
        let all = [d(0, 40_000, Some(50_000))];
        assert!(why_none(&all, &bob, &eve, 60_000).contains("expired"));
        assert!(d(0, 40_000, None).live(39_999) && !d(0, 40_000, None).live(40_000));
        assert!(!d(0, 40_000, Some(1)).live(2));
        assert!(
            d(0, 1, None).covers_action("space.create")
                && !d(0, 1, None).covers_action("role.grant")
        );
    }
}

/// Runs `delegation.grant`, `delegation.revoke`, `agent.register`,
/// `agent.unregister`: one write and its journal entry in one transaction.
#[derive(Debug, Clone)]
pub struct DelegationExecutor {
    store: Arc<dyn McpStore>,
    graph: Arc<dyn GraphStore>,
    agents: Arc<dyn Agents>,
    /// The actions of the catalog and those never for an agent (a grant naming
    /// an unknown action, or one never delegated, is refused).
    known: Arc<BTreeSet<String>>,
    never: Arc<BTreeSet<String>>,
    /// `[agents.mandate]` (`agent.mandate` switches it).
    mandate: Option<Arc<crate::mandate::Mandate>>,
}

impl DelegationExecutor {
    pub fn new(
        store: Arc<dyn McpStore>,
        graph: Arc<dyn GraphStore>,
        agents: Arc<dyn Agents>,
        catalog: &Catalog,
    ) -> Self {
        let mut known: BTreeSet<String> = catalog.list().map(|d| d.name.clone()).collect();
        known.extend(SCHEMAS.iter().map(|n| (*n).to_owned()));
        let secrets = with_secrets(catalog);
        let never = known
            .iter()
            .filter(|a| never_for_agents(&secrets, a).is_some())
            .cloned()
            .collect();
        Self {
            store,
            graph,
            agents,
            known: Arc::new(known),
            never: Arc::new(never),
            mandate: None,
        }
    }

    /// `[agents.mandate]`: what `agent.mandate` switches.
    pub fn with_mandate(mut self, mandate: Option<Arc<crate::mandate::Mandate>>) -> Self {
        self.mandate = mandate;
        self
    }

    /// `agent.mandate` `{node, on}`: the person turns her account mandate off or on
    /// (a new row of the switch, the latest one telling; never an agent).
    async fn switch_mandate(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        if call.actor.is_agent() || call.actor.agent.is_some() {
            return Err(ExecError::Invalid(
                "an agent never switches a mandate".into(),
            ));
        }
        let m = self.mandate.as_ref().ok_or_else(|| {
            ExecError::Invalid("no account mandate here ([agents.mandate] unset)".into())
        })?;
        let on = call
            .input
            .get("on")
            .and_then(Value::as_bool)
            .ok_or_else(|| ExecError::Invalid("on: true or false".into()))?;
        let raw = call
            .input
            .get("node")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let root = self.resolve(raw).await?;
        let person = call.actor.user.clone();
        m.own_root(&person, &root)
            .await
            .map_err(ExecError::Invalid)?;
        let agent = m
            .agent_of(&root)
            .ok_or_else(|| ExecError::Invalid("no own agent for this space".into()))?;
        let now = call.now_ms;
        let d = Delegation {
            id: format!(
                "{}{}",
                crate::mandate::MANDATE_PREFIX,
                uuid::Uuid::now_v7().simple()
            ),
            delegator: person,
            agent: agent.clone(),
            node: root.clone(),
            actions: if on { vec!["*".to_owned()] } else { Vec::new() },
            note: Some("account mandate".into()),
            created_at_ms: now,
            // The switch never ends by itself: the latest row tells.
            expires_at_ms: now + 100 * 366 * 86_400_000,
            revoked_at_ms: None,
            revoked_by: None,
            call_id: call.call_id.clone(),
        };
        let output = json!({ "mandate": on, "node": root.as_str(), "agent": agent.as_str() });
        if mode == ExecMode::Commit {
            let mut entry = journal.clone();
            entry.status = CallStatus::Done;
            entry.output = Some(output.clone());
            self.store.grant(&d, &entry).await?;
            tracing::info!(node = %root, on, "account mandate switched");
        }
        Ok(ExecOutput {
            node: None,
            changes: Vec::new(),
            output,
        })
    }

    /// Checks the actions of a grant: known (or a pattern matching one), never
    /// a pattern or a name of the actions an agent never gets.
    fn check_actions(&self, actions: &[String]) -> Result<Vec<String>, ExecError> {
        let mut out: Vec<String> = Vec::new();
        for a in actions {
            let a = a.trim().to_owned();
            if NEVER.iter().any(|p| matches(p, &a) || a == *p) || self.never.contains(&a) {
                return Err(ExecError::Invalid(format!(
                    "{a} is never delegated (account.*, actions with secrets, approval.decide, member.vouch, delegation.*, agent.*)"
                )));
            }
            if a != "*" && !self.known.iter().any(|k| matches(&a, k)) {
                return Err(ExecError::Invalid(format!("no action matches {a}")));
            }
            if !out.contains(&a) {
                out.push(a);
            }
        }
        Ok(out)
    }

    async fn resolve(&self, raw: &str) -> Result<NodeKey, ExecError> {
        let r = NodeRef::parse(raw).map_err(|e| ExecError::Invalid(e.to_string()))?;
        let mut tx = self.graph.begin().await?;
        let found = tx.resolve(&r).await?;
        let _ = tx.rollback().await;
        found
            .map(|r| r.key)
            .ok_or_else(|| ExecError::NotFound(format!("no space {raw}")))
    }

    async fn grant(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let who = &call.actor;
        if who.is_agent() {
            return Err(ExecError::Invalid("an agent never delegates".into()));
        }
        let input = &call.input;
        let agent = input
            .get("agent")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let agent = UserId::parse(agent).map_err(|e| ExecError::Invalid(e.to_string()))?;
        if agent == who.user {
            return Err(ExecError::Invalid(
                "an agent has its own account: you cannot delegate to yourself".into(),
            ));
        }
        if !self.agents.is_agent(&agent).await {
            return Err(ExecError::Invalid(format!(
                "{agent} is not an agent account: it registers itself first (agent.register), or use an account of Stroma's agent namespace"
            )));
        }
        let node_raw = input
            .get("node")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let node = self.resolve(node_raw).await?;
        let actions: Vec<String> = input
            .get("actions")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let actions = self.check_actions(&actions)?;
        let now = call.now_ms;
        let until = match (
            input.get("until").and_then(Value::as_str),
            input.get("duration").and_then(Value::as_str),
        ) {
            (Some(_), Some(_)) => {
                return Err(ExecError::Invalid(
                    "give until or duration, not both".into(),
                ));
            }
            (Some(u), None) => parse_date_ms(u)
                .ok_or_else(|| ExecError::Invalid(format!("until: not a date: {u}")))?,
            (None, Some(d)) => {
                now + parse_duration_ms(d)
                    .ok_or_else(|| ExecError::Invalid(format!("duration: {d}")))?
            }
            (None, None) => now + DEFAULT_DURATION_MS,
        };
        if until <= now {
            return Err(ExecError::Invalid("this deadline has passed".into()));
        }
        if until - now > MAX_DURATION_MS {
            return Err(ExecError::Invalid(
                "a delegation lasts at most 366 days".into(),
            ));
        }
        let d = Delegation {
            id: format!("dlg_{}", uuid::Uuid::now_v7().simple()),
            delegator: who.user.clone(),
            agent,
            node,
            actions,
            note: input.get("note").and_then(Value::as_str).map(str::to_owned),
            created_at_ms: now,
            expires_at_ms: until,
            revoked_at_ms: None,
            revoked_by: None,
            call_id: call.call_id.clone(),
        };
        let output = d.view(now);
        if mode == ExecMode::Commit {
            let mut entry = journal.clone();
            entry.status = CallStatus::Done;
            entry.output = Some(output.clone());
            self.store.grant(&d, &entry).await?;
            tracing::info!(id = %d.id, from = %d.delegator, agent = %d.agent, node = %d.node, "delegation granted");
        }
        Ok(ExecOutput {
            node: None,
            changes: Vec::new(),
            output,
        })
    }

    async fn revoke(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let me = call.actor.caller().clone();
        let id = call.input.get("id").and_then(Value::as_str);
        let agent = call
            .input
            .get("agent")
            .and_then(Value::as_str)
            .map(|a| UserId::parse(a).map_err(|e| ExecError::Invalid(e.to_string())))
            .transpose()?;
        if id.is_none() && agent.is_none() {
            return Err(ExecError::Invalid(
                "name the delegation (id) or the agent".into(),
            ));
        }
        let now = call.now_ms;
        let mut ids = Vec::new();
        if let Some(id) = id {
            let d = self
                .store
                .delegation(id)
                .await?
                .ok_or_else(|| ExecError::NotFound(format!("no delegation {id}")))?;
            // The person who gave it, or the agent giving it up.
            if d.delegator != me && d.agent != me {
                return Err(ExecError::NotFound(format!("no delegation {id}")));
            }
            if d.live(now) {
                ids.push(d.id);
            }
        }
        if let Some(agent) = &agent {
            for d in self.store.delegations_between(&me, agent).await? {
                if d.live(now) && !ids.contains(&d.id) {
                    ids.push(d.id);
                }
            }
        }
        let output = json!({ "revoked": ids });
        if mode == ExecMode::Commit {
            let mut entry = journal.clone();
            entry.status = CallStatus::Done;
            entry.output = Some(output.clone());
            self.store.revoke(&ids, &me, now, &entry).await?;
        }
        Ok(ExecOutput {
            node: None,
            changes: Vec::new(),
            output,
        })
    }

    async fn register_agent(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
        on: bool,
    ) -> Result<ExecOutput, ExecError> {
        if call.actor.agent.is_some() {
            return Err(ExecError::Invalid(
                "an agent acting for someone never registers agents".into(),
            ));
        }
        let me = call.actor.user.clone();
        let output = json!({ "agent": me.as_str(), "registered": on });
        if mode == ExecMode::Commit {
            let mut entry = journal.clone();
            entry.status = CallStatus::Done;
            entry.output = Some(output.clone());
            if on {
                self.store.register_agent(&me, call.now_ms, &entry).await?;
            } else {
                self.store
                    .unregister_agent(&me, call.now_ms, &entry)
                    .await?;
            }
        }
        Ok(ExecOutput {
            node: None,
            changes: Vec::new(),
            output,
        })
    }
}

#[async_trait]
impl Executor for DelegationExecutor {
    async fn execute(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        match call.action.as_str() {
            DELEGATION_GRANT => self.grant(call, mode, journal).await,
            DELEGATION_REVOKE => self.revoke(call, mode, journal).await,
            AGENT_REGISTER => self.register_agent(call, mode, journal, true).await,
            AGENT_UNREGISTER => self.register_agent(call, mode, journal, false).await,
            crate::mandate::AGENT_MANDATE => self.switch_mandate(call, mode, journal).await,
            other => Err(ExecError::Unsupported(other.to_owned())),
        }
    }
}
