// SPDX-License-Identifier: AGPL-3.0-or-later
//! Hydration: a node that asked for a room (kind `hydrate: always`, or
//! `space.hydrate` / "Open") gets one.
//!
//! The room is a room v12 created by @stroma, so @stroma is its creator
//! (unlimited power, never listed in `users`) and people are at 0: only
//! @stroma writes structure (power levels of spike stroma-00). It is a space
//! or a plain room as the kind says, invite-only (D16), and encrypted when
//! the kind says so (designed for, not tested). Moderators of the nearest
//! spaces stay moderators; the creator of a root becomes its moderator. Once
//! created, the room is attached to the node (`node.room_attached`), and the
//! projection links it and invites its members when that change comes back.
//!
//! If the daemon stops between the creation of the room and its attachment,
//! the room stays orphaned and a new one is created on replay (window of one
//! HTTP answer; reported by reconciliation as an unknown room of @stroma).

use std::collections::BTreeMap;

use serde_json::{Value, json};
use stroma_graph::{Actor, Hydration, NodeKey, RoomOrigin, RoomType};

use crate::events::{
    MODERATOR, NodeState, TREE_WIDGET_ID, WIDGET_LAYOUT_TYPE, WIDGET_TYPE, kinds_type, node_type,
    power_levels, users_of, widget_content, widget_layout,
};
use crate::{MatrixCtx, SyncError, now_ms, topology};

/// Creates and attaches the room of `key` if it still asks for one.
pub async fn hydrate(
    ctx: &MatrixCtx,
    key: &NodeKey,
    requester: Option<&Actor>,
) -> Result<(), SyncError> {
    let kinds = ctx.kinds.kind_set();
    let mut tx = ctx.store.begin().await?;
    let Some(node) = tx.node(key).await? else {
        tx.rollback().await?;
        return Ok(());
    };
    if node.hydration != Hydration::Requested {
        tx.rollback().await?;
        return Ok(());
    }
    let Some(def) = kinds.get(&node.kind).cloned() else {
        tx.rollback().await?;
        return Ok(());
    };
    let archived = node.archived || tx.has_archived_ancestor(key).await?;
    let mut parent_ids = Vec::new();
    for p in &node.parents {
        if let Some(pn) = tx.node(p).await? {
            parent_ids.push(pn.id().to_string());
        }
    }
    let nearest = topology::nearest_rooms(tx.as_mut(), &kinds, key, true).await?;
    tx.rollback().await?;

    let me = ctx.matrix.me().to_string();
    let mut users: BTreeMap<String, i64> = BTreeMap::new();
    for a in &nearest {
        let Some(room) = a.hydration.room_id() else {
            continue;
        };
        if let Some(pl) = ctx
            .matrix
            .state_event(room, "m.room.power_levels", "")
            .await?
        {
            for (u, l) in users_of(&pl) {
                if u != me && l > 0 {
                    let e = users.entry(u).or_insert(l);
                    *e = (*e).max(l);
                }
            }
        }
    }
    if nearest.is_empty()
        && let Some(actor) = requester
        && actor.user.as_str() != me
    {
        users.insert(actor.user.to_string(), MODERATOR);
    }

    let mut initial = vec![
        json!({ "type": node_type(), "state_key": "",
                "content": NodeState::of(&node, parent_ids, archived).to_value() }),
        json!({ "type": "m.room.join_rules", "state_key": "", "content": { "join_rule": "invite" } }),
        json!({ "type": "m.room.history_visibility", "state_key": "", "content": { "history_visibility": "shared" } }),
        json!({ "type": "m.room.guest_access", "state_key": "", "content": { "guest_access": "forbidden" } }),
    ];
    if def.encrypted() {
        initial.push(json!({ "type": "m.room.encryption", "state_key": "",
                             "content": { "algorithm": "m.megolm.v1.aes-sha2" } }));
    }
    if node.parents.is_empty() {
        initial.push(json!({ "type": kinds_type(), "state_key": "",
                             "content": serde_json::to_value(kinds.as_ref()).unwrap_or(Value::Null) }));
    }
    if let Some(url) = &ctx.public_url {
        initial.push(json!({ "type": WIDGET_TYPE, "state_key": TREE_WIDGET_ID,
                             "content": widget_content(url, key.as_str(), ctx.matrix.me()) }));
        initial.push(
            json!({ "type": WIDGET_LAYOUT_TYPE, "state_key": "", "content": widget_layout() }),
        );
    }
    let mut body = json!({
        "room_version": "12",
        "preset": "private_chat",
        "visibility": "private",
        "name": node.name,
        "power_level_content_override": power_levels(&users, archived),
        "initial_state": initial,
    });
    if def.room == RoomType::Space {
        body["creation_content"] = json!({ "type": "m.space" });
    }
    let room_id = ctx.matrix.create_room(&body).await?;
    tracing::info!(node = %node.id(), room_id = %room_id, "room created");
    let mut tx = ctx.store.begin().await?;
    stroma_graph::actions::attach_room(tx.as_mut(), key, room_id, RoomOrigin::Created, now_ms())
        .await?;
    tx.commit().await?;
    Ok(())
}
