// SPDX-License-Identifier: AGPL-3.0-or-later
//! The device requirement, as a Gate: once the model allowed a call, an
//! action listed in the model's `device:` runs only for an actor checked from
//! a device (an encrypted request, rule R3), never for one the homeserver
//! alone vouches for. It wraps the Gate it is given (the approval Gate of
//! stroma-approval): authorization is untouched.
//!
//! With [`DeviceGate::confirm_with`] (stroma-08: widgets and API clients),
//! such a call from a person is not refused but **held until the person
//! confirms it from their own verified device** (their command center):
//! the device proof comes later, before anything runs. Never for an agent
//! calling for itself, never for the actions whose executor needs the proof
//! itself ([`NEVER_CONFIRMED`]), and never when the call would also wait for
//! someone's approval (one wait at a time: send it from a device instead).
//! An agent acting for a person (`Actor::agent_for`: a delegation, or its
//! presence in a space) asks it for her like a session would: held until she
//! confirms it from her own device; when the model makes it wait anyway (its
//! approvals: the person herself, or who holds a permission there), that wait
//! alone, decided from a verified device (`approval.decide`); an agent never
//! decides it.

use std::sync::Arc;

use async_trait::async_trait;
use stroma_actions::{Clock, Gate, GateDecision, GateRequest, Hold};
use stroma_graph::ports::held::{Approver, Level};

/// Device-only actions that are never held for a later confirmation: a
/// decision comes from a device, always; a vouch checks the voucher's device.
pub const NEVER_CONFIRMED: [&str; 2] = ["approval.decide", "member.vouch"];

/// What lifts the device requirement without weakening it (oz-confirmations), asked by the daemon:
/// a decision on a call that waits at the level `server` (the model's `confirm: server`: the
/// person's session is enough), and the node's own agent let into a person's own space of the kinds
/// the deployment names (`[approval] agent_enters`: the agreement that made the space is enough).
#[async_trait]
pub trait DeviceRelief: Send + Sync + std::fmt::Debug {
    /// The held call `call_id` is pending at the level `server`.
    async fn server_decision(&self, call_id: &str) -> bool;
    /// The call lets the node's own agent in, with its role, on a space of one of those kinds.
    async fn own_agent_in(&self, request: &GateRequest) -> bool;
}

/// How a device-only call from a session is confirmed later.
#[derive(Debug, Clone)]
pub struct Confirm {
    /// The flow that asks the person (stroma-approval's default flow).
    pub flow: String,
    /// How long the confirmation may take.
    pub ttl_ms: i64,
    pub clock: Arc<dyn Clock>,
}

/// Denies (or holds for confirmation) device-only actions of server-trusted
/// callers, then asks `inner`.
#[derive(Debug, Clone)]
pub struct DeviceGate {
    inner: Arc<dyn Gate>,
    patterns: Vec<String>,
    confirm: Option<Confirm>,
    relief: Option<Arc<dyn DeviceRelief>>,
}

impl DeviceGate {
    /// `patterns`: action names or `prefix.*` (the model's `device:` list).
    pub fn new(inner: Arc<dyn Gate>, patterns: Vec<String>) -> Self {
        Self {
            inner,
            patterns,
            confirm: None,
            relief: None,
        }
    }

    /// See [`DeviceRelief`].
    pub fn with_relief(mut self, relief: Arc<dyn DeviceRelief>) -> Self {
        self.relief = Some(relief);
        self
    }

    /// A wait of a device-only action is always decided from a device (rule R3): whatever the
    /// model's `confirm`, never the level `server`.
    fn on_device(&self, action: &str, d: GateDecision) -> GateDecision {
        match d {
            GateDecision::Hold(h) if self.needs_device(action) => GateDecision::Hold(Hold {
                level: Level::Device,
                ..h
            }),
            other => other,
        }
    }

    /// Holds device-only calls of people for their own confirmation instead of
    /// refusing them.
    pub fn confirm_with(mut self, confirm: Confirm) -> Self {
        self.confirm = Some(confirm);
        self
    }

    pub fn needs_device(&self, action: &str) -> bool {
        self.patterns.iter().any(|p| match p.strip_suffix(".*") {
            Some(prefix) => action
                .strip_prefix(prefix)
                .is_some_and(|r| r.starts_with('.')),
            None => p == action,
        })
    }
}

#[async_trait]
impl Gate for DeviceGate {
    async fn check(&self, request: &GateRequest) -> GateDecision {
        // A proof carried by a capability's bounded token (D123) never stands for the device itself.
        if request.actor.proof.is_carried() && NEVER_CONFIRMED.contains(&request.action.as_str()) {
            return GateDecision::Deny {
                reason: format!(
                    "{} comes from your own device itself, never through a capability's call",
                    request.action
                ),
            };
        }
        if self.needs_device(&request.action)
            && !request.actor.is_device_checked()
            && let Some(relief) = &self.relief
            && !request.actor.is_agent()
        {
            // A decision on a call of level server: the session is enough (the core checks it again).
            if request.action == "approval.decide"
                && let Some(call) = request.input.get("call").and_then(|v| v.as_str())
                && relief.server_decision(call).await
            {
                return self.inner.check(request).await;
            }
            if relief.own_agent_in(request).await {
                return self.on_device(&request.action, self.inner.check(request).await);
            }
        }
        if self.needs_device(&request.action) && !request.actor.is_device_checked() {
            let refuse = GateDecision::Deny {
                reason: format!(
                    "{} only runs from a checked device: send it from your command center with Stroma",
                    request.action
                ),
            };
            let Some(c) = &self.confirm else {
                return refuse;
            };
            if NEVER_CONFIRMED.contains(&request.action.as_str())
                || (request.actor.is_agent() && request.actor.agent.is_none())
            {
                return refuse;
            }
            let person = request.actor.user.clone();
            if let Some(agent) = request.actor.agent.clone() {
                let reason = format!(
                    "asked by the agent {agent} for you; needs your own device: confirm it in Impulse (answer its poll, or reply approve)"
                );
                return match self.inner.check(request).await {
                    GateDecision::Allow => GateDecision::Hold(Hold {
                        reason,
                        by: Approver::User(person),
                        node: None,
                        expires_at_ms: c.clock.now_ms() + c.ttl_ms,
                        flow: c.flow.clone(),
                        level: Level::Device,
                    }),
                    // The model's own wait (the person, or who holds a permission there): that one wait;
                    // its decision comes from a verified device (approval.decide), never from the agent.
                    GateDecision::Hold(h) => GateDecision::Hold(Hold {
                        reason: format!(
                            "{}; asked by the agent {agent}, decided from a device",
                            h.reason
                        ),
                        level: Level::Device,
                        ..h
                    }),
                    GateDecision::Deny { reason } => GateDecision::Deny { reason },
                };
            }
            return match self.inner.check(request).await {
                GateDecision::Allow => GateDecision::Hold(Hold {
                    reason: "needs your own device: confirm it in Impulse (answer its poll, or reply approve)".to_owned(),
                    by: Approver::User(request.actor.user.clone()),
                    node: None,
                    expires_at_ms: c.clock.now_ms() + c.ttl_ms,
                    flow: c.flow.clone(),
                    level: Level::Device,
                }),
                GateDecision::Deny { reason } => GateDecision::Deny { reason },
                GateDecision::Hold(_) => refuse,
            };
        }
        self.on_device(&request.action, self.inner.check(request).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use stroma_actions::OpenGate;
    use stroma_graph::{Actor, IdentityTrust, UserId};

    fn req(action: &str, actor: Actor) -> GateRequest {
        GateRequest {
            call_id: "c".into(),
            actor,
            action: action.into(),
            input: json!({}),
            targets: vec![],
        }
    }

    #[tokio::test]
    async fn device_actions_need_a_checked_device() {
        let g = DeviceGate::new(
            Arc::new(OpenGate),
            vec!["member.vouch".into(), "role.*".into()],
        );
        let alice = Actor::person(UserId::parse("@alice:acme.example").unwrap());
        let checked = alice.clone().from_device("DEV", IdentityTrust::Verified);
        assert!(matches!(
            g.check(&req("member.vouch", alice.clone())).await,
            GateDecision::Deny { .. }
        ));
        assert!(matches!(
            g.check(&req("role.grant", alice.clone())).await,
            GateDecision::Deny { .. }
        ));
        assert_eq!(
            g.check(&req("member.vouch", checked.clone())).await,
            GateDecision::Allow
        );
        assert_eq!(
            g.check(&req("role.grant", checked)).await,
            GateDecision::Allow
        );
        // Other actions: as before (the server's word is enough).
        assert_eq!(
            g.check(&req("space.create", alice.clone())).await,
            GateDecision::Allow
        );
        assert_eq!(g.check(&req("roles.x", alice)).await, GateDecision::Allow);
    }

    #[derive(Debug)]
    struct Fixed(i64);

    impl Clock for Fixed {
        fn now_ms(&self) -> i64 {
            self.0
        }
    }

    #[derive(Debug)]
    struct HoldAll;

    #[async_trait]
    impl Gate for HoldAll {
        async fn check(&self, _r: &GateRequest) -> GateDecision {
            GateDecision::Hold(Hold {
                reason: "approval".into(),
                by: Approver::Permission("manage".into()),
                node: None,
                expires_at_ms: 1,
                flow: "f".into(),
                level: Level::Server,
            })
        }
    }

    /// The model's wait for the person herself (by: self, when: agent).
    #[derive(Debug)]
    struct HoldSelf;

    #[async_trait]
    impl Gate for HoldSelf {
        async fn check(&self, r: &GateRequest) -> GateDecision {
            GateDecision::Hold(Hold {
                reason: "an agent waits for its person".into(),
                by: Approver::User(r.actor.user.clone()),
                node: None,
                expires_at_ms: 1,
                flow: "f".into(),
                level: Level::Device,
            })
        }
    }

    fn confirm() -> Confirm {
        Confirm {
            flow: "stroma/default/approval".into(),
            ttl_ms: 3_600_000,
            clock: Arc::new(Fixed(1_000)),
        }
    }

    #[tokio::test]
    async fn a_session_confirms_later_from_its_own_device() {
        let g = DeviceGate::new(
            Arc::new(OpenGate),
            vec![
                "member.vouch".into(),
                "approval.decide".into(),
                "role.*".into(),
            ],
        )
        .confirm_with(confirm());
        let bob = Actor::person(UserId::parse("@bob:acme.example").unwrap());
        match g.check(&req("role.grant", bob.clone())).await {
            GateDecision::Hold(h) => {
                assert_eq!(h.by, Approver::User(bob.user.clone()), "only Bob confirms");
                assert_eq!(h.expires_at_ms, 3_601_000);
                assert_eq!(h.flow, "stroma/default/approval");
                assert!(h.reason.contains("your own device"));
            }
            other => panic!("held for confirmation, got {other:?}"),
        }
        // From a checked device: runs at once.
        let checked = bob.clone().from_device("DEV", IdentityTrust::Verified);
        assert_eq!(
            g.check(&req("role.grant", checked)).await,
            GateDecision::Allow
        );
        // Never: a decision, a vouch, an agent.
        for a in NEVER_CONFIRMED {
            assert!(
                matches!(
                    g.check(&req(a, bob.clone())).await,
                    GateDecision::Deny { .. }
                ),
                "{a}"
            );
        }
        let eve = UserId::parse("@eve:acme.example").unwrap();
        assert!(matches!(
            g.check(&req("role.grant", Actor::agent(eve.clone()))).await,
            GateDecision::Deny { .. }
        ));
        // An agent acting for Bob: held for Bob's own device, never for the agent.
        let for_bob = Actor::agent_for(bob.user.clone(), eve);
        match g.check(&req("role.grant", for_bob.clone())).await {
            GateDecision::Hold(h) => {
                assert_eq!(h.by, Approver::User(bob.user.clone()));
                assert!(h.reason.contains("@eve:acme.example"), "{}", h.reason);
            }
            other => panic!("held for Bob, got {other:?}"),
        }
        for a in NEVER_CONFIRMED {
            assert!(
                matches!(
                    g.check(&req(a, for_bob.clone())).await,
                    GateDecision::Deny { .. }
                ),
                "{a}"
            );
        }
        // The model's own wait for Bob (by: self, when: agent) is that same wait; a wait for who holds a
        // permission (an agent's call always waits where a rule applies) too, decided from a device.
        let g2 = DeviceGate::new(Arc::new(HoldSelf), vec!["role.*".into()]).confirm_with(confirm());
        match g2.check(&req("role.grant", for_bob.clone())).await {
            GateDecision::Hold(h) => assert_eq!(h.by, Approver::User(bob.user.clone())),
            other => panic!("held for Bob, got {other:?}"),
        }
        let g3 = DeviceGate::new(Arc::new(HoldAll), vec!["role.*".into()]).confirm_with(confirm());
        match g3.check(&req("role.grant", for_bob.clone())).await {
            GateDecision::Hold(h) => assert_eq!(h.by, Approver::Permission("manage".into())),
            other => panic!("held for the approvers, got {other:?}"),
        }
        // One wait at a time: when the call would also wait for an approval, refused.
        let g = DeviceGate::new(Arc::new(HoldAll), vec!["role.*".into()]).confirm_with(confirm());
        assert!(matches!(
            g.check(&req("role.grant", bob)).await,
            GateDecision::Deny { .. }
        ));
    }

    #[derive(Debug)]
    struct Relief;

    #[async_trait]
    impl DeviceRelief for Relief {
        async fn server_decision(&self, call_id: &str) -> bool {
            call_id == "server-call"
        }
        async fn own_agent_in(&self, r: &GateRequest) -> bool {
            r.input.get("user").and_then(|v| v.as_str()) == Some("@glia:acme.example")
        }
    }

    fn with_input(action: &str, actor: Actor, input: serde_json::Value) -> GateRequest {
        GateRequest {
            input,
            ..req(action, actor)
        }
    }

    #[tokio::test]
    async fn the_level_server_and_the_own_agent_need_no_device_and_nothing_else_moves() {
        let g = DeviceGate::new(
            Arc::new(OpenGate),
            vec!["approval.decide".into(), "role.*".into()],
        )
        .confirm_with(confirm())
        .with_relief(Arc::new(Relief));
        let bob = Actor::person(UserId::parse("@bob:acme.example").unwrap());
        // A decision from the session on a call of level server: on to the core (which checks again).
        assert_eq!(
            g.check(&with_input(
                "approval.decide",
                bob.clone(),
                json!({"call": "server-call", "decision": "approve"})
            ))
            .await,
            GateDecision::Allow
        );
        // On a call of level device: refused, as before.
        assert!(matches!(
            g.check(&with_input(
                "approval.decide",
                bob.clone(),
                json!({"call": "device-call", "decision": "approve"})
            ))
            .await,
            GateDecision::Deny { .. }
        ));
        // Through a capability's token, or by an agent: never.
        let carried = bob
            .clone()
            .from_device("DEV", IdentityTrust::Verified)
            .for_bounded_token("cap");
        assert!(matches!(
            g.check(&with_input(
                "approval.decide",
                carried,
                json!({"call": "server-call", "decision": "approve"})
            ))
            .await,
            GateDecision::Deny { .. }
        ));
        let eve = UserId::parse("@eve:acme.example").unwrap();
        let for_bob = Actor::agent_for(bob.user.clone(), eve);
        assert!(matches!(
            g.check(&with_input(
                "approval.decide",
                for_bob.clone(),
                json!({"call": "server-call", "decision": "approve"})
            ))
            .await,
            GateDecision::Deny { .. }
        ));
        // The node's own agent let into her own space: at once; anyone else: her device, as before.
        assert_eq!(
            g.check(&with_input(
                "role.grant",
                bob.clone(),
                json!({"user": "@glia:acme.example", "role": "agent"})
            ))
            .await,
            GateDecision::Allow
        );
        assert!(matches!(
            g.check(&with_input(
                "role.grant",
                bob.clone(),
                json!({"user": "@carla:acme.example", "role": "member"})
            ))
            .await,
            GateDecision::Hold(Hold {
                level: Level::Device,
                ..
            })
        ));
        // A device action the model would let a session decide stays at the device level.
        let g = DeviceGate::new(Arc::new(HoldAll), vec!["role.*".into()]);
        let checked = bob.from_device("DEV", IdentityTrust::Verified);
        assert!(matches!(
            g.check(&req("role.grant", checked)).await,
            GateDecision::Hold(Hold {
                level: Level::Device,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn a_proof_carried_by_a_capability_call_counts_for_the_device_list_only() {
        let bob = Actor::person(UserId::parse("@bob:acme.example").unwrap());
        let carried = bob
            .clone()
            .from_device("DEV", IdentityTrust::Verified)
            .for_bounded_token("cap-call");
        let g = DeviceGate::new(
            Arc::new(OpenGate),
            vec![
                "member.vouch".into(),
                "approval.decide".into(),
                "role.*".into(),
            ],
        )
        .confirm_with(confirm());
        // The sub-call of a capability the person sent from her device: runs at once.
        assert_eq!(
            g.check(&req("role.grant", carried.clone())).await,
            GateDecision::Allow
        );
        // A decision or a vouch needs the device itself: refused, never held.
        for a in NEVER_CONFIRMED {
            assert!(
                matches!(
                    g.check(&req(a, carried.clone())).await,
                    GateDecision::Deny { .. }
                ),
                "{a}"
            );
        }
        // One wait at a time no more: carried, a proposal waits for its approval (no elevation).
        let g = DeviceGate::new(Arc::new(HoldAll), vec!["role.*".into()]).confirm_with(confirm());
        assert!(matches!(
            g.check(&req("role.grant", carried)).await,
            GateDecision::Hold(_)
        ));
        // From the session (nothing carried): held for her own device, as before.
        let g = DeviceGate::new(Arc::new(OpenGate), vec!["role.*".into()]).confirm_with(confirm());
        assert!(matches!(
            g.check(&req("role.grant", bob.for_bounded_token("cap-call")))
                .await,
            GateDecision::Hold(_)
        ));
    }
}
