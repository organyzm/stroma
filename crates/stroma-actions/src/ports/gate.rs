// SPDX-License-Identifier: AGPL-3.0-or-later
//! Gate: once authorized, may the call run now?
//!
//! `Allow` runs it; `Deny` refuses it; `Hold` keeps it suspended (journaled
//! as `held`, with its input) until something decides. v0: [`OpenGate`]
//! always allows. stroma-approval (06) answers Hold for actions that need a
//! human approval; a flow orchestrates the approval, it never makes the
//! decision itself.

use std::fmt;

use async_trait::async_trait;
use serde_json::Value;
use stroma_graph::Actor;

use super::authorizer::AuthzTarget;

#[derive(Debug, Clone, PartialEq)]
pub struct GateRequest {
    pub call_id: String,
    pub actor: Actor,
    pub action: String,
    pub input: Value,
    pub targets: Vec<AuthzTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateDecision {
    Allow,
    Deny { reason: String },
    Hold { reason: String },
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
