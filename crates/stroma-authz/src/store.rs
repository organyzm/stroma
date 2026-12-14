// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where roles and visibility live (Postgres in the daemon, memory in tests),
//! with their change log and the mirror of the tuples written to OpenFGA.
//!
//! A write ([`AuthzStore::write`]) is one transaction: the lock of the roots
//! above the node (as graph writes take it), the invariant "every root keeps
//! an owner", the row, one entry in the log and the journal entry of the call.

pub mod mem;
pub mod pg;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use stroma_graph::ports::store::{JournalEntry, StoreError};
use stroma_graph::{KindName, NodeKey, UserId};

use crate::model::Visibility;
use crate::tuple::Tuple;

/// A role given to a person on a node.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Grant {
    pub node: NodeKey,
    pub user: UserId,
    pub role: String,
}

/// A change of roles or visibility, as logged (`authz_log`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AuthzChange {
    #[serde(rename = "role.granted")]
    RoleGranted {
        node: NodeKey,
        user: UserId,
        role: String,
        previous: Option<String>,
        #[serde(default)]
        by: Option<UserId>,
        #[serde(default)]
        call_id: Option<String>,
    },
    #[serde(rename = "role.revoked")]
    RoleRevoked {
        node: NodeKey,
        user: UserId,
        previous: String,
        #[serde(default)]
        by: Option<UserId>,
        #[serde(default)]
        call_id: Option<String>,
    },
    #[serde(rename = "visibility.set")]
    VisibilitySet {
        node: NodeKey,
        visibility: Visibility,
        previous: Option<Visibility>,
        #[serde(default)]
        by: Option<UserId>,
        #[serde(default)]
        call_id: Option<String>,
    },
}

impl AuthzChange {
    pub fn node(&self) -> &NodeKey {
        match self {
            Self::RoleGranted { node, .. }
            | Self::RoleRevoked { node, .. }
            | Self::VisibilitySet { node, .. } => node,
        }
    }

    /// The person whose role changed.
    pub fn user(&self) -> Option<&UserId> {
        match self {
            Self::RoleGranted { user, .. } | Self::RoleRevoked { user, .. } => Some(user),
            Self::VisibilitySet { .. } => None,
        }
    }
}

/// A write of roles or visibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Write {
    /// Gives (or replaces) the role of `user` on `node`.
    Grant {
        node: NodeKey,
        user: UserId,
        role: String,
    },
    /// Removes the role of `user` on `node`.
    Revoke { node: NodeKey, user: UserId },
    SetVisibility {
        node: NodeKey,
        visibility: Visibility,
    },
}

impl Write {
    pub fn node(&self) -> &NodeKey {
        match self {
            Self::Grant { node, .. }
            | Self::Revoke { node, .. }
            | Self::SetVisibility { node, .. } => node,
        }
    }
}

/// Who writes, for the log.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WriteCtx {
    /// The kinds of `inherit: false` (barriers), whose nodes keep an owner like
    /// roots; filled by the store from [`AuthzStore::set_barrier_kinds`] when empty.
    pub barrier_kinds: BTreeSet<KindName>,
    /// A removal from a space and below it (`member.remove`): a barrier below
    /// may lose its last owner (it stays, nobody's, until `stroma owner`).
    pub orphan_barrier: bool,
    pub by: Option<UserId>,
    pub call_id: Option<String>,
    /// Written in the same transaction (status done), when the write is an action call.
    pub journal: Option<JournalEntry>,
    /// Skip the write when the person already holds a role on the node
    /// (imports and root owners: never lower a role).
    pub only_if_none: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthzError {
    /// Decision 4: the last owner of a root (or of a barrier, `inherit: false`) cannot be removed.
    #[error(
        "{user} is the last owner of {node}: every root (and every barrier, inherit: false) keeps an owner (give the role to someone else first)"
    )]
    LastOwner { node: String, user: String },
    #[error("not found: {0}")]
    NotFound(String),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("{0}")]
    Other(String),
}

impl AuthzError {
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Store(StoreError::Retry(_) | StoreError::Backend(_))
        )
    }
}

#[async_trait]
pub trait AuthzStore: Send + Sync + fmt::Debug {
    /// The roles given on these nodes.
    async fn grants_on(&self, nodes: &[NodeKey]) -> Result<Vec<Grant>, AuthzError>;
    /// The roles of one person.
    async fn grants_of(&self, user: &UserId) -> Result<Vec<Grant>, AuthzError>;
    /// Every visibility set on a node (few: most nodes inherit).
    async fn visibilities(&self) -> Result<BTreeMap<NodeKey, Visibility>, AuthzError>;
    /// Applies one write (see the module); `None` when nothing changed.
    async fn write(&self, w: &Write, ctx: &WriteCtx) -> Result<Option<AuthzChange>, AuthzError>;

    /// Log entries after the reader's cursor (registered at 0 if unknown).
    async fn log_poll(
        &self,
        reader: &str,
        limit: u32,
    ) -> Result<Vec<(i64, AuthzChange)>, AuthzError>;
    async fn log_ack(&self, reader: &str, seq: i64) -> Result<(), AuthzError>;

    /// The mirror of OpenFGA: tuples of these objects (every tuple when `None`).
    async fn mirror(&self, objects: Option<&[String]>) -> Result<BTreeSet<Tuple>, AuthzError>;
    async fn mirror_apply(&self, add: &[Tuple], remove: &[Tuple]) -> Result<(), AuthzError>;
    /// Replaces the whole mirror (after a full rebuild).
    async fn mirror_replace(&self, all: &BTreeSet<Tuple>) -> Result<(), AuthzError>;

    /// The kinds whose nodes are barriers (`inherit: false`): they keep an owner like roots.
    fn set_barrier_kinds(&self, _kinds: BTreeSet<KindName>) {}

    async fn meta_get(&self, key: &str) -> Result<Option<serde_json::Value>, AuthzError>;
    async fn meta_set(&self, key: &str, value: &serde_json::Value) -> Result<(), AuthzError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_format_is_stable() {
        let c = AuthzChange::RoleGranted {
            node: NodeKey::parse("k3x9a2").unwrap(),
            user: UserId::parse("@bob:acme.example").unwrap(),
            role: "member".into(),
            previous: None,
            by: Some(UserId::parse("@alice:acme.example").unwrap()),
            call_id: Some("c1".into()),
        };
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"type": "role.granted", "node": "k3x9a2", "user": "@bob:acme.example",
                "role": "member", "previous": null, "by": "@alice:acme.example", "call_id": "c1"})
        );
        assert_eq!(serde_json::from_value::<AuthzChange>(v).unwrap(), c);
    }
}
