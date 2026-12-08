// SPDX-License-Identifier: AGPL-3.0-or-later
//! Who is in the rooms @stroma created: the people with a role on the node
//! or above it, as the model says ([`Access::audience`](stroma_actions::Access),
//! stroma-authz). Rooms stay `invite` (D16): @stroma invites them and gives
//! level 50 to those who moderate (owners).
//!
//! - A new or moved room: its audience is invited (for a kind of
//!   `members: here`, only those with a role on the node itself; the others
//!   enter on demand, `space.join`), moderators set ([`invite_missing`]). Reconciliation never invites: someone who left a
//!   room is not brought back.
//! - Roles given or removed: stroma-authz (`rooms.rs`) invites and removes
//!   the people concerned.
//! - Correction after the fact of what power levels cannot block
//!   ([`on_change`]): a moderator may invite anyone (`invite` 50, D23); a
//!   person without a role who is invited to, or joins, a room @stroma created
//!   is removed, with the reason. Leaving a room changes no role (anyone can
//!   leave; the model keeps "every root has an owner").
//!
//! Adopted rooms keep their own members: their administrators decide.

use std::collections::BTreeMap;

use serde_json::Value;
use stroma_graph::{NodeKey, RoomId, RoomOrigin, UserId};

use crate::events::{MODERATOR, users_of};
use crate::transport::client::StateEvent;
use crate::{MatrixCtx, SyncError};

fn membership_of<'s>(state: &'s [StateEvent], user: &str) -> Option<&'s str> {
    state
        .iter()
        .find(|e| e.event_type == "m.room.member" && e.state_key == user)
        .and_then(|e| e.content.get("membership"))
        .and_then(|m| m.as_str())
}

/// Joined members of a room's state, @stroma excluded.
pub fn joined(state: &[StateEvent], me: &str) -> std::collections::BTreeSet<String> {
    state
        .iter()
        .filter(|e| e.event_type == "m.room.member" && e.state_key != me)
        .filter(|e| e.content.get("membership").and_then(|m| m.as_str()) == Some("join"))
        .map(|e| e.state_key.clone())
        .collect()
}

/// The power-level users of a room as the model wants them: the moderators
/// at 50 (@stroma, the creator, is never listed).
pub async fn moderators(
    ctx: &MatrixCtx,
    node: &NodeKey,
) -> Result<BTreeMap<String, i64>, SyncError> {
    let audience = ctx
        .access
        .audience(node)
        .await
        .map_err(|e| SyncError::Other(e.to_string()))?;
    Ok(audience
        .moderators
        .iter()
        .map(|u| (u.to_string(), MODERATOR))
        .collect())
}

/// Invites who should be in the room of `node` and is not (nor banned), and
/// sets the moderators' level.
pub async fn invite_missing(
    ctx: &MatrixCtx,
    node: &NodeKey,
    room: &RoomId,
    state: &[StateEvent],
) -> Result<(), SyncError> {
    let me = ctx.matrix.me().to_string();
    let audience = ctx
        .access
        .audience(node)
        .await
        .map_err(|e| SyncError::Other(e.to_string()))?;
    for user in audience.to_invite() {
        if user.as_str() == me
            || matches!(
                membership_of(state, user.as_str()),
                Some("join" | "invite" | "ban")
            )
        {
            continue;
        }
        match ctx.matrix.invite(room, user).await {
            Ok(()) => tracing::info!(room = %room, user = %user, "invited"),
            Err(e) if e.is_transient() => return Err(e.into()),
            Err(e) => tracing::warn!(room = %room, user = %user, error = %e, "invite failed"),
        }
    }
    // Read again: the caller may just have corrected the power levels.
    if let Some(pl) = ctx
        .matrix
        .state_event(room, "m.room.power_levels", "")
        .await?
    {
        let mut have = users_of(&pl);
        have.remove(&me);
        let want: BTreeMap<String, i64> = audience
            .moderators
            .iter()
            .map(|u| (u.to_string(), MODERATOR))
            .collect();
        if have != want {
            let mut content = pl.clone();
            content["users"] = serde_json::to_value(&want).unwrap_or(Value::Null);
            match ctx
                .matrix
                .put_state(room, "m.room.power_levels", "", &content)
                .await
            {
                Ok(()) => tracing::info!(room = %room, moderators = want.len(), "moderators set"),
                Err(e) if e.is_transient() => return Err(e.into()),
                Err(e) => tracing::warn!(room = %room, error = %e, "moderators not set"),
            }
        }
    }
    Ok(())
}

/// Someone's membership changed in the room of `node` (not by @stroma):
/// an invitation or a join of a person without a role is undone.
pub async fn on_change(
    ctx: &MatrixCtx,
    node: &NodeKey,
    origin: RoomOrigin,
    room: &RoomId,
    user: &UserId,
    membership: &str,
) -> Result<&'static str, SyncError> {
    if origin != RoomOrigin::Created || !matches!(membership, "join" | "invite") {
        return Ok("membership: no role change (leaving keeps roles)");
    }
    let audience = ctx
        .access
        .audience(node)
        .await
        .map_err(|e| SyncError::Other(e.to_string()))?;
    if audience.members.contains(user) {
        return Ok("membership: has a role");
    }
    let name = {
        let mut tx = ctx.store.begin().await?;
        let n = tx.node(node).await?;
        tx.rollback().await?;
        n.map(|n| n.name).unwrap_or_default()
    };
    ctx.matrix
        .kick(
            room,
            user,
            &format!("no role on {name}: ask an owner for one (!grant)"),
        )
        .await?;
    tracing::info!(room = %room, user = %user, "removed: no role (correction after the fact)");
    Ok("membership: removed, no role")
}
