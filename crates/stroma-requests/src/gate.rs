// SPDX-License-Identifier: AGPL-3.0-or-later
//! The device requirement, as a Gate: once the model allowed a call, an
//! action listed in the model's `device:` runs only for an actor checked from
//! a device (an encrypted request, rule R3), never for one the homeserver
//! alone vouches for. It wraps the Gate it is given (`OpenGate` today, the
//! approval Gate of stroma-approval later): authorization is untouched.

use std::sync::Arc;

use async_trait::async_trait;
use stroma_actions::{Gate, GateDecision, GateRequest};

/// Denies device-only actions to server-trusted callers, then asks `inner`.
#[derive(Debug, Clone)]
pub struct DeviceGate {
    inner: Arc<dyn Gate>,
    patterns: Vec<String>,
}

impl DeviceGate {
    /// `patterns`: action names or `prefix.*` (the model's `device:` list).
    pub fn new(inner: Arc<dyn Gate>, patterns: Vec<String>) -> Self {
        Self { inner, patterns }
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
        if self.needs_device(&request.action) && !request.actor.is_device_checked() {
            return GateDecision::Deny {
                reason: format!(
                    "{} only runs from a checked device: send it in your encrypted command room with Stroma (!secure)",
                    request.action
                ),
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
}
