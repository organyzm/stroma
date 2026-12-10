// SPDX-License-Identifier: AGPL-3.0-or-later
//! The change format: what every write to the graph publishes in the outbox.
//!
//! Public and versioned ([`CHANGE_FORMAT_VERSION`]): the Matrix projection,
//! the authorization tuples writer (04) and webhooks (07) subscribe to it.
//! Adding a field or an event type is compatible; renaming or removing one
//! needs a new version.

use serde::{Deserialize, Serialize};

use crate::actor::Actor;
use crate::ids::{NodeKey, Slug};
use crate::kinds::RoomType;
use crate::node::{KindName, Node, RoomId, RoomOrigin};

/// Version of the change format.
pub const CHANGE_FORMAT_VERSION: u32 = 1;

/// One change of the graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ChangeEvent {
    #[serde(rename = "node.created")]
    NodeCreated { node: Node },
    #[serde(rename = "node.renamed")]
    NodeRenamed {
        key: NodeKey,
        name: String,
        slug: Slug,
        old_name: String,
        old_slug: Slug,
    },
    /// The description changed (`space.describe`; `None`: removed).
    #[serde(rename = "node.described")]
    NodeDescribed {
        key: NodeKey,
        #[serde(default)]
        description: Option<String>,
    },
    /// A parent was added; `gained`: ancestors the node did not have before
    /// (its descendants gain them too).
    #[serde(rename = "node.parent_added")]
    ParentAdded {
        key: NodeKey,
        parent: NodeKey,
        gained: Vec<NodeKey>,
    },
    #[serde(rename = "node.parent_removed")]
    ParentRemoved {
        key: NodeKey,
        parent: NodeKey,
        lost: Vec<NodeKey>,
    },
    /// One parent replaced by another (`None`: from or to the top level).
    /// `subtree`: number of descendants that moved along.
    #[serde(rename = "node.moved")]
    NodeMoved {
        key: NodeKey,
        from: Option<NodeKey>,
        to: Option<NodeKey>,
        gained: Vec<NodeKey>,
        lost: Vec<NodeKey>,
        subtree: u64,
    },
    /// The node is archived, and with it its descendants (`subtree`); the
    /// projection re-reads effective state for each.
    #[serde(rename = "node.archived")]
    NodeArchived { key: NodeKey, subtree: Vec<NodeKey> },
    #[serde(rename = "node.restored")]
    NodeRestored { key: NodeKey, subtree: Vec<NodeKey> },
    #[serde(rename = "node.kind_changed")]
    KindChanged {
        key: NodeKey,
        from: KindName,
        to: KindName,
    },
    /// The node should get a room of this type.
    #[serde(rename = "node.hydration_requested")]
    HydrationRequested { key: NodeKey, room: RoomType },
    /// The projection attached a room to the node.
    #[serde(rename = "node.room_attached")]
    RoomAttached {
        key: NodeKey,
        room_id: RoomId,
        origin: RoomOrigin,
    },
    /// A capability was enabled or disabled on the node (stroma-capabilities):
    /// it holds there and below, so the rooms of the subtree may gain or lose
    /// its widget.
    #[serde(rename = "node.capability_changed")]
    CapabilityChanged {
        key: NodeKey,
        capability: String,
        instance: String,
        enabled: bool,
    },
}

impl ChangeEvent {
    /// The node this change is about.
    pub fn key(&self) -> &NodeKey {
        match self {
            Self::NodeCreated { node } => &node.key,
            Self::NodeRenamed { key, .. }
            | Self::NodeDescribed { key, .. }
            | Self::ParentAdded { key, .. }
            | Self::ParentRemoved { key, .. }
            | Self::NodeMoved { key, .. }
            | Self::NodeArchived { key, .. }
            | Self::NodeRestored { key, .. }
            | Self::KindChanged { key, .. }
            | Self::HydrationRequested { key, .. }
            | Self::RoomAttached { key, .. }
            | Self::CapabilityChanged { key, .. } => key,
        }
    }

    /// The `type` tag, e.g. `node.moved`.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::NodeCreated { .. } => "node.created",
            Self::NodeRenamed { .. } => "node.renamed",
            Self::NodeDescribed { .. } => "node.described",
            Self::ParentAdded { .. } => "node.parent_added",
            Self::ParentRemoved { .. } => "node.parent_removed",
            Self::NodeMoved { .. } => "node.moved",
            Self::NodeArchived { .. } => "node.archived",
            Self::NodeRestored { .. } => "node.restored",
            Self::KindChanged { .. } => "node.kind_changed",
            Self::HydrationRequested { .. } => "node.hydration_requested",
            Self::RoomAttached { .. } => "node.room_attached",
            Self::CapabilityChanged { .. } => "node.capability_changed",
        }
    }
}

/// A change with its envelope, as stored in the outbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// [`CHANGE_FORMAT_VERSION`].
    pub v: u32,
    /// Unix time in milliseconds.
    pub at_ms: i64,
    /// The action call that made the change (none for projection writes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<Actor>,
    /// Written by an import (`stroma import`): the file's roles are all that holds there, so a kind's creator role is
    /// not given to the operator who ran it (absent: false).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub imported: bool,
    pub event: ChangeEvent,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_format_is_stable() {
        let key = NodeKey::parse("k3x9a2").unwrap();
        let to = NodeKey::parse("p7d2q0").unwrap();
        let c = Change {
            v: CHANGE_FORMAT_VERSION,
            at_ms: 1,
            call_id: Some("c1".into()),
            actor: None,
            imported: false,
            event: ChangeEvent::NodeMoved {
                key: key.clone(),
                from: None,
                to: Some(to),
                gained: vec![],
                lost: vec![],
                subtree: 3,
            },
        };
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "v": 1, "at_ms": 1, "call_id": "c1",
                "event": {"type": "node.moved", "key": "k3x9a2", "from": null, "to": "p7d2q0", "gained": [], "lost": [], "subtree": 3}
            })
        );
        let back: Change = serde_json::from_value(v).unwrap();
        assert_eq!(back, c);
        assert_eq!(back.event.key(), &key);
        assert_eq!(back.event.type_name(), "node.moved");
    }

    #[test]
    fn an_import_says_so() {
        let key = NodeKey::parse("k3x9a2").unwrap();
        let c = Change {
            v: CHANGE_FORMAT_VERSION,
            at_ms: 1,
            call_id: None,
            actor: None,
            imported: true,
            event: ChangeEvent::NodeArchived {
                key,
                subtree: vec![],
            },
        };
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["imported"], serde_json::json!(true));
        let back: Change = serde_json::from_value(v).unwrap();
        assert!(back.imported);
        // changes written before the field: not imported
        let old: Change = serde_json::from_value(serde_json::json!(
            {"v": 1, "at_ms": 1, "event": {"type": "node.archived", "key": "k3x9a2", "subtree": []}}
        ))
        .unwrap();
        assert!(!old.imported);
    }
}
