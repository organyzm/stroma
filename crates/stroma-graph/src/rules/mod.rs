// SPDX-License-Identifier: AGPL-3.0-or-later
//! Rules of the graph, checked by the built-in actions under the root lock:
//! no cycle ([`cycles`]), kinds allowed under their parents ([`kinds`]),
//! nothing written in an archived subtree ([`archive`]).

pub mod archive;
pub mod cycles;
pub mod kinds;

use crate::ids::NodeKey;
use crate::node::KindName;

/// A rule an action would break. [`RuleViolation::code`] is stable.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RuleViolation {
    #[error("{child} cannot go under {parent}: it is the node itself or one of its descendants")]
    Cycle { parent: NodeKey, child: NodeKey },
    #[error("unknown kind {0}")]
    UnknownKind(KindName),
    #[error("kind {child} is not allowed under kind {parent}")]
    KindNotAllowed { parent: KindName, child: KindName },
    #[error("kind {0} cannot be at the top level")]
    NotRootKind(KindName),
    #[error("{0} is archived")]
    Archived(NodeKey),
    #[error("{0} is inside an archived space: restore that one first")]
    AncestorArchived(NodeKey),
    #[error("{parent} is already a parent of {child}")]
    AlreadyParent { parent: NodeKey, child: NodeKey },
    #[error("{parent} is not a parent of {child}")]
    NotAParent { parent: NodeKey, child: NodeKey },
    #[error("{0} would have no parent left: move it instead")]
    LastParent(NodeKey),
    #[error("{0} has several parents: say which one it leaves (from)")]
    AmbiguousSource(NodeKey),
    #[error("kind {0} never gets a room")]
    NotHydratable(KindName),
    #[error("room {0} is already the room of a space")]
    RoomTaken(String),
    #[error("a space of kind {kind} cannot be {what}")]
    KindFixed { kind: KindName, what: &'static str },
    #[error("{parent} already has a space of kind {kind}: there is one only")]
    UniqueKind { kind: KindName, parent: NodeKey },
    #[error(
        "{node} was transferred to another server (transfer {transfer}): it stays read-only here"
    )]
    Transferred { node: NodeKey, transfer: String },
}

impl RuleViolation {
    /// Stable machine-readable code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Cycle { .. } => "cycle",
            Self::UnknownKind(_) => "unknown_kind",
            Self::KindNotAllowed { .. } => "kind_not_allowed",
            Self::NotRootKind(_) => "not_root_kind",
            Self::Archived(_) => "archived",
            Self::AncestorArchived(_) => "ancestor_archived",
            Self::AlreadyParent { .. } => "already_parent",
            Self::NotAParent { .. } => "not_a_parent",
            Self::LastParent(_) => "last_parent",
            Self::AmbiguousSource(_) => "ambiguous_source",
            Self::NotHydratable(_) => "not_hydratable",
            Self::RoomTaken(_) => "room_taken",
            Self::KindFixed { .. } => "kind_fixed",
            Self::UniqueKind { .. } => "unique_kind",
            Self::Transferred { .. } => "transferred",
        }
    }
}
