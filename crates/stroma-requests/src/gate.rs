// SPDX-License-Identifier: AGPL-3.0-or-later
//! The device requirement, as a Gate: once the model allowed a call, an
//! action listed in the model's `device:` runs only for an actor checked from
//! a device (an encrypted request, rule R3), never for one the homeserver
//! alone vouches for. It wraps the Gate it is given (the approval Gate of
//! stroma-approval): authorization is untouched.
//!
//! With [`DeviceGate::confirm_with`] (stroma-08: widgets and API clients),
//! such a call from a person is not refused but **held until the person
//! confirms it from their own verified device** (their encrypted command room):
//! the device proof comes later, before anything runs. Never for an agent,
//! never for the actions whose executor needs the proof itself
//! ([`NEVER_CONFIRMED`]), and never when the call would also wait for
//! someone's approval (one wait at a time: send it from a device instead).

use std::sync::Arc;

use async_trait::async_trait;
use stroma_actions::{Clock, Gate, GateDecision, GateRequest, Hold};
use stroma_graph::ports::held::Approver;

/// Device-only actions that are never held for a later confirmation: a
/// decision comes from a device, always; a vouch checks the voucher's device.
pub const NEVER_CONFIRMED: [&str; 2] = ["approval.decide", "member.vouch"];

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
}

impl DeviceGate {
    /// `patterns`: action names or `prefix.*` (the model's `device:` list).
    pub fn new(inner: Arc<dyn Gate>, patterns: Vec<String>) -> Self {
        Self {
            inner,
            patterns,
            confirm: None,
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
        if self.needs_device(&request.action) && !request.actor.is_device_checked() {
            let refuse = GateDecision::Deny {
                reason: format!(
                    "{} only runs from a checked device: send it in your encrypted command room with Stroma (!secure)",
                    request.action
                ),
            };
            let Some(c) = &self.confirm else {
                return refuse;
            };
            if request.actor.is_agent() || NEVER_CONFIRMED.contains(&request.action.as_str()) {
                return refuse;
            }
            return match self.inner.check(request).await {
                GateDecision::Allow => GateDecision::Hold(Hold {
                    reason: format!(
                        "{} needs your own device: confirm it in your encrypted command room with Stroma (reply approve)",
                        request.action
                    ),
                    by: Approver::User(request.actor.user.clone()),
                    node: None,
                    expires_at_ms: c.clock.now_ms() + c.ttl_ms,
                    flow: c.flow.clone(),
                }),
                GateDecision::Deny { reason } => GateDecision::Deny { reason },
                GateDecision::Hold(_) => refuse,
            };
        }
        self.inner.check(request).await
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
        let eve = Actor::agent(UserId::parse("@eve:acme.example").unwrap());
        assert!(matches!(
            g.check(&req("role.grant", eve)).await,
            GateDecision::Deny { .. }
        ));
        // One wait at a time: when the call would also wait for an approval, refused.
        let g = DeviceGate::new(Arc::new(HoldAll), vec!["role.*".into()]).confirm_with(confirm());
        assert!(matches!(
            g.check(&req("role.grant", bob)).await,
            GateDecision::Deny { .. }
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
