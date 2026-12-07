// SPDX-License-Identifier: AGPL-3.0-or-later
//! The v0 Authorizer: Matrix power levels. **Disposable** (replaced by the
//! model of stroma-authz, 04, through `wiring.rs` only).
//!
//! Each node named by a call is checked in its *authority room*: its own room
//! when it has one, else the nearest rooms above it (one per path; any of them
//! is enough).
//!
//! - Create (or adopt, or open) under a node: be a joined member there.
//! - Rename, move, add or remove a parent, archive, restore, change kind:
//!   level >= 50 there, at the source and at the destination (for a move
//!   without `from`, the source is the node's only parent).
//! - Adopt a room: level >= 50 in that room as well (a creator of a room v12
//!   counts as above every level).
//! - Create at the top level: anyone (they become the moderator of the root).
//!
//! It reads power levels from the homeserver at each call: trusted server in
//! v0 ("do not trust the server" comes with signed requests, stroma-05). Any
//! failure to read refuses (fails closed).

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use stroma_actions::{Authorizer, AuthzDecision, AuthzRequest};
use stroma_graph::actions::{
    SPACE_ADD_PARENT, SPACE_ADOPT, SPACE_ARCHIVE, SPACE_MOVE, SPACE_REMOVE_PARENT, SPACE_RENAME,
    SPACE_RESTORE, SPACE_SET_KIND,
};
use stroma_graph::ports::kinds::KindSource;
use stroma_graph::ports::store::GraphStore;
use stroma_graph::{NodeKey, RoomId, UserId};

use crate::events::MODERATOR;
use crate::transport::client::{MatrixApi, MatrixError};
use crate::{SyncError, topology};

/// Actions that reorganise: level >= 50 on every node they name.
pub const MANAGE_ACTIONS: [&str; 7] = [
    SPACE_RENAME,
    SPACE_ADD_PARENT,
    SPACE_REMOVE_PARENT,
    SPACE_MOVE,
    SPACE_ARCHIVE,
    SPACE_RESTORE,
    SPACE_SET_KIND,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Need {
    Member,
    Level(i64),
}

/// Power-level Authorizer.
#[derive(Clone)]
pub struct PlAuthorizer {
    store: Arc<dyn GraphStore>,
    matrix: Arc<dyn MatrixApi>,
    kinds: Arc<dyn KindSource>,
}

impl fmt::Debug for PlAuthorizer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PlAuthorizer")
    }
}

impl PlAuthorizer {
    pub fn new(
        store: Arc<dyn GraphStore>,
        matrix: Arc<dyn MatrixApi>,
        kinds: Arc<dyn KindSource>,
    ) -> Self {
        Self {
            store,
            matrix,
            kinds,
        }
    }

    /// `None`: permitted; `Some(reason)`: refused.
    async fn check(&self, req: &AuthzRequest) -> Result<Option<String>, SyncError> {
        let kinds = self.kinds.kind_set();
        let manage = MANAGE_ACTIONS.contains(&req.action.as_str());
        let need = if manage {
            Need::Level(MODERATOR)
        } else {
            Need::Member
        };
        let mut checks: Vec<(String, NodeKey)> = req
            .targets
            .iter()
            .filter_map(|t| t.node.clone().map(|k| (t.role.clone(), k)))
            .collect();
        let mut tx = self.store.begin().await?;
        if req.action == SPACE_MOVE && !checks.iter().any(|(r, _)| r == "from") {
            let node = checks
                .iter()
                .find(|(r, _)| r == "node")
                .map(|(_, k)| k.clone());
            if let Some(k) = node
                && let Some(n) = tx.node(&k).await?
                && let [only] = n.parents.as_slice()
            {
                checks.push(("from".to_owned(), only.clone()));
            }
        }
        let mut rooms_of = Vec::new();
        for (role, key) in checks {
            let Some(node) = tx.node(&key).await? else {
                continue;
            };
            let rooms: Vec<(String, RoomId)> = match node.hydration.room_id() {
                Some(r) => vec![(node.name.clone(), r.clone())],
                None => topology::nearest_rooms(tx.as_mut(), &kinds, &key, false)
                    .await?
                    .into_iter()
                    .filter_map(|n| Some((n.name.clone(), n.hydration.room_id()?.clone())))
                    .collect(),
            };
            rooms_of.push((role, node.name, rooms));
        }
        tx.rollback().await?;
        let user = &req.actor.user;
        for (role, name, rooms) in rooms_of {
            if rooms.is_empty() {
                return Ok(Some(format!(
                    "{name} has no room above it to check permissions in"
                )));
            }
            let mut best: Option<(i64, String)> = None;
            let mut ok = false;
            for (room_name, room) in &rooms {
                match need {
                    Need::Level(l) => {
                        let level = power_of(self.matrix.as_ref(), room, user).await?;
                        if level >= l {
                            ok = true;
                            break;
                        }
                        if best.as_ref().is_none_or(|(b, _)| level > *b) {
                            best = Some((level, room_name.clone()));
                        }
                    }
                    Need::Member => {
                        if is_member(self.matrix.as_ref(), room, user).await? {
                            ok = true;
                            break;
                        }
                    }
                }
            }
            if !ok {
                return Ok(Some(match (need, best) {
                    (Need::Level(l), Some((level, room))) => format!(
                        "{user} has level {level} in {room}; {} needs {l} ({role}: {name})",
                        req.action
                    ),
                    _ => format!(
                        "{user} is not a member of {} ({role}: {name})",
                        rooms
                            .iter()
                            .map(|(n, _)| n.as_str())
                            .collect::<Vec<_>>()
                            .join(" or ")
                    ),
                }));
            }
        }
        if req.action == SPACE_ADOPT {
            let room = req
                .input
                .get("room")
                .and_then(Value::as_str)
                .and_then(|r| RoomId::parse(r).ok());
            let Some(room) = room else {
                return Ok(Some("no room to adopt".into()));
            };
            let level = power_of(self.matrix.as_ref(), &room, user).await?;
            if level < MODERATOR {
                return Ok(Some(format!(
                    "{user} has level {level} in {room}; adopting it needs {MODERATOR}"
                )));
            }
        }
        Ok(None)
    }
}

#[async_trait]
impl Authorizer for PlAuthorizer {
    async fn authorize(&self, request: &AuthzRequest) -> AuthzDecision {
        match self.check(request).await {
            Ok(None) => AuthzDecision::Permit,
            Ok(Some(reason)) => AuthzDecision::Refuse { reason },
            Err(e) => AuthzDecision::Refuse {
                reason: format!("cannot check permissions: {e}"),
            },
        }
    }
}

/// Whether a room version gives its creators unlimited power (v12 and later,
/// MSC4289).
fn creators_are_unlimited(version: &str) -> bool {
    version.parse::<u32>().is_ok_and(|v| v >= 12)
}

/// The power level of `user` in `room` (`i64::MAX` for a creator of a room v12).
pub async fn power_of(
    matrix: &dyn MatrixApi,
    room: &RoomId,
    user: &UserId,
) -> Result<i64, MatrixError> {
    let state = matrix.room_state(room).await?;
    let create = state
        .iter()
        .find(|e| e.event_type == "m.room.create" && e.state_key.is_empty());
    if let Some(c) = create {
        let version = c
            .content
            .get("room_version")
            .and_then(Value::as_str)
            .unwrap_or("1");
        let extra = c
            .content
            .get("additional_creators")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|u| u.as_str() == Some(user.as_str())));
        if creators_are_unlimited(version) && (c.sender == user.as_str() || extra) {
            return Ok(i64::MAX);
        }
    }
    let pl = state
        .iter()
        .find(|e| e.event_type == "m.room.power_levels" && e.state_key.is_empty());
    Ok(match pl {
        Some(pl) => pl
            .content
            .get("users")
            .and_then(|u| u.get(user.as_str()))
            .and_then(Value::as_i64)
            .or_else(|| pl.content.get("users_default").and_then(Value::as_i64))
            .unwrap_or(0),
        None if create.is_some_and(|c| c.sender == user.as_str()) => 100,
        None => 0,
    })
}

/// Joined member of `room`.
pub async fn is_member(
    matrix: &dyn MatrixApi,
    room: &RoomId,
    user: &UserId,
) -> Result<bool, MatrixError> {
    Ok(matrix
        .state_event(room, "m.room.member", user.as_str())
        .await?
        .and_then(|c| {
            c.get("membership")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .as_deref()
        == Some("join"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v12_creators_are_above_levels() {
        assert!(creators_are_unlimited("12"));
        assert!(creators_are_unlimited("13"));
        assert!(!creators_are_unlimited("11"));
        assert!(!creators_are_unlimited("org.matrix.msc1234"));
    }
}
