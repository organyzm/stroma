// SPDX-License-Identifier: AGPL-3.0-or-later
//! Gate: once authorized, may the call run now?
//!
//! `Allow` runs it; `Deny` refuses it; `Hold` suspends it: the core records the
//! call (`held_calls`, journal status `held`) with the condition that releases it (who
//! may decide, until when) and runs it only once that condition is met (see
//! `Pipeline::decide` and `Pipeline::resume`). stroma-approval (06) answers Hold for
//! actions that need a human approval; a flow orchestrates the approval, it
//! never makes the decision itself.
//!
//! A Gate is also asked for previews: `check` must have no side effect.

use std::fmt;

use async_trait::async_trait;
use serde_json::Value;
use stroma_graph::Actor;
use stroma_graph::NodeKey;
use stroma_graph::ports::held::Approver;

use super::authorizer::AuthzTarget;

#[derive(Debug, Clone, PartialEq)]
pub struct GateRequest {
    pub call_id: String,
    pub actor: Actor,
    pub action: String,
    pub input: Value,
    pub targets: Vec<AuthzTarget>,
}

/// The condition that releases a held call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hold {
    /// For people: why it waits, and for whom.
    pub reason: String,
    /// Who may decide.
    pub by: Approver,
    /// The node the decision is about; `None`: the first target naming one.
    pub node: Option<NodeKey>,
    /// No decision is accepted from this instant on (milliseconds since the epoch).
    pub expires_at_ms: i64,
    /// The flow that orchestrates the wait (its name).
    pub flow: String,
    /// What a decision needs (`device`, or `server` where the model says `confirm: server`).
    pub level: stroma_graph::ports::held::Level,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateDecision {
    Allow,
    Deny { reason: String },
    Hold(Hold),
}

#[async_trait]
pub trait Gate: Send + Sync + fmt::Debug {
    async fn check(&self, request: &GateRequest) -> GateDecision;
}

/// v0: always Allow.
#[derive(Debug, Clone, Copy, Default)]
pub struct OpenGate;

#[async_trait]
impl Gate for OpenGate {
    async fn check(&self, _request: &GateRequest) -> GateDecision {
        GateDecision::Allow
    }
}
