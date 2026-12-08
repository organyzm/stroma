// SPDX-License-Identifier: AGPL-3.0-or-later
//! A node of the graph (a "space"): stable key, slug, name, kind, ordered
//! parents (the first is its carrier), own archive flag and room state.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ids::{IdError, NodeId, NodeKey, Slug};

/// Longest display name, in characters.
pub const NAME_MAX_CHARS: usize = 255;

/// Name of a kind: `[a-z][a-z0-9_-]{0,63}`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct KindName(String);

impl KindName {
    pub fn parse(s: &str) -> Result<Self, IdError> {
        let mut bytes = s.bytes();
        let ok = s.len() <= 64
            && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
            && bytes
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if ok {
            Ok(Self(s.to_owned()))
        } else {
            Err(IdError::Kind(s.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for KindName {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, IdError> {
        Self::parse(&s)
    }
}

impl From<KindName> for String {
    fn from(k: KindName) -> String {
        k.0
    }
}

impl fmt::Display for KindName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A Matrix room ID. Room v12 IDs carry no server name, so none is required.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RoomId(String);

impl RoomId {
    pub fn parse(s: &str) -> Result<Self, IdError> {
        let ok = s.len() >= 2
            && s.len() <= 255
            && s.starts_with('!')
            && !s.chars().any(|c| c.is_whitespace() || c.is_control());
        if ok {
            Ok(Self(s.to_owned()))
        } else {
            Err(IdError::RoomId(s.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for RoomId {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, IdError> {
        Self::parse(&s)
    }
}

impl From<RoomId> for String {
    fn from(r: RoomId) -> String {
        r.0
    }
}

impl fmt::Display for RoomId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// How a node's room came to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomOrigin {
    /// Created by @stroma (room v12): structure locked by power levels.
    Created,
    /// An existing room @stroma was invited into: structure shared with its admins.
    Adopted,
}

impl RoomOrigin {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Adopted => "adopted",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "created" => Some(Self::Created),
            "adopted" => Some(Self::Adopted),
            _ => None,
        }
    }
}

/// Whether a node has a Matrix room.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Hydration {
    /// No room, none asked for.
    #[default]
    Dormant,
    /// A room was asked for (kind `hydrate: always`, or `space.hydrate`); the
    /// projection creates it and attaches it.
    Requested,
    /// The node has its room.
    Ready { room_id: RoomId, origin: RoomOrigin },
}

impl Hydration {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Dormant => "dormant",
            Self::Requested => "requested",
            Self::Ready { .. } => "ready",
        }
    }

    pub fn room_id(&self) -> Option<&RoomId> {
        match self {
            Self::Ready { room_id, .. } => Some(room_id),
            _ => None,
        }
    }
}

/// A node of the graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub key: NodeKey,
    pub slug: Slug,
    pub name: String,
    pub kind: KindName,
    /// Ordered: the first parent is the node's carrier. Empty for a root.
    pub parents: Vec<NodeKey>,
    /// Archived by itself. A node is *effectively* archived when it or any
    /// ancestor is archived.
    pub archived: bool,
    pub hydration: Hydration,
    /// Incremented by the store on every update.
    pub version: i64,
    /// What the space is about (`space.describe`): the topic of its room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl Node {
    pub fn id(&self) -> NodeId {
        NodeId::new(self.slug.clone(), self.key.clone())
    }

    pub fn carrier(&self) -> Option<&NodeKey> {
        self.parents.first()
    }

    pub fn is_root(&self) -> bool {
        self.parents.is_empty()
    }
}

/// Checks and normalises a display name (trimmed, 1 to [`NAME_MAX_CHARS`]
/// characters, no control characters).
pub fn validate_name(name: &str) -> Result<String, IdError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(IdError::Name("empty".into()));
    }
    if name.chars().count() > NAME_MAX_CHARS {
        return Err(IdError::Name(format!(
            "longer than {NAME_MAX_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(IdError::Name("control character".into()));
    }
    Ok(name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_names() {
        assert!(KindName::parse("deliverable").is_ok());
        assert!(KindName::parse("sub_task-2").is_ok());
        for bad in ["", "Task", "2task", "ta sk", "*"] {
            assert!(KindName::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn room_ids_without_server_part_are_valid() {
        assert!(RoomId::parse("!abcDEF123").is_ok());
        assert!(RoomId::parse("!abc:other.example").is_ok());
        assert!(RoomId::parse("#alias:x").is_err());
    }

    #[test]
    fn hydration_serde() {
        let h = Hydration::Ready {
            room_id: RoomId::parse("!r").unwrap(),
            origin: RoomOrigin::Adopted,
        };
        let v = serde_json::to_value(&h).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"state":"ready","room_id":"!r","origin":"adopted"})
        );
        assert_eq!(
            serde_json::to_value(Hydration::Dormant).unwrap(),
            serde_json::json!({"state":"dormant"})
        );
    }

    #[test]
    fn names() {
        assert_eq!(validate_name("  Dupont  ").unwrap(), "Dupont");
        assert!(validate_name("   ").is_err());
        assert!(validate_name("a\nb").is_err());
        assert!(validate_name(&"é".repeat(255)).is_ok());
        assert!(validate_name(&"é".repeat(256)).is_err());
    }
}
