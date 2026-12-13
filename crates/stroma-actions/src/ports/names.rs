// SPDX-License-Identifier: AGPL-3.0-or-later
//! Names: how Stroma tells a space or a person in a message (stroma-18).
//!
//! Messages say "Dupont Bakery moved under Clients" and "Tom asks…", never a
//! key or a call's ID (those stay in the event's metadata). The daemon answers
//! with the graph for spaces and the person's display name on their homeserver
//! (stroma-matrix's `MatrixNames`); without it, the identifiers themselves.

use std::fmt;

use async_trait::async_trait;
use stroma_graph::UserId;

#[async_trait]
pub trait Names: Send + Sync + fmt::Debug {
    /// The name of the space `reference` (`slug~key` or the key); `None` when unknown.
    async fn space(&self, reference: &str) -> Option<String>;
    /// The display name of `user`; `None` when they have none.
    async fn person(&self, user: &UserId) -> Option<String>;
}

/// No names: messages fall back to the identifiers.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoNames;

#[async_trait]
impl Names for NoNames {
    async fn space(&self, _reference: &str) -> Option<String> {
        None
    }
    async fn person(&self, _user: &UserId) -> Option<String> {
        None
    }
}

/// How a message names a person: their display name, else their Matrix ID.
pub async fn person_name(names: &dyn Names, user: &UserId) -> String {
    match names.person(user).await {
        Some(n) if !n.trim().is_empty() => n,
        _ => user.to_string(),
    }
}
