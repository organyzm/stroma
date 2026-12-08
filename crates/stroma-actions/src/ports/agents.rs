// SPDX-License-Identifier: AGPL-3.0-or-later
//! Agents: which accounts are agents (they never approve, are never asked to,
//! and their calls carry the kind `agent`).
//!
//! The daemon answers with stroma-mcp's directory (accounts of Stroma's
//! namespace `@<prefix>agent_*`, accounts that declared themselves with
//! `agent.register`, and the configuration's `[agents] users`, the fallback of
//! stroma-06). A fixed set answers in tests and when nothing else is wired.

use std::collections::BTreeSet;
use std::fmt;

use async_trait::async_trait;
use stroma_graph::UserId;

#[async_trait]
pub trait Agents: Send + Sync + fmt::Debug {
    /// Whether `user` is an agent account.
    async fn is_agent(&self, user: &UserId) -> bool;
}

/// A fixed list of agent accounts.
#[async_trait]
impl Agents for BTreeSet<UserId> {
    async fn is_agent(&self, user: &UserId) -> bool {
        self.contains(user)
    }
}

/// Nobody is an agent.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoAgents;

#[async_trait]
impl Agents for NoAgents {
    async fn is_agent(&self, _user: &UserId) -> bool {
        false
    }
}
