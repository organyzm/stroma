// SPDX-License-Identifier: AGPL-3.0-or-later
//! Power levels as Matrix computes them, read from a room's state (adoption
//! needs level 50 in the room; the one-time import of v0 levels as roles).

use serde_json::Value;
use stroma_graph::{RoomId, UserId};

use crate::transport::client::{MatrixApi, MatrixError};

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
