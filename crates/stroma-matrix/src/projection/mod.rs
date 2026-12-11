// SPDX-License-Identifier: AGPL-3.0-or-later
//! The projection: the graph (Postgres) made visible in Matrix.
//!
//! [`Projection`] is the `projection` subscriber of the change outbox: it
//! reads changes at its own cursor, applies each one, then moves the cursor.
//! Every step is idempotent (it compares with the room's state before
//! writing), so a change replayed after a restart writes nothing twice.
//!
//! - [`hydrate`]: a node that asks for a room gets one (room v12 created by
//!   @stroma, structure locked by power levels), attached to the graph
//!   (`node.room_attached`).
//! - [`sync_node`]: the room of a node brought in line with the graph: its
//!   `EVENT_NS.node` state, name, power levels (read-only when archived),
//!   links ([`space_links`]) and widget; new and moved rooms also get their
//!   members invited ([`membership`], [`sync_node_and_members`]).
//! - [`reconcile`]: the same comparison over every room, with what differed
//!   recorded as findings (corrected, or reported in adopted rooms).

pub mod hydrate;
pub mod membership;
pub mod reconcile;
pub mod space_links;

use std::sync::Arc;

use serde_json::{Value, json};
use stroma_graph::ports::store::{ChangeFeed, FeedStart};
use stroma_graph::{Change, ChangeEvent, Hydration, NodeKey, RoomId, RoomOrigin};

use crate::events::{
    NodeState, TREE_WIDGET_ID, WIDGET_LAYOUT_TYPE, WIDGET_TYPE, capability_widget_content,
    kinds_type, node_type, power_levels, power_levels_drift, users_of, widget_content,
    widget_layout,
};
use crate::state::{Finding, Outcome};
use crate::transport::client::StateEvent;
use crate::{MatrixCtx, SyncError, topology};

/// Name of the projection's cursor in the outbox.
pub const SUBSCRIBER: &str = "projection";

/// The outbox subscriber that projects the graph onto Matrix.
#[derive(Debug, Clone)]
pub struct Projection {
    ctx: MatrixCtx,
    feed: Arc<dyn ChangeFeed>,
}

impl Projection {
    pub fn new(ctx: MatrixCtx, feed: Arc<dyn ChangeFeed>) -> Self {
        Self { ctx, feed }
    }

    pub fn ctx(&self) -> &MatrixCtx {
        &self.ctx
    }

    /// Registers the subscriber (from the first change ever, the first time).
    pub async fn start(&self) -> Result<i64, SyncError> {
        Ok(self
            .feed
            .subscribe(SUBSCRIBER, FeedStart::Beginning)
            .await?)
    }

    /// Applies up to `limit` changes after the cursor. Stops at the first
    /// transient failure, without moving the cursor past it (retried on the
    /// next call); a change that cannot apply for good is logged and passed.
    pub async fn run_once(&self, limit: u32) -> Result<usize, SyncError> {
        let items = self.feed.poll(SUBSCRIBER, limit).await?;
        let mut done = 0;
        for item in items {
            match self.apply(&item.change).await {
                Ok(()) => {}
                Err(e) if e.is_transient() => {
                    tracing::warn!(seq = item.seq, error = %e, "projection: retrying later");
                    return Err(e);
                }
                Err(e) => {
                    tracing::warn!(seq = item.seq, change = item.change.event.type_name(), error = %e,
                        "projection: change not applied");
                }
            }
            self.feed.ack(SUBSCRIBER, item.seq).await?;
            done += 1;
        }
        Ok(done)
    }

    /// Applies one change.
    pub async fn apply(&self, change: &Change) -> Result<(), SyncError> {
        let ctx = &self.ctx;
        match &change.event {
            ChangeEvent::NodeCreated { node } => {
                if node.hydration == Hydration::Requested {
                    hydrate::hydrate(ctx, &node.key, change.actor.as_ref()).await?;
                }
            }
            ChangeEvent::HydrationRequested { key, .. } => {
                hydrate::hydrate(ctx, key, change.actor.as_ref()).await?;
            }
            ChangeEvent::RoomAttached { key, .. } => {
                // The new room, then the rooms below that now hang under it.
                sync_node_and_members(ctx, key).await?;
                for n in self.below(key).await? {
                    sync_node(ctx, &n).await?;
                }
            }
            ChangeEvent::NodeRenamed { key, .. }
            | ChangeEvent::NodeDescribed { key, .. }
            | ChangeEvent::KindChanged { key, .. } => {
                sync_node(ctx, key).await?;
            }
            ChangeEvent::CapabilityChanged { key, .. } => {
                // It holds there and below: every room of the subtree may gain or lose its widget.
                sync_node(ctx, key).await?;
                for n in self.below_all(key).await? {
                    sync_node(ctx, &n).await?;
                }
            }
            ChangeEvent::ParentAdded { key, .. }
            | ChangeEvent::ParentRemoved { key, .. }
            | ChangeEvent::NodeMoved { key, .. } => {
                // Only the rooms whose nearest space may have changed: the
                // node's own, or the first rooms below it.
                for n in self.top(key).await? {
                    sync_node_and_members(ctx, &n).await?;
                }
            }
            ChangeEvent::NodeArchived { key, .. } | ChangeEvent::NodeRestored { key, .. } => {
                let mut keys = vec![key.clone()];
                let mut tx = ctx.store.begin().await?;
                keys.extend(
                    tx.nodes_below(key)
                        .await?
                        .into_iter()
                        .filter(|n| n.hydration.room_id().is_some())
                        .map(|n| n.key),
                );
                tx.rollback().await?;
                for k in keys {
                    sync_node(ctx, &k).await?;
                }
            }
        }
        Ok(())
    }

    async fn top(&self, key: &NodeKey) -> Result<Vec<NodeKey>, SyncError> {
        let kinds = self.ctx.kinds.kind_set();
        let mut tx = self.ctx.store.begin().await?;
        let out = topology::top_hydrated(tx.as_mut(), &kinds, key, true).await?;
        tx.rollback().await?;
        Ok(out.into_iter().map(|n| n.key).collect())
    }

    /// Every node below `key` that has a room, at any depth.
    async fn below_all(&self, key: &NodeKey) -> Result<Vec<NodeKey>, SyncError> {
        let mut tx = self.ctx.store.begin().await?;
        let out = tx.nodes_below(key).await?;
        tx.rollback().await?;
        Ok(out
            .into_iter()
            .filter(|n| matches!(n.hydration, Hydration::Ready { .. }))
            .map(|n| n.key)
            .collect())
    }

    async fn below(&self, key: &NodeKey) -> Result<Vec<NodeKey>, SyncError> {
        let kinds = self.ctx.kinds.kind_set();
        let mut tx = self.ctx.store.begin().await?;
        let out = topology::top_hydrated(tx.as_mut(), &kinds, key, false).await?;
        tx.rollback().await?;
        Ok(out.into_iter().map(|n| n.key).collect())
    }
}

/// What [`sync_node`] found and did.
#[derive(Debug, Clone, Default)]
pub struct SyncReport {
    pub findings: Vec<Finding>,
    /// `m.space.child` links written by someone else in an adopted space:
    /// (child room, sender). Reconciliation reads them as "add a parent".
    pub foreign_children: Vec<(RoomId, String)>,
}

/// Writes to one room, recording each difference corrected or reported.
#[derive(Debug)]
pub(crate) struct Writer<'a> {
    pub ctx: &'a MatrixCtx,
    pub node: NodeKey,
    pub report: SyncReport,
}

impl Writer<'_> {
    pub async fn put(
        &mut self,
        room: &RoomId,
        finding: &str,
        detail: String,
        event_type: &str,
        state_key: &str,
        content: &Value,
    ) -> Result<(), SyncError> {
        let outcome = match self
            .ctx
            .matrix
            .put_state(room, event_type, state_key, content)
            .await
        {
            Ok(()) => Outcome::Fixed,
            Err(e) if e.is_transient() => return Err(e.into()),
            Err(e) => {
                tracing::info!(room = %room, event_type, error = %e, "cannot correct: reported");
                Outcome::Reported
            }
        };
        self.note(room, finding, detail, outcome);
        Ok(())
    }

    pub fn note(&mut self, room: &RoomId, finding: &str, detail: String, outcome: Outcome) {
        self.report.findings.push(Finding {
            room_id: room.clone(),
            node: Some(self.node.clone()),
            finding: finding.to_owned(),
            detail,
            outcome,
        });
    }
}

pub(crate) fn find<'s>(state: &'s [StateEvent], t: &str, k: &str) -> Option<&'s StateEvent> {
    state.iter().find(|e| e.event_type == t && e.state_key == k)
}

/// The widgets of a command center: the Tree
/// and the widgets of every capability offering one (no node: the widget lets
/// the person pick a space). Writes only what differs; when Stroma may not
/// write there (the person kept the power), nothing is added.
pub async fn sync_command_room(ctx: &MatrixCtx, room: &RoomId) -> Result<usize, SyncError> {
    let Some(url) = &ctx.public_url else {
        return Ok(0);
    };
    let me = ctx.matrix.me();
    let state = ctx.matrix.room_state(room).await?;
    let caps = ctx.widgets.everywhere();
    let mut want: Vec<(String, Value)> =
        vec![(TREE_WIDGET_ID.to_owned(), widget_content(url, "", me))];
    want.extend(
        caps.iter()
            .map(|s| (s.id.clone(), capability_widget_content(s, me))),
    );
    for e in state.iter().filter(|e| {
        e.event_type == WIDGET_TYPE
            && e.state_key
                .starts_with(stroma_actions::CAPABILITY_WIDGET_PREFIX)
            && e.content.as_object().is_some_and(|o| !o.is_empty())
            && !caps.iter().any(|s| s.id == e.state_key)
    }) {
        want.push((e.state_key.clone(), json!({})));
    }
    let mut written = 0;
    for (id, content) in &want {
        if find(&state, WIDGET_TYPE, id).map(|e| &e.content) != Some(content) {
            if let Err(e) = ctx.matrix.put_state(room, WIDGET_TYPE, id, content).await {
                if e.is_transient() {
                    return Err(e.into());
                }
                tracing::info!(room = %room, widget = %id, error = %e, "command center: widget not written");
                return Ok(written);
            }
            written += 1;
        }
    }
    let ids: Vec<&str> = caps.iter().map(|c| c.id.as_str()).collect();
    let layout = widget_layout(&ids);
    if find(&state, WIDGET_LAYOUT_TYPE, "").map(|e| &e.content) != Some(&layout) {
        ctx.matrix
            .put_state(room, WIDGET_LAYOUT_TYPE, "", &layout)
            .await?;
        written += 1;
    }
    Ok(written)
}

/// The capability widgets of a room brought in line with `want`: each one
/// added or corrected, and any other capability widget removed (empty
/// content: how clients remove a widget). Other widgets are left alone.
pub(crate) async fn sync_capability_widgets(
    w: &mut Writer<'_>,
    room_id: &RoomId,
    state: &[StateEvent],
    want: &[stroma_actions::WidgetSpec],
    me: &stroma_graph::UserId,
) -> Result<(), SyncError> {
    for spec in want {
        let content = capability_widget_content(spec, me);
        if find(state, WIDGET_TYPE, &spec.id).map(|e| &e.content) != Some(&content) {
            w.put(
                room_id,
                "widget",
                format!("{} widget", spec.capability),
                WIDGET_TYPE,
                &spec.id,
                &content,
            )
            .await?;
        }
    }
    for e in state.iter().filter(|e| {
        e.event_type == WIDGET_TYPE
            && e.state_key
                .starts_with(stroma_actions::CAPABILITY_WIDGET_PREFIX)
            && e.content.as_object().is_some_and(|o| !o.is_empty())
            && !want.iter().any(|s| s.id == e.state_key)
    }) {
        w.put(
            room_id,
            "widget",
            format!("{} removed", e.state_key),
            WIDGET_TYPE,
            &e.state_key,
            &json!({}),
        )
        .await?;
    }
    Ok(())
}

/// What differs between two `users` maps of power levels, e.g.
/// `@a:x 100→50, @b:x 100→none`.
fn users_drift(
    have: &std::collections::BTreeMap<String, i64>,
    want: &std::collections::BTreeMap<String, i64>,
) -> String {
    let mut out = Vec::new();
    for (u, l) in have {
        match want.get(u) {
            Some(w) if w == l => {}
            Some(w) => out.push(format!("{u} {l}→{w}")),
            None => out.push(format!("{u} {l}→none")),
        }
    }
    for (u, w) in want {
        if !have.contains_key(u) {
            out.push(format!("{u} none→{w}"));
        }
    }
    out.join(", ")
}

/// Brings the room of `key` in line with the graph. Nothing to do when the
/// node has no room. Idempotent: writes only what differs.
pub async fn sync_node(ctx: &MatrixCtx, key: &NodeKey) -> Result<SyncReport, SyncError> {
    sync_room(ctx, key, false).await
}

/// [`sync_node`], also inviting the people who should be in the room (a new
/// room, a moved one). Reconciliation never invites: someone who left a room
/// is not brought back.
pub async fn sync_node_and_members(
    ctx: &MatrixCtx,
    key: &NodeKey,
) -> Result<SyncReport, SyncError> {
    sync_room(ctx, key, true).await
}

async fn sync_room(ctx: &MatrixCtx, key: &NodeKey, members: bool) -> Result<SyncReport, SyncError> {
    let kinds = ctx.kinds.kind_set();
    let mut tx = ctx.store.begin().await?;
    let Some(node) = tx.node(key).await? else {
        tx.rollback().await?;
        return Ok(SyncReport::default());
    };
    let Hydration::Ready { room_id, origin } = node.hydration.clone() else {
        tx.rollback().await?;
        return Ok(SyncReport::default());
    };
    let archived = node.archived || tx.has_archived_ancestor(key).await?;
    let mut parent_ids = Vec::new();
    for p in &node.parents {
        if let Some(pn) = tx.node(p).await? {
            parent_ids.push(pn.id().to_string());
        }
    }
    let nearest = topology::nearest_rooms(tx.as_mut(), &kinds, key, true).await?;
    let children = if topology::is_space(&kinds, &node) {
        topology::top_hydrated(tx.as_mut(), &kinds, key, false).await?
    } else {
        Vec::new()
    };
    tx.rollback().await?;

    let created = origin == RoomOrigin::Created;
    let me = ctx.matrix.me().to_string();
    let state = ctx.matrix.room_state(&room_id).await?;
    let mut w = Writer {
        ctx,
        node: key.clone(),
        report: SyncReport::default(),
    };

    // The node it stands for.
    let want = NodeState::of(&node, parent_ids, archived).to_value();
    let have = find(&state, &node_type(), "").map(|e| e.content.clone());
    if have.as_ref() != Some(&want) {
        let detail = format!("{} differs", node_type());
        w.put(&room_id, "node_state", detail, &node_type(), "", &want)
            .await?;
    }

    if created {
        // Name, join rule and power levels: only @stroma writes them.
        let name = find(&state, "m.room.name", "")
            .and_then(|e| e.content.get("name"))
            .and_then(Value::as_str);
        if name != Some(node.name.as_str()) {
            let detail = format!("name {name:?}");
            w.put(
                &room_id,
                "name",
                detail,
                "m.room.name",
                "",
                &json!({ "name": node.name }),
            )
            .await?;
        }
        // The description (space.describe) is the room's topic.
        let topic = find(&state, "m.room.topic", "")
            .and_then(|e| e.content.get("topic"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let want_topic = node.description.as_deref().unwrap_or_default();
        if topic != want_topic {
            let detail = format!("topic {:?}", topic.chars().take(40).collect::<String>());
            w.put(
                &room_id,
                "topic",
                detail,
                "m.room.topic",
                "",
                &json!({ "topic": want_topic }),
            )
            .await?;
        }
        let rule = find(&state, "m.room.join_rules", "")
            .and_then(|e| e.content.get("join_rule"))
            .and_then(Value::as_str);
        if rule != Some("invite") {
            let detail = format!("join_rule {rule:?}");
            w.put(
                &room_id,
                "join_rules",
                detail,
                "m.room.join_rules",
                "",
                &json!({ "join_rule": "invite" }),
            )
            .await?;
        }
        let pl = find(&state, "m.room.power_levels", "")
            .map(|e| e.content.clone())
            .unwrap_or(Value::Null);
        let redact = kinds
            .get(&node.kind)
            .map_or(stroma_graph::kinds::REDACT_DEFAULT, |d| d.redact_level());
        let mut drift = power_levels_drift(&pl, archived, redact);
        let mut users = users_of(&pl);
        users.remove(&me);
        // D69: in a room Stroma created, `users` is the model's: its moderators at
        // 50 and nobody else (an imported room may list people at 100). When the
        // model cannot answer now, the list is left as it is.
        match membership::moderators(ctx, key).await {
            Ok(want) if want != users => {
                drift.push(format!("users {}", users_drift(&users, &want)));
                users = want;
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(room = %room_id, error = %e, "moderators unknown: users left as they are");
            }
        }
        if !drift.is_empty() {
            let detail = drift.join(", ");
            w.put(
                &room_id,
                "power_levels",
                detail,
                "m.room.power_levels",
                "",
                &power_levels(&users, archived, redact),
            )
            .await?;
        }
        if node.parents.is_empty() {
            let set = serde_json::to_value(kinds.as_ref()).unwrap_or(Value::Null);
            let have = find(&state, &kinds_type(), "").map(|e| &e.content);
            if have != Some(&set) {
                w.put(
                    &room_id,
                    "kinds",
                    "kind set".into(),
                    &kinds_type(),
                    "",
                    &set,
                )
                .await?;
            }
        }
        // The widgets of actions and capabilities live in each person's command
        // center (stroma-16): a room of a space keeps the Tree only, and the
        // capability widgets pinned there before are removed.
        let _ = archived;
        let caps: Vec<stroma_actions::WidgetSpec> = Vec::new();
        sync_capability_widgets(&mut w, &room_id, &state, &caps, ctx.matrix.me()).await?;
        if let Some(url) = &ctx.public_url {
            let want = widget_content(url, key.as_str(), ctx.matrix.me());
            if find(&state, WIDGET_TYPE, TREE_WIDGET_ID).map(|e| &e.content) != Some(&want) {
                w.put(
                    &room_id,
                    "widget",
                    "tree widget".into(),
                    WIDGET_TYPE,
                    TREE_WIDGET_ID,
                    &want,
                )
                .await?;
            }
            let ids: Vec<&str> = caps.iter().map(|c| c.id.as_str()).collect();
            let layout = widget_layout(&ids);
            if find(&state, WIDGET_LAYOUT_TYPE, "").map(|e| &e.content) != Some(&layout) {
                w.put(
                    &room_id,
                    "widget",
                    "widget layout".into(),
                    WIDGET_LAYOUT_TYPE,
                    "",
                    &layout,
                )
                .await?;
            }
        }
    } else if archived {
        let ed = find(&state, "m.room.power_levels", "")
            .and_then(|e| e.content.get("events_default"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if ed < crate::events::STRUCTURE {
            w.note(
                &room_id,
                "archived_writable",
                "archived, but the adopted room stays writable: its admins decide".into(),
                Outcome::Reported,
            );
        }
    }

    space_links::sync(&mut w, &room_id, created, &me, &state, &nearest, &children).await?;
    if created && members {
        membership::invite_missing(ctx, key, &room_id, &state).await?;
    }
    Ok(w.report)
}
