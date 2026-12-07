// SPDX-License-Identifier: AGPL-3.0-or-later
//! Who is in the rooms @stroma created. **Disposable v0 rule** (replaced by
//! roles in stroma-authz, 04):
//!
//! - a room's members are the joined members of the nearest spaces above it
//!   (rooms are invite-only, D16: @stroma invites them);
//! - the room of a root starts with its creator (a moderator, level 50);
//! - someone who joins a space is invited to the first rooms below it;
//! - someone who leaves a space (or is removed) is removed from the first
//!   rooms below it, unless another space above keeps them there; removals
//!   cascade down as @stroma's own removals come back.
//!
//! Invitations happen when a room is created or moved and when someone joins a
//! space; reconciliation never invites (someone who left stays out). Adopted
//! rooms keep their own members: their administrators decide.

use std::collections::BTreeSet;

use stroma_graph::{Node, NodeKey, RoomId, RoomOrigin, UserId};

use crate::events::users_of;
use crate::transport::client::StateEvent;
use crate::{MatrixCtx, SyncError, topology};

fn membership_of<'s>(state: &'s [StateEvent], user: &str) -> Option<&'s str> {
    state
        .iter()
        .find(|e| e.event_type == "m.room.member" && e.state_key == user)
        .and_then(|e| e.content.get("membership"))
        .and_then(|m| m.as_str())
}

/// Joined members of a room's state, @stroma excluded.
pub fn joined(state: &[StateEvent], me: &str) -> BTreeSet<String> {
    state
        .iter()
        .filter(|e| e.event_type == "m.room.member" && e.state_key != me)
        .filter(|e| e.content.get("membership").and_then(|m| m.as_str()) == Some("join"))
        .map(|e| e.state_key.clone())
        .collect()
}

/// Invites who should be in `room` and is not (nor banned).
pub async fn invite_missing(
    ctx: &MatrixCtx,
    room: &RoomId,
    state: &[StateEvent],
    nearest: &[Node],
) -> Result<(), SyncError> {
    let me = ctx.matrix.me().to_string();
    let mut desired: BTreeSet<String> = BTreeSet::new();
    for n in nearest {
        if let Some(r) = n.hydration.room_id() {
            desired.extend(joined(&ctx.matrix.room_state(r).await?, &me));
        }
    }
    if nearest.is_empty() {
        let pl = state
            .iter()
            .find(|e| e.event_type == "m.room.power_levels" && e.state_key.is_empty())
            .map(|e| e.content.clone())
            .unwrap_or_default();
        desired.extend(
            users_of(&pl)
                .into_iter()
                .filter(|(u, l)| *l > 0 && *u != me)
                .map(|(u, _)| u),
        );
    }
    for u in desired {
        if matches!(membership_of(state, &u), Some("join" | "invite" | "ban")) {
            continue;
        }
        let Ok(user) = UserId::parse(&u) else {
            continue;
        };
        match ctx.matrix.invite(room, &user).await {
            Ok(()) => tracing::info!(room = %room, user = %user, "invited"),
            Err(e) if e.is_transient() => return Err(e.into()),
            Err(e) => tracing::warn!(room = %room, user = %user, error = %e, "invite failed"),
        }
    }
    Ok(())
}

/// Someone's membership changed in the room of `node`: invite them to, or
/// remove them from, the first rooms below.
pub async fn on_change(
    ctx: &MatrixCtx,
    node: &NodeKey,
    user: &UserId,
    membership: &str,
) -> Result<usize, SyncError> {
    let kinds = ctx.kinds.kind_set();
    let me = ctx.matrix.me().to_string();
    let mut tx = ctx.store.begin().await?;
    let below = topology::top_hydrated(tx.as_mut(), &kinds, node, false).await?;
    let mut plan = Vec::new();
    for b in below {
        let stroma_graph::Hydration::Ready { room_id, origin } = b.hydration.clone() else {
            continue;
        };
        if origin != RoomOrigin::Created {
            continue;
        }
        let nearest = topology::nearest_rooms(tx.as_mut(), &kinds, &b.key, true).await?;
        plan.push((room_id, nearest));
    }
    tx.rollback().await?;
    let mut done = 0;
    for (room, nearest) in plan {
        let state = ctx.matrix.room_state(&room).await?;
        let current = membership_of(&state, user.as_str());
        if membership == "join" {
            if !matches!(current, Some("join" | "invite" | "ban")) {
                ctx.matrix.invite(&room, user).await?;
                done += 1;
            }
            continue;
        }
        if !matches!(current, Some("join" | "invite")) {
            continue;
        }
        let mut kept = false;
        for n in &nearest {
            if let Some(r) = n.hydration.room_id()
                && n.key != *node
                && joined(&ctx.matrix.room_state(r).await?, &me).contains(user.as_str())
            {
                kept = true;
            }
        }
        if !kept {
            ctx.matrix.kick(&room, user, "left the space above").await?;
            done += 1;
        }
    }
    Ok(done)
}
