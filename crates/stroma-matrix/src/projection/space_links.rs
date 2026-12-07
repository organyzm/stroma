// SPDX-License-Identifier: AGPL-3.0-or-later
//! `m.space.child` and `m.space.parent`: how Element shows the tree.
//!
//! A room is linked to the nearest space above it on each path (several
//! parents: several spaces); nodes without a room are skipped. A move
//! rewrites the links of the moved rooms only: their room IDs never change.
//!
//! In a room created by @stroma only @stroma writes links, so any other link
//! is removed. In an adopted room the links of its administrators are left in
//! place: a child they add is read by reconciliation as "add a parent"
//! (`SyncReport::foreign_children`), a parent they claim is ignored (never
//! trusted without an `m.space.child` written by @stroma, spike stroma-00).

use serde_json::{Value, json};
use stroma_graph::{Node, RoomId};

use super::{Writer, find};
use crate::SyncError;
use crate::events::{is_live_link, link_content};
use crate::state::Outcome;
use crate::transport::client::StateEvent;

/// Brings the links of `room` in line: parents up to `nearest`, children
/// down to `children` (the first rooms below it).
pub(crate) async fn sync(
    w: &mut Writer<'_>,
    room: &RoomId,
    created: bool,
    me: &str,
    state: &[StateEvent],
    nearest: &[Node],
    children: &[Node],
) -> Result<(), SyncError> {
    let via = w.ctx.matrix.via().to_owned();
    let desired: Vec<RoomId> = nearest
        .iter()
        .filter_map(|n| n.hydration.room_id().cloned())
        .collect();

    // Up: m.space.parent here, m.space.child in each parent space.
    for (i, parent) in desired.iter().enumerate() {
        let want = link_content(&via, Some(i == 0));
        let have = find(state, "m.space.parent", parent.as_str()).map(|e| &e.content);
        if have != Some(&want) {
            w.put(
                room,
                "space_parent",
                format!("parent {parent}"),
                "m.space.parent",
                parent.as_str(),
                &want,
            )
            .await?;
        }
        let child = w
            .ctx
            .matrix
            .state_event(parent, "m.space.child", room.as_str())
            .await?;
        if !child.as_ref().is_some_and(is_live_link) {
            w.put(
                parent,
                "space_child",
                format!("child {room}"),
                "m.space.child",
                room.as_str(),
                &link_content(&via, None),
            )
            .await?;
        }
    }
    // Parents it should not have any more (a move, a parent removed).
    for e in state
        .iter()
        .filter(|e| e.event_type == "m.space.parent" && is_live_link(&e.content))
    {
        let Ok(old) = RoomId::parse(&e.state_key) else {
            continue;
        };
        if desired.contains(&old) {
            continue;
        }
        if created || e.sender == me {
            w.put(
                room,
                "space_parent",
                format!("former parent {old}"),
                "m.space.parent",
                old.as_str(),
                &json!({}),
            )
            .await?;
            let child = w
                .ctx
                .matrix
                .state_event(&old, "m.space.child", room.as_str())
                .await
                .unwrap_or(None);
            if child.as_ref().is_some_and(is_live_link) {
                w.put(
                    &old,
                    "space_child",
                    format!("former child {room}"),
                    "m.space.child",
                    room.as_str(),
                    &json!({}),
                )
                .await?;
            }
        } else {
            w.note(
                room,
                "space_parent_foreign",
                format!(
                    "parent {old} set by {} is not in the tree: ignored",
                    e.sender
                ),
                Outcome::Reported,
            );
        }
    }
    // Down: children it should not show.
    let want_children: Vec<&RoomId> = children
        .iter()
        .filter_map(|n| n.hydration.room_id())
        .collect();
    for e in state
        .iter()
        .filter(|e| e.event_type == "m.space.child" && is_live_link(&e.content))
    {
        let Ok(child) = RoomId::parse(&e.state_key) else {
            continue;
        };
        if want_children.contains(&&child) {
            continue;
        }
        if created || e.sender == me {
            w.put(
                room,
                "space_child",
                format!("child {child} not below in the tree"),
                "m.space.child",
                child.as_str(),
                &Value::Object(Default::default()),
            )
            .await?;
        } else {
            w.report.foreign_children.push((child, e.sender.clone()));
        }
    }
    Ok(())
}
