// SPDX-License-Identifier: AGPL-3.0-or-later
//! Hydration: a node that asked for a room (kind `hydrate: always`, or
//! `space.hydrate` / "Open") gets one.
//!
//! The room is a room v12 created by @stroma, so @stroma is its creator
//! (unlimited power, never listed in `users`) and people are at 0: only
//! @stroma writes structure (power levels of spike stroma-00). It is a space
//! or a plain room as the kind says, invite-only (D16), and encrypted when
//! the kind says so (designed for, not tested). Its moderators (level 50) are
//! the people who moderate it in the model (owners, stroma-authz). Once
//! created, the room is attached to the node (`node.room_attached`), and the
//! projection links it and invites its members when that change comes back.
//!
//! The creation and the attachment run in a task of their own, counted in
//! flight: a daemon asked to stop lets them finish ([`settle`], a few
//! seconds) instead of cutting between the two. If the daemon dies anyway
//! between the creation of the room and its attachment, the room stays
//! orphaned and a new one is created on replay (reported by reconciliation as
//! an unknown room of @stroma).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use stroma_graph::{Actor, Hydration, NodeKey, RoomOrigin, RoomType};

use crate::events::{
    NodeState, TREE_WIDGET_ID, WIDGET_LAYOUT_TYPE, WIDGET_TYPE, kinds_type, node_type,
    power_levels, widget_content, widget_layout,
};
use crate::{MatrixCtx, SyncError, now_ms};

/// Rooms being created and attached right now.
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

/// Waits (at most `max`) for the rooms being created to be attached: called
/// by the daemon when it stops, before its tasks are cut.
pub async fn settle(max: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + max;
    while IN_FLIGHT.load(Ordering::SeqCst) > 0 {
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    true
}

struct InFlight;
impl InFlight {
    fn new() -> Self {
        IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
        Self
    }
}
impl Drop for InFlight {
    fn drop(&mut self) {
        IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
    }
}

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
    // A transferred node (stroma.package.v1): its room on the server it came
    // from is the new room's predecessor (clients link the two histories).
    let predecessor = tx.predecessor(key).await?;
    tx.rollback().await?;

    // Moderators from the model (owners); the people are invited once the
    // room is attached (membership.rs).
    let users = super::membership::moderators(ctx, key).await?;
    let _ = requester;

    let mut initial = vec![
        json!({ "type": node_type(), "state_key": "",
                "content": NodeState::of(&node, parent_ids, archived).to_value() }),
        json!({ "type": "m.room.join_rules", "state_key": "", "content": { "join_rule": "invite" } }),
        json!({ "type": "m.room.history_visibility", "state_key": "", "content": { "history_visibility": "shared" } }),
        json!({ "type": "m.room.guest_access", "state_key": "", "content": { "guest_access": "forbidden" } }),
    ];
    if let Some(topic) = &node.description {
        initial.push(
            json!({ "type": "m.room.topic", "state_key": "", "content": { "topic": topic } }),
        );
    }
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
            json!({ "type": WIDGET_LAYOUT_TYPE, "state_key": "", "content": widget_layout(&[]) }),
        );
    }
    let mut body = json!({
        "room_version": "12",
        "preset": "private_chat",
        "visibility": "private",
        "name": node.name,
        "power_level_content_override": power_levels(&users, archived, def.redact_level()),
        "initial_state": initial,
    });
    let mut creation = serde_json::Map::new();
    if def.room == RoomType::Space {
        creation.insert("type".into(), json!("m.space"));
    }
    if let Some(old) = &predecessor {
        creation.insert("predecessor".into(), json!({ "room_id": old.as_str() }));
    }
    if !creation.is_empty() {
        body["creation_content"] = Value::Object(creation);
    }
    // Created and attached by a task of its own: the projection's task may be
    // cut when the daemon stops, this one is let finish (settle).
    let guard = InFlight::new();
    let (ctx, key, id) = (ctx.clone(), key.clone(), node.id().to_string());
    let task = tokio::spawn(async move {
        let _guard = guard;
        let room_id = ctx.matrix.create_room(&body).await?;
        tracing::info!(node = %id, room_id = %room_id, "room created");
        let mut tx = ctx.store.begin().await?;
        stroma_graph::actions::attach_room(
            tx.as_mut(),
            &key,
            room_id,
            RoomOrigin::Created,
            now_ms(),
        )
        .await?;
        tx.commit().await?;
        Ok::<(), SyncError>(())
    });
    match task.await {
        Ok(done) => done,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}
