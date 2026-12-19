// SPDX-License-Identifier: AGPL-3.0-or-later
//! The delegation Gate: an agent acting for a person (`Actor::agent` set)
//! calls only within what that person delegated.
//!
//! - an action never for an agent (account.*, write-only fields,
//!   approval.decide, member.vouch, delegation.*, agent.*): Deny;
//! - no live delegation from the person to the agent (none, revoked, expired):
//!   Deny, with the reason;
//! - covered (an action of a live delegation, every node it names on that
//!   delegation's node or below): the inner Gate decides (the model's approvals:
//!   an agent always waits where a rule applies);
//! - not covered: Hold until the person approves from their verified device
//!   (`by: self`, the default flow), unless the inner Gate denies it, or would
//!   hold it for someone else (one wait at a time: Deny with the reason).
//!
//! Presence (`[agents] present_acts`, unset by default): an agent present in a
//! space by a role of its own there (e.g. each space's assistant) runs these
//! actions there for a person without her delegation, when **both** the
//! person (the Authorizer, before any Gate) and the agent itself (asked here
//! as `Actor::agent`, its own roles) may; the call is journaled in the
//! person's name with the agent, as under a delegation. Anything else, or
//! where its own role does not hold, waits for the person (`by: self`) as
//! outside a delegation, instead of being denied for want of one.
//!
//! Account mandate (`[agents.mandate]`, [`crate::mandate`]): called from a private
//! place of the person's own root, the node's own agent runs anything for her
//! (the inner Gate decides; a wait for her own agreement at level server runs
//! at once), whatever it delegated or where it is present.
//!
//! The Authorizer runs before any Gate, as the person: an agent never exceeds
//! the person's rights, whatever was delegated. `check` has no side effect
//! (also asked for previews).

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use stroma_actions::{
    Authorizer, AuthzDecision, AuthzRequest, Clock, Gate, GateDecision, GateRequest, Hold,
};
use stroma_graph::ports::held::Approver;
use stroma_graph::ports::store::GraphStore;
use stroma_graph::{Actor, NodeKey, UserId};

use crate::delegation::{Delegation, never_for_agents, why_none};
use crate::mandate::{Mandate, is_mandate};
use crate::store::McpStore;
use crate::util::matches;

#[derive(Debug, Clone)]
pub struct DelegationGate {
    inner: Arc<dyn Gate>,
    store: Arc<dyn McpStore>,
    graph: Arc<dyn GraphStore>,
    /// Actions with write-only fields (never for an agent).
    secrets: Arc<BTreeSet<String>>,
    clock: Arc<dyn Clock>,
    /// The flow that asks the person (the default approval flow).
    flow: String,
    /// How long the person has to approve a call outside the delegation.
    hold_ms: i64,
    /// `[agents] present_acts`: what an agent present by its own role runs
    /// for a person without her delegation (`None`: nothing).
    presence: Option<Presence>,
    /// `[agents.mandate]`: the account mandate (`None`: none).
    mandate: Option<Arc<Mandate>>,
}

/// What an agent present in a space by a role of its own runs there for a
/// person without her delegation, and the Authorizer that judges its own rights.
#[derive(Debug, Clone)]
pub struct Presence {
    acts: Vec<String>,
    authorizer: Arc<dyn Authorizer>,
}

impl DelegationGate {
    pub fn new(
        inner: Arc<dyn Gate>,
        store: Arc<dyn McpStore>,
        graph: Arc<dyn GraphStore>,
        secrets: BTreeSet<String>,
        clock: Arc<dyn Clock>,
        flow: String,
        hold_ms: i64,
    ) -> Self {
        Self {
            inner,
            store,
            graph,
            secrets: Arc::new(secrets),
            clock,
            flow,
            hold_ms,
            presence: None,
            mandate: None,
        }
    }

    /// `[agents] present_acts` (names or `prefix.*`): an agent present in a
    /// space by its own role runs these actions there for a person without her
    /// delegation, within both their rights (`authorizer` judges the agent's).
    /// Empty: nothing (every call of an agent needs a delegation).
    pub fn with_presence(mut self, acts: Vec<String>, authorizer: Arc<dyn Authorizer>) -> Self {
        self.presence = (!acts.is_empty()).then_some(Presence { acts, authorizer });
        self
    }

    /// `[agents.mandate]`: the account mandate.
    pub fn with_mandate(mut self, mandate: Option<Arc<Mandate>>) -> Self {
        self.mandate = mandate;
        self
    }

    /// The call is one of `present_acts`, names a space, and the agent itself
    /// (its own roles, as `Actor::agent`) may make it on every node it names.
    async fn present(&self, agent: &UserId, r: &GateRequest) -> bool {
        let Some(p) = &self.presence else {
            return false;
        };
        if !p.acts.iter().any(|a| matches(a, &r.action))
            || !r.targets.iter().any(|t| t.node.is_some())
        {
            return false;
        }
        let own = AuthzRequest {
            actor: Actor::agent(agent.clone()),
            action: r.action.clone(),
            targets: r.targets.clone(),
            input: r.input.clone(),
        };
        matches!(p.authorizer.authorize(&own).await, AuthzDecision::Permit)
    }

    /// `node` is `top` or below it.
    async fn within(&self, top: &NodeKey, node: &NodeKey) -> bool {
        if top == node {
            return true;
        }
        let Ok(mut tx) = self.graph.begin().await else {
            return false;
        };
        let r = tx.is_ancestor(top, node).await.unwrap_or(false);
        let _ = tx.rollback().await;
        r
    }

    /// Whether the live delegations cover this call: the action, and each node
    /// it names under a delegation of that action.
    async fn covered(&self, live: &[&Delegation], r: &GateRequest) -> bool {
        let of_action: Vec<&&Delegation> =
            live.iter().filter(|d| d.covers_action(&r.action)).collect();
        if of_action.is_empty() {
            return false;
        }
        for t in &r.targets {
            let Some(node) = &t.node else { continue };
            let mut ok = false;
            for d in &of_action {
                if self.within(&d.node, node).await {
                    ok = true;
                    break;
                }
            }
            if !ok {
                return false;
            }
        }
        true
    }
}

fn main_node(r: &GateRequest) -> Option<NodeKey> {
    r.targets
        .iter()
        .find(|t| t.role == "node" && t.node.is_some())
        .or_else(|| r.targets.iter().find(|t| t.node.is_some()))
        .and_then(|t| t.node.clone())
}

#[async_trait]
impl Gate for DelegationGate {
    async fn check(&self, r: &GateRequest) -> GateDecision {
        // An agent's decision on a held call from its own command room (no
        // delegation) goes on to the core, which refuses it and records the attempt
        // in the call's history; through MCP it is denied here.
        let core_refuses = r.actor.agent.is_none() && r.action == stroma_actions::APPROVAL_DECIDE;
        if r.actor.is_agent()
            && !core_refuses
            && let Some(reason) = never_for_agents(&self.secrets, &r.action)
        {
            return GateDecision::Deny { reason };
        }
        let Some(agent) = r.actor.agent.clone() else {
            return self.inner.check(r).await;
        };
        let person = r.actor.user.clone();
        if let Some(m) = &self.mandate
            && m.state(&agent, &person).await.holds()
        {
            // Her account mandate: all her rights (the Authorizer judged them); her own
            // agreement is not asked; a wait for her device or for someone else stays.
            return match self.inner.check(r).await {
                GateDecision::Hold(h)
                    if h.by == Approver::User(person.clone())
                        && h.level == stroma_graph::ports::held::Level::Server =>
                {
                    GateDecision::Allow
                }
                d => d,
            };
        }
        let now = self.clock.now_ms();
        let all = match self.store.delegations_between(&person, &agent).await {
            Ok(a) => a.into_iter().filter(|d| !is_mandate(d)).collect::<Vec<_>>(),
            Err(e) => {
                return GateDecision::Deny {
                    reason: format!("cannot read delegations: {e}"),
                };
            }
        };
        let live: Vec<&Delegation> = all.iter().filter(|d| d.live(now)).collect();
        if live.is_empty() && self.presence.is_none() {
            return GateDecision::Deny {
                reason: why_none(&all, &person, &agent, now),
            };
        }
        if !live.is_empty() && self.covered(&live, r).await {
            return self.inner.check(r).await;
        }
        if self.present(&agent, r).await {
            return self.inner.check(r).await;
        }
        let outside = if live.is_empty() {
            format!("outside what {agent} does for {person} where it is present")
        } else {
            format!("outside what {person} delegated to {agent}")
        };
        match self.inner.check(r).await {
            GateDecision::Deny { reason } => GateDecision::Deny { reason },
            GateDecision::Hold(h) if h.by == Approver::User(person.clone()) => {
                GateDecision::Hold(Hold {
                    reason: format!("{outside}; {}", h.reason),
                    ..h
                })
            }
            GateDecision::Hold(h) => GateDecision::Deny {
                reason: format!(
                    "{outside}, and it would also wait for {} ({}): one wait at a time; ask {person} to delegate it, or to ask for it",
                    h.by, h.reason
                ),
            },
            GateDecision::Allow => GateDecision::Hold(Hold {
                reason: format!(
                    "{outside}: waiting for {person} to approve it (asked by an agent)"
                ),
                by: Approver::User(person),
                node: main_node(r),
                expires_at_ms: now + self.hold_ms,
                flow: self.flow.clone(),
                // What an agent asks outside its delegation and needs no device otherwise: her session
                // is enough to agree (oz-confirmations; a device-only action keeps its own wait above).
                level: stroma_graph::ports::held::Level::Server,
            }),
        }
    }
}
