// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the connector asks of the rest of Stroma besides the ports of stroma-actions.

use std::fmt;

use async_trait::async_trait;
use stroma_graph::ports::store::StoreError;
use stroma_graph::{NodeKey, UserId};

#[async_trait]
pub trait GraphQueries: Send + Sync + fmt::Debug {
    /// Nodes where the person holds one of these roles, and the nodes below them (candidates: the
    /// Authorizer decides for each).
    async fn nodes_with_role(
        &self,
        user: &UserId,
        roles: &[String],
    ) -> Result<Vec<NodeKey>, StoreError>;
    /// Nodes of a kind the person owns herself (her own space).
    async fn owned_of_kind(&self, user: &UserId, kind: &str) -> Result<Vec<NodeKey>, StoreError>;
    /// Does the person own a node of that kind, archived ones included?
    async fn ever_owned_of_kind(&self, user: &UserId, kind: &str) -> Result<bool, StoreError> {
        Ok(!self.owned_of_kind(user, kind).await?.is_empty())
    }
    /// The node's own visibility (`private`, `internal`, `public`), when set.
    async fn visibility(&self, node: &NodeKey) -> Result<Option<String>, StoreError>;
}

/// No queries (tests): nothing found.
#[derive(Debug, Clone, Default)]
pub struct NoQueries;

#[async_trait]
impl GraphQueries for NoQueries {
    async fn nodes_with_role(
        &self,
        _user: &UserId,
        _roles: &[String],
    ) -> Result<Vec<NodeKey>, StoreError> {
        Ok(Vec::new())
    }
    async fn owned_of_kind(&self, _user: &UserId, _kind: &str) -> Result<Vec<NodeKey>, StoreError> {
        Ok(Vec::new())
    }
    async fn visibility(&self, _node: &NodeKey) -> Result<Option<String>, StoreError> {
        Ok(None)
    }
}
