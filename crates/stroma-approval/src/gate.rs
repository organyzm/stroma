// SPDX-License-Identifier: AGPL-3.0-or-later
//! The approval Gate: Hold for the actions of the model's `approvals:`.
//!
//! - no rule for the action, or `when: agent` and a person calls: Allow;
//! - a person who already holds `by` on the call's node (or is the person of
//!   `by: self`): Allow, without waiting;
//! - an agent: always Hold (an agent never approves, not even its own calls);
//! - else Hold, with who may decide, the node, the deadline of the flow and
//!   who will be asked (in the reason).
//!
//! Composed inside `DeviceGate` (stroma-requests) by the daemon. `check` has no
//! side effect (it is also asked for previews).

use std::sync::Arc;

use async_trait::async_trait;
use stroma_actions::{Access, Clock, Gate, GateDecision, GateRequest, Hold};
use stroma_graph::NodeKey;
use stroma_graph::ports::held::Approver;

use crate::rules::{By, Policy, Rule, When};

#[derive(Debug, Clone)]
pub struct ApprovalGate {
    policy: Arc<Policy>,
    access: Arc<dyn Access>,
    clock: Arc<dyn Clock>,
    /// The catalog: an action's own `approval` (its manifest) when the policy has no rule for it.
    catalog: Option<Arc<stroma_actions::Catalog>>,
    /// How the reason names the people asked (their display names, stroma-18).
    names: Arc<dyn stroma_actions::Names>,
}

impl ApprovalGate {
    pub fn new(policy: Arc<Policy>, access: Arc<dyn Access>, clock: Arc<dyn Clock>) -> Self {
        Self {
            policy,
            access,
            clock,
            catalog: None,
            names: Arc::new(stroma_actions::NoNames),
        }
    }

    /// Names the people asked by their display names in the reason.
    pub fn with_names(mut self, names: Arc<dyn stroma_actions::Names>) -> Self {
        self.names = names;
        self
    }

    /// Also the approvals the actions' manifests declare (`approval = { by, when, flow }` in
    /// `action.toml`, received actions included): the policy's own rules (the model, the
    /// configuration) win.
    pub fn with_catalog(mut self, catalog: Arc<stroma_actions::Catalog>) -> Self {
        self.catalog = Some(catalog);
        self
    }
}

/// `Alice`, `Alice or Bob`, `Alice, Bob or Carla`.
fn or_list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

fn main_node(r: &GateRequest, on: Option<&str>) -> Option<NodeKey> {
    // A rule `on` another target: `by` is held there (the other side of a joint call).
    if let Some(on) = on {
        return r
            .targets
            .iter()
            .find(|t| t.role == on)
            .and_then(|t| t.node.clone());
    }
    r.targets
        .iter()
        .find(|t| t.role == "node" && t.node.is_some())
        .or_else(|| r.targets.iter().find(|t| t.node.is_some()))
        .and_then(|t| t.node.clone())
}

#[async_trait]
impl Gate for ApprovalGate {
    async fn check(&self, r: &GateRequest) -> GateDecision {
        let declared;
        let rule = match self.policy.rules.find(&r.action) {
            Some(rule) => rule,
            None => {
                let Some(a) = self
                    .catalog
                    .as_ref()
                    .and_then(|c| c.get(&r.action))
                    .and_then(|d| d.approval.clone())
                else {
                    return GateDecision::Allow;
                };
                declared = Rule {
                    by: By::parse(&a.by),
                    when: if a.when.as_deref() == Some("agent") {
                        When::Agent
                    } else {
                        When::Always
                    },
                    flow: a.flow,
                    params: a.params,
                    on: a.on,
                };
                &declared
            }
        };
        let agent = r.actor.is_agent();
        if rule.when == When::Agent && !agent {
            return GateDecision::Allow;
        }
        let node = main_node(r, rule.on.as_deref());
        let by = match &rule.by {
            By::Permission(p) => Approver::Permission(p.clone()),
            By::Requester => Approver::User(r.actor.user.clone()),
            By::Owners if self.policy.owners.is_empty() => {
                return GateDecision::Deny {
                    reason: format!(
                        "{} waits for one of the owners named at installation, and none was named ([setup] owners, stroma init --owner)",
                        r.action
                    ),
                };
            }
            By::Owners => Approver::Users(self.policy.owners.clone()),
        };
        if !agent {
            match &by {
                Approver::User(u) if u == &r.actor.user => return GateDecision::Allow,
                Approver::Permission(p) => {
                    let Some(n) = &node else {
                        return GateDecision::Deny {
                            reason: format!(
                                "{} waits for {p} on its space, and names none",
                                r.action
                            ),
                        };
                    };
                    match self.access.explain(&r.actor.user, p, n).await {
                        Ok(ex) if ex.allowed => return GateDecision::Allow,
                        Ok(_) => {}
                        Err(e) => {
                            return GateDecision::Deny {
                                reason: format!("cannot check who may approve: {e}"),
                            };
                        }
                    }
                }
                // `by: owners` always waits, even for an owner: an explicit decision.
                Approver::User(_) | Approver::Users(_) => {}
            }
        }
        let flow = self.policy.flow(rule.flow.as_deref());
        let params = self.policy.params(flow, Some(rule));
        let deadline = flow.deadline_ms(&params).unwrap_or(7 * 86_400_000);
        let expires_at_ms = self.clock.now_ms() + deadline;
        let names = &*self.names;
        let mut people = Vec::new();
        let who = match &by {
            Approver::User(u) => stroma_actions::person_name(names, u).await,
            Approver::Users(l) => {
                for u in l {
                    people.push(stroma_actions::person_name(names, u).await);
                }
                or_list(&people)
            }
            Approver::Permission(p) => {
                if let Some(n) = &node
                    && let Ok(aud) = self.access.audience(n).await
                {
                    for u in aud.members {
                        if self.access.explain(&u, p, n).await.is_ok_and(|e| e.allowed) {
                            people.push(stroma_actions::person_name(names, &u).await);
                        }
                    }
                }
                if people.is_empty() {
                    format!("someone who may {p} there (nobody may yet)")
                } else {
                    or_list(&people)
                }
            }
        };
        // Plain words (stroma-18): "needs an approval from Alice"; `by` stays in the held call.
        let reason = if agent {
            format!("was asked by an agent: it waits for {who}")
        } else {
            format!("needs an approval from {who}")
        };
        GateDecision::Hold(Hold {
            reason,
            by,
            node,
            expires_at_ms,
            flow: flow.name.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use serde_json::json;
    use stroma_actions::{AccessError, Audience, AuthzTarget, Explanation, SystemClock};
    use stroma_graph::{Actor, UserId};

    use super::*;
    use crate::flow::Flows;
    use crate::rules::{Rule, Rules};

    #[derive(Debug)]
    struct AliceOwns;

    #[async_trait]
    impl Access for AliceOwns {
        async fn visible(
            &self,
            _u: &UserId,
            nodes: &[NodeKey],
        ) -> Result<BTreeSet<NodeKey>, AccessError> {
            Ok(nodes.iter().cloned().collect())
        }
        async fn audience(&self, _n: &NodeKey) -> Result<Audience, AccessError> {
            Ok(Audience {
                members: ["@alice:acme.example", "@bob:acme.example"]
                    .into_iter()
                    .map(|u| UserId::parse(u).unwrap())
                    .collect(),
                moderators: BTreeSet::new(),
                invited: None,
            })
        }
        async fn explain(
            &self,
            u: &UserId,
            _p: &str,
            _n: &NodeKey,
        ) -> Result<Explanation, AccessError> {
            Ok(Explanation {
                allowed: u.localpart() == "alice",
                reason: String::new(),
                path: Vec::new(),
            })
        }
    }

    fn gate() -> ApprovalGate {
        let mut rules = Rules::new();
        rules.insert(
            "space.archive",
            Rule {
                by: By::parse("manage"),
                when: When::Always,
                flow: None,
                params: BTreeMap::new(),
                on: None,
            },
        );
        rules.insert(
            "github.*",
            Rule {
                by: By::parse("self"),
                when: When::Agent,
                flow: None,
                params: BTreeMap::from([("expire_after".to_owned(), "1h".to_owned())]),
                on: None,
            },
        );
        let policy = Policy::new(rules, Flows::with_default(), BTreeMap::new()).unwrap();
        ApprovalGate::new(Arc::new(policy), Arc::new(AliceOwns), Arc::new(SystemClock))
    }

    fn req(action: &str, actor: Actor) -> GateRequest {
        GateRequest {
            call_id: "c".into(),
            actor,
            action: action.into(),
            input: json!({}),
            targets: vec![AuthzTarget {
                role: "node".into(),
                permission: "manage".into(),
                node: Some(NodeKey::parse("k3x9a2").unwrap()),
                kind: None,
            }],
        }
    }

    fn who(s: &str) -> UserId {
        UserId::parse(s).unwrap()
    }

    #[tokio::test]
    async fn holders_pass_others_wait_agents_always_wait() {
        let g = gate();
        let alice = Actor::person(who("@alice:acme.example"));
        let bob = Actor::person(who("@bob:acme.example"));
        assert_eq!(
            g.check(&req("space.archive", alice.clone())).await,
            GateDecision::Allow
        );
        assert_eq!(
            g.check(&req("space.rename", bob.clone())).await,
            GateDecision::Allow
        );
        let GateDecision::Hold(h) = g.check(&req("space.archive", bob.clone())).await else {
            panic!()
        };
        assert_eq!(h.by, Approver::Permission("manage".into()));
        assert!(
            h.reason.contains("@alice:acme.example") && !h.reason.contains("@bob"),
            "{}",
            h.reason
        );
        assert_eq!(h.flow, "stroma/default/approval");
        let in_7_days = SystemClock.now_ms() + 7 * 86_400_000;
        assert!((h.expires_at_ms - in_7_days).abs() < 60_000);
        // An agent acting for Alice waits all the same.
        let agent = Actor::agent(who("@alice:acme.example"));
        assert!(matches!(
            g.check(&req("space.archive", agent.clone())).await,
            GateDecision::Hold(_)
        ));
        // when: agent, by: self: a person runs at once, an agent waits for its person.
        assert_eq!(
            g.check(&req("github.createIssue", bob)).await,
            GateDecision::Allow
        );
        let GateDecision::Hold(h) = g.check(&req("github.createIssue", agent)).await else {
            panic!()
        };
        assert_eq!(h.by, Approver::User(who("@alice:acme.example")));
        let in_1_hour = SystemClock.now_ms() + 3_600_000;
        assert!((h.expires_at_ms - in_1_hour).abs() < 60_000);
    }
}
