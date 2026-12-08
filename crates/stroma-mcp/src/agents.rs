// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which accounts are agents.
//!
//! An agent has its own Matrix account:
//! - an account of Stroma's agent namespace, `@<user_prefix>agent_*` on
//!   Stroma's server (inside the application service's exclusive namespace:
//!   nobody else can hold such an ID);
//! - an ordinary account (any homeserver) that declared itself an agent
//!   (`agent.register`, from its own session);
//! - the configuration's `[agents] users`: the list of stroma-06 (D35), kept as
//!   a fallback and logged as such at start-up.

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use stroma_actions::Agents;
use stroma_graph::UserId;

use crate::store::McpStore;

#[derive(Debug, Clone)]
pub struct AgentDirectory {
    /// Localpart prefix of Stroma's agent namespace (`stroma_agent_`).
    prefix: String,
    /// Stroma's server name: the namespace holds only there.
    server_name: String,
    fallback: Arc<BTreeSet<UserId>>,
    store: Arc<dyn McpStore>,
}

impl AgentDirectory {
    /// `user_prefix`: the application service's namespace prefix (`stroma_`).
    pub fn new(
        user_prefix: &str,
        server_name: &str,
        fallback: BTreeSet<UserId>,
        store: Arc<dyn McpStore>,
    ) -> Self {
        Self {
            prefix: format!("{user_prefix}agent_"),
            server_name: server_name.to_owned(),
            fallback: Arc::new(fallback),
            store,
        }
    }

    /// An account of Stroma's agent namespace.
    pub fn in_namespace(&self, user: &UserId) -> bool {
        user.server_name() == self.server_name
            && user
                .localpart()
                .strip_prefix(&self.prefix)
                .is_some_and(|rest| !rest.is_empty())
    }

    pub fn namespace_prefix(&self) -> &str {
        &self.prefix
    }
}

#[async_trait]
impl Agents for AgentDirectory {
    async fn is_agent(&self, user: &UserId) -> bool {
        if self.in_namespace(user) || self.fallback.contains(user) {
            return true;
        }
        match self.store.registered_agent(user).await {
            Ok(b) => b,
            Err(e) => {
                tracing::error!(%user, error = %e, "cannot read the agents table");
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemMcpStore;

    #[tokio::test]
    async fn namespace_fallback_and_registered() {
        let store = Arc::new(MemMcpStore::new());
        let eve = UserId::parse("@eve:acme.example").unwrap();
        let d = AgentDirectory::new(
            "stroma_",
            "acme.example",
            [eve.clone()].into(),
            store.clone(),
        );
        let u = |s: &str| UserId::parse(s).unwrap();
        assert!(d.is_agent(&u("@stroma_agent_claude:acme.example")).await);
        // The namespace holds on Stroma's server only; never the bare prefix.
        assert!(!d.is_agent(&u("@stroma_agent_claude:other.example")).await);
        assert!(!d.is_agent(&u("@stroma_agent_:acme.example")).await);
        assert!(!d.is_agent(&u("@stroma_device:acme.example")).await);
        assert!(d.is_agent(&eve).await);
        let bot = u("@bot:other.example");
        assert!(!d.is_agent(&bot).await);
        let entry = stroma_actions::journal::entry(
            "c",
            "agent.register",
            &stroma_graph::Actor::person(bot.clone()),
            &serde_json::json!({}),
            0,
        );
        store.register_agent(&bot, 0, &entry).await.unwrap();
        assert!(d.is_agent(&bot).await);
    }
}
