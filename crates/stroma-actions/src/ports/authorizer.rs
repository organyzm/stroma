// SPDX-License-Identifier: AGPL-3.0-or-later
//! Authorizer: may this actor run this action on these nodes?
//!
//! v0 implementation: Matrix power levels (stroma-matrix `pl_authorizer.rs`,
//! disposable); then the model of stroma-authz (04). An implementation that
//! cannot decide (store or network failure) refuses.

use std::fmt;

use async_trait::async_trait;
use serde::Serialize;
use stroma_graph::{Actor, KindName, NodeKey};

/// A node named by the call, with its role and the permission asked on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuthzTarget {
    /// e.g. `node`, `parent`, `from`, `to`.
    pub role: String,
    /// e.g. `manage`, `contribute`, `view`.
    pub permission: String,
    /// `None` when the field is absent or null (e.g. a space created at the top level).
    pub node: Option<NodeKey>,
    pub kind: Option<KindName>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AuthzRequest {
    pub actor: Actor,
    pub action: String,
    pub targets: Vec<AuthzTarget>,
    /// The input as validated by the schema, for rules on fields that are
    /// not nodes (e.g. the room of `space.adopt`).
    pub input: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthzDecision {
    Permit,
    /// The actor may only *propose* the call (a model's `approvals.<a>.ask`,
    /// an entry of `joins:` in mode `request`): it never runs on the actor's
    /// authority; it waits for someone who holds `by` on its node (the Gate's
    /// Hold, else the pipeline's own) and runs with the authority of who
    /// approves it.
    Propose {
        reason: String,
        by: String,
        /// The target (its role in the call) `by` is held on, when it is not
        /// the call's node (a model's `approvals.<a>.on`): a **joint** call,
        /// whose approver's authority covers that target only; the proposer's
        /// own rights still decide the others.
        on: Option<String>,
    },
    Refuse {
        reason: String,
    },
}

#[async_trait]
pub trait Authorizer: Send + Sync + fmt::Debug {
    async fn authorize(&self, request: &AuthzRequest) -> AuthzDecision;

    /// Whether the actor may ask this action on these nodes at all (the
    /// permissions the model asks on each of them: held, or enough to propose
    /// it), whatever the other fields of an actual call will say: what a list
    /// of the actions one may ask somewhere shows. By default: not refused.
    async fn may_offer(&self, request: &AuthzRequest) -> bool {
        !matches!(self.authorize(request).await, AuthzDecision::Refuse { .. })
    }
}

/// Permits everything. For tests and local development only: never wired
/// by the daemon in production.
#[derive(Debug, Clone, Copy, Default)]
pub struct PermitAll;

#[async_trait]
impl Authorizer for PermitAll {
    async fn authorize(&self, _request: &AuthzRequest) -> AuthzDecision {
        AuthzDecision::Permit
    }
}
