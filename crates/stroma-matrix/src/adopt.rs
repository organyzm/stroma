// SPDX-License-Identifier: AGPL-3.0-or-later
//! Adoption: an existing room (or space and the rooms below it) where @stroma
//! was invited becomes part of the tree.
//!
//! Each room is adopted by a `space.adopt` call through the write path, as
//! the person who asked (level >= 50 in that room, member of the parent).
//! The kind of the top room is given; below it, each room takes the first
//! kind its parent's kind allows with the same room type (a space or a plain
//! room) and a room at all (`hydrate` not `never`), the parent's own kind
//! first. An adopted room keeps its ID, its members and its power levels:
//! its structure is shared with its administrators, differences are
//! corrected or reported by reconciliation. Upgrading an adopted room to a
//! created one (a replacement room) is an administrator's decision, never
//! automatic, and not part of v0.

use serde::Serialize;
use serde_json::{Value, json};
use stroma_actions::{CallOutcome, CallRequest, Pipeline};
use stroma_graph::actions::SPACE_ADOPT;
use stroma_graph::{Actor, KindName, KindSet, NodeId, NodeRef, RoomId, RoomOrigin, RoomType};

use crate::events::is_live_link;
use crate::transport::client::MatrixApi;
use crate::{MatrixCtx, describe_failure};

/// What an import needs to know of an existing room (oz-stroma-01): who
/// created it, whether it is a space, its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoomFacts {
    pub room: RoomId,
    /// `created` when Stroma's account created it (`m.room.create` sent by
    /// it, or one of the `additional_creators` of a room v12): Stroma then
    /// holds the creator's power and the import takes it as its own
    /// ("adoption as creator", D43); `adopted` otherwise.
    pub origin: RoomOrigin,
    pub creator: String,
    pub space: bool,
    pub name: Option<String>,
}

/// Reads who created `room` (and what it is) as Stroma's account. With
/// `join`, Stroma joins it first (it must have been invited, or be its
/// creator); without, a room Stroma is not in cannot be read (`Err`).
pub async fn room_facts(
    matrix: &dyn MatrixApi,
    room: &RoomId,
    join: bool,
) -> Result<RoomFacts, String> {
    if join {
        matrix
            .join(room.as_str())
            .await
            .map_err(|e| format!("{} cannot join {room}: invite it first ({e})", matrix.me()))?;
    }
    let state = matrix
        .room_state(room)
        .await
        .map_err(|e| format!("{} cannot read {room} ({e})", matrix.me()))?;
    let create = state
        .iter()
        .find(|e| e.event_type == "m.room.create" && e.state_key.is_empty())
        .ok_or_else(|| format!("{room} has no m.room.create"))?;
    let me = matrix.me().as_str();
    let extra = create
        .content
        .get("additional_creators")
        .and_then(Value::as_array)
        .is_some_and(|a| a.iter().any(|u| u.as_str() == Some(me)));
    let origin = if create.sender == me || extra {
        RoomOrigin::Created
    } else {
        RoomOrigin::Adopted
    };
    let name = state
        .iter()
        .find(|e| e.event_type == "m.room.name" && e.state_key.is_empty())
        .and_then(|e| e.content.get("name"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(RoomFacts {
        room: room.clone(),
        origin,
        creator: create.sender.clone(),
        space: create.content.get("type").and_then(Value::as_str) == Some("m.space"),
        name,
    })
}

/// Most rooms one adoption brings in.
pub const MAX_ROOMS: usize = 200;
/// Deepest level of rooms one adoption walks.
pub const MAX_DEPTH: usize = 10;

/// What an adoption did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptReport {
    pub root: NodeId,
    pub adopted: usize,
    pub skipped: Vec<String>,
}

struct RoomInfo {
    id: RoomId,
    name: String,
    space: bool,
    children: Vec<RoomId>,
}

async fn look(ctx: &MatrixCtx, room: &str) -> Result<RoomInfo, String> {
    let id = ctx
        .matrix
        .join(room)
        .await
        .map_err(|e| format!("@stroma cannot join {room}: invite it first ({e})"))?;
    let state = ctx
        .matrix
        .room_state(&id)
        .await
        .map_err(|e| format!("cannot read {id}: {e}"))?;
    let get = |t: &str| {
        state
            .iter()
            .find(|e| e.event_type == t && e.state_key.is_empty())
            .map(|e| e.content.clone())
            .unwrap_or(Value::Null)
    };
    let name = get("m.room.name")
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| id.to_string());
    let space = get("m.room.create").get("type").and_then(Value::as_str) == Some("m.space");
    let children = state
        .iter()
        .filter(|e| e.event_type == "m.space.child" && is_live_link(&e.content))
        .filter_map(|e| RoomId::parse(&e.state_key).ok())
        .collect();
    Ok(RoomInfo {
        id,
        name,
        space,
        children,
    })
}

/// The kind a room takes under a parent of kind `parent`.
pub fn child_kind(kinds: &KindSet, parent: &KindName, space: bool) -> Option<KindName> {
    let def = kinds.get(parent)?;
    let want = if space {
        RoomType::Space
    } else {
        RoomType::Room
    };
    let fits = |k: &KindName| {
        kinds
            .get(k)
            .is_some_and(|d| d.room == want && d.hydrate != stroma_graph::HydratePolicy::Never)
            && kinds.allows_child(parent, k)
    };
    if fits(parent) {
        return Some(parent.clone());
    }
    let mut candidates: Vec<KindName> = if def.children.iter().any(|c| c == "*") {
        kinds.kinds.keys().cloned().collect()
    } else {
        def.children
            .iter()
            .filter_map(|c| KindName::parse(c).ok())
            .collect()
    };
    candidates.retain(|k| fits(k));
    candidates.into_iter().next()
}

async fn adopt_one(
    pipeline: &Pipeline,
    actor: &Actor,
    info: &RoomInfo,
    kind: &KindName,
    parent: Option<&NodeRef>,
) -> Result<NodeId, String> {
    let mut input = json!({ "room": info.id.as_str(), "name": info.name, "kind": kind.as_str() });
    if let Some(p) = parent {
        input["parent"] = json!(p.to_string());
    }
    let req = CallRequest {
        actor: actor.clone(),
        action: SPACE_ADOPT.to_owned(),
        input,
    };
    match pipeline.call(req).await {
        Ok(CallOutcome::Done { node: Some(n), .. }) => Ok(n),
        Ok(CallOutcome::Done { node: None, .. }) => Err("no node".into()),
        Ok(CallOutcome::Held { reason, .. }) => Err(format!("held: {reason}")),
        Err(f) => Err(describe_failure(&f)),
    }
}

/// Adopts `room` as a node of kind `kind` (under `under`), then the rooms
/// below it when it is a space.
pub async fn adopt(
    ctx: &MatrixCtx,
    pipeline: &Pipeline,
    actor: &Actor,
    room: &str,
    kind: &KindName,
    under: Option<&NodeRef>,
) -> Result<AdoptReport, String> {
    let kinds = ctx.kinds.kind_set();
    let top = look(ctx, room).await?;
    let root = adopt_one(pipeline, actor, &top, kind, under).await?;
    let mut report = AdoptReport {
        root: root.clone(),
        adopted: 1,
        skipped: Vec::new(),
    };
    // (room info, its node, its kind, depth)
    let mut stack = vec![(top, root, kind.clone(), 0usize)];
    while let Some((info, node, node_kind, depth)) = stack.pop() {
        if !info.space || depth >= MAX_DEPTH {
            continue;
        }
        for child in &info.children {
            if report.adopted >= MAX_ROOMS {
                report
                    .skipped
                    .push(format!("{child}: more than {MAX_ROOMS} rooms"));
                continue;
            }
            let c = match look(ctx, child.as_str()).await {
                Ok(c) => c,
                Err(why) => {
                    report.skipped.push(why);
                    continue;
                }
            };
            let Some(k) = child_kind(&kinds, &node_kind, c.space) else {
                report
                    .skipped
                    .push(format!("{}: no kind fits under {node_kind}", c.name));
                continue;
            };
            let parent = NodeRef::Id(node.clone());
            match adopt_one(pipeline, actor, &c, &k, Some(&parent)).await {
                Ok(n) => {
                    report.adopted += 1;
                    stack.push((c, n, k, depth + 1));
                }
                Err(why) => report.skipped.push(format!("{}: {why}", c.name)),
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn children_take_a_kind_that_fits() {
        let kinds = KindSet::from_yaml(include_str!("../../../kinds/organyzm.yaml")).unwrap();
        let k = |s: &str| KindName::parse(s).unwrap();
        assert_eq!(
            child_kind(&kinds, &k("organization"), true),
            Some(k("general"))
        );
        assert_eq!(
            child_kind(&kinds, &k("organization"), false),
            Some(k("task"))
        );
        assert_eq!(child_kind(&kinds, &k("project"), true), Some(k("project")));
        assert_eq!(child_kind(&kinds, &k("task"), true), None);
    }
}
