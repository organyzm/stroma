// SPDX-License-Identifier: AGPL-3.0-or-later
//! What Stroma does with the events the homeserver pushes (read from the
//! Postgres inbox by the daemon's worker, in order of arrival).
//!
//! - @stroma is invited: it joins (D20: Stroma only sees rooms it is invited
//!   to). A direct invite (`is_direct`) is a person asking for Stroma: it
//!   opens (or gives back) their **command center**, the encrypted room with
//!   Stroma's device, and says so (stroma-16: there is no unencrypted command
//!   room any more; D13 reversed).
//! - A message starting with `!` in such a direct message (or in a command
//!   room of the past, imported or opened before stroma-16): never run; the
//!   answer points to the command center. Nothing else is read: rooms of
//!   spaces may be end-to-end encrypted and @stroma has no device there.
//! - A membership change in a room of the tree: a person without a role invited
//!   or joining a room @stroma created is removed (membership.rs).
//! - A structure event written by someone else than @stroma in a room of the
//!   tree: that room is reconciled at once.
//! - Any `EVENT_NS.*` event not sent by @stroma is ignored (spike stroma-00:
//!   only @stroma's word counts, never a display name).
//! - The command center's events (Stroma's device is in the exclusive
//!   namespace) are not handled here: see stroma-requests.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_actions::Pipeline;
use stroma_graph::{RoomId, UserId};

use crate::events::{STRUCTURE_TYPES, is_stroma_type};
use crate::projection::{membership, reconcile};
use crate::{MatrixCtx, SyncError, dm_commands};

/// The command centers of stroma-requests, as the unencrypted side sees
/// them: open one for a person (or give back the one they have).
#[async_trait]
pub trait SecureRooms: Send + Sync + fmt::Debug {
    /// The room ID of the person's command center (created, with their
    /// Impulse room, and the person invited when they have none).
    async fn open_for(&self, user: &UserId) -> Result<String, String>;
}

/// The default flows a change seen in Matrix triggers (stroma-17): a structure event written by
/// someone else in a room of the tree runs the reconciliation flow (`matrix.reconcile`, as
/// Stroma) instead of reconciling here.
#[async_trait]
pub trait MatrixTriggers: Send + Sync + fmt::Debug {
    /// `true`: a flow handled it (ran its actions); `false`: no flow listens, reconcile here.
    async fn structure_changed(&self, node: &stroma_graph::NodeKey) -> bool;
}

/// Something else that reads the events of Stroma's inbox once they are handled (stroma-20: the
/// connector of channels, for the rooms of linked nodes). Must not block: it queues them.
pub trait Observer: Send + Sync + fmt::Debug {
    fn seen(&self, ev: &Value);
}

/// Handles inbound events.
#[derive(Debug, Clone)]
pub struct Inbound {
    ctx: MatrixCtx,
    pipeline: Arc<Pipeline>,
    secure: Option<Arc<dyn SecureRooms>>,
    triggers: Option<Arc<dyn MatrixTriggers>>,
    observer: Option<Arc<dyn Observer>>,
}

/// The Stroma key of a structured message (`EVENT_NS.request.v1`, `.approval.v1`…), if any.
fn structured_key(ev: &Value) -> Option<String> {
    ev.pointer("/content")
        .and_then(Value::as_object)?
        .keys()
        .find(|k| is_stroma_type(k))
        .cloned()
}

fn text<'a>(ev: &'a Value, key: &str) -> &'a str {
    ev.get(key).and_then(Value::as_str).unwrap_or_default()
}

impl Inbound {
    pub fn new(ctx: MatrixCtx, pipeline: Arc<Pipeline>) -> Self {
        Self {
            ctx,
            pipeline,
            secure: None,
            triggers: None,
            observer: None,
        }
    }

    /// The events, once handled, are also given to an observer.
    pub fn with_observer(mut self, observer: Arc<dyn Observer>) -> Self {
        self.observer = Some(observer);
        self
    }

    /// Gives a handled event to the observer, if any.
    pub fn observe(&self, ev: &Value) {
        if let Some(o) = &self.observer {
            o.seen(ev);
        }
    }

    /// The default flows: Matrix changes run them (stroma-17).
    pub fn with_triggers(mut self, triggers: Arc<dyn MatrixTriggers>) -> Self {
        self.triggers = Some(triggers);
        self
    }

    /// Requests from devices are enabled: command rooms point to the
    /// encrypted ones.
    pub fn with_secure_rooms(mut self, secure: Arc<dyn SecureRooms>) -> Self {
        self.secure = Some(secure);
        self
    }

    async fn open_secure(&self, user: &UserId) -> Option<Result<String, String>> {
        let secure = self.secure.as_ref()?;
        Some(secure.open_for(user).await)
    }

    /// Where the person's commands go: their command center (opened if
    /// needed), as a sentence with its link.
    async fn pointer(&self, user: &UserId) -> (String, String) {
        match self.open_secure(user).await {
            Some(Ok(r)) => (
                format!(
                    "Stroma reads commands only in your command center, an encrypted room with Stroma where each request is checked from your device: https://matrix.to/#/{r} (you are invited). Approvals and news come in your second room, Impulse."
                ),
                format!(
                    "Stroma reads commands only in your <b>command center</b>, an encrypted room with Stroma where each request is checked from your device: <a href=\"https://matrix.to/#/{0}\">open it</a> (you are invited). Approvals and news come in your second room, <b>Impulse</b>.",
                    dm_commands::escape(&r)
                ),
            ),
            Some(Err(e)) => {
                tracing::warn!(user = %user, error = %e, "cannot open the command center");
                let t = "Stroma reads commands only in your command center (an encrypted room with Stroma); it cannot be opened right now, try again later.".to_owned();
                (t.clone(), dm_commands::escape(&t))
            }
            None => {
                let t = "Stroma reads commands only in a command center (an encrypted room with Stroma's device), which this Stroma does not offer ([requests] is not set): use its API or its widgets.".to_owned();
                (t.clone(), dm_commands::escape(&t))
            }
        }
    }

    /// A command message: handled at most once (the worker marks it done
    /// before running it, so a restart never runs a command twice).
    pub async fn is_command(&self, ev: &Value) -> Result<bool, SyncError> {
        if text(ev, "type") != "m.room.message" {
            return Ok(false);
        }
        let body = ev
            .pointer("/content/body")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !body.trim_start().starts_with('!') {
            return Ok(false);
        }
        self.sent_by_room_owner(ev).await
    }

    /// The message comes from the person whose (unencrypted) command room it is in.
    async fn sent_by_room_owner(&self, ev: &Value) -> Result<bool, SyncError> {
        let Ok(room) = RoomId::parse(text(ev, "room_id")) else {
            return Ok(false);
        };
        let owner = self
            .ctx
            .state
            .command_room(&room)
            .await
            .map_err(SyncError::Other)?;
        Ok(owner.is_some_and(|o| o.as_str() == text(ev, "sender")))
    }

    /// Handles one event; returns what was done (for the log).
    pub async fn handle(&self, ev: &Value) -> Result<&'static str, SyncError> {
        let me = self.ctx.matrix.me().to_string();
        let event_type = text(ev, "type");
        let sender = text(ev, "sender");
        let Ok(room) = RoomId::parse(text(ev, "room_id")) else {
            return Ok("ignored: no room");
        };
        let state_key = ev.get("state_key").and_then(Value::as_str);
        let membership = ev.pointer("/content/membership").and_then(Value::as_str);

        if event_type == "m.room.member" && state_key == Some(me.as_str()) {
            return match membership {
                Some("invite") if sender != me => self.invited(&room, sender, ev).await,
                _ => Ok("ignored: own membership"),
            };
        }
        if event_type == "m.room.message" {
            if self.is_command(ev).await? {
                return self.command(&room, sender, ev).await;
            }
            if let Some(key) = structured_key(ev)
                && self.sent_by_room_owner(ev).await?
            {
                return self.structured_in_clear(&room, ev, &key).await;
            }
            return Ok("ignored: message");
        }
        if is_stroma_type(event_type) && sender != me {
            tracing::info!(room = %room, sender, event_type, "Stroma event not sent by @stroma: ignored");
        }
        let node = {
            let mut tx = self.ctx.store.begin().await?;
            let n = tx.node_by_room(&room).await?;
            tx.rollback().await?;
            n
        };
        let Some(node) = node else {
            return Ok("ignored: not a room of the tree");
        };
        if event_type == "m.room.member" {
            let (Some(user), Some(m)) = (state_key.and_then(|u| UserId::parse(u).ok()), membership)
            else {
                return Ok("ignored: bad membership");
            };
            if user.as_str() == me {
                return Ok("ignored: own membership");
            }
            if sender == me {
                return Ok("ignored: membership written by @stroma");
            }
            let Some(room_id) = node.hydration.room_id().cloned() else {
                return Ok("ignored: no room");
            };
            let origin = match &node.hydration {
                stroma_graph::Hydration::Ready { origin, .. } => *origin,
                _ => return Ok("ignored: no room"),
            };
            return membership::on_change(&self.ctx, &node.key, origin, &room_id, &user, m).await;
        }
        let structure = STRUCTURE_TYPES.contains(&event_type) || is_stroma_type(event_type);
        if structure && sender != me && state_key.is_some() {
            if let Some(t) = &self.triggers
                && t.structure_changed(&node.key).await
            {
                return Ok("reconciled by the flow");
            }
            reconcile::reconcile_node(&self.ctx, Some(&self.pipeline), &node.key).await?;
            return Ok("reconciled");
        }
        Ok("ignored")
    }

    async fn invited(
        &self,
        room: &RoomId,
        sender: &str,
        ev: &Value,
    ) -> Result<&'static str, SyncError> {
        match self.ctx.matrix.join(room.as_str()).await {
            Ok(_) => {}
            Err(e) if e.is_transient() => return Err(e.into()),
            Err(e) => {
                tracing::warn!(room = %room, sender, error = %e, "cannot join after an invite");
                return Ok("invite: cannot join");
            }
        }
        let direct = ev.pointer("/content/is_direct").and_then(Value::as_bool) == Some(true);
        let Ok(user) = UserId::parse(sender) else {
            return Ok("joined");
        };
        if !direct {
            tracing::info!(room = %room, sender, "joined; the room enters the tree with !adopt");
            return Ok("joined");
        }
        // Recorded so that a command written here later gets the pointer too.
        self.ctx
            .state
            .set_command_room(room, &user)
            .await
            .map_err(SyncError::Other)?;
        let (body, html) = self.pointer(&user).await;
        let welcome = json!({ "msgtype": "m.notice", "body": format!("Hello, I am Stroma. {body}"),
            "format": "org.matrix.custom.html", "formatted_body": format!("Hello, I am Stroma. {html}") });
        self.ctx
            .matrix
            .send(room, "m.room.message", &welcome)
            .await?;
        Ok("direct message: pointed to the command center")
    }

    /// A structured request (`EVENT_NS.request.v1`…) sent in the unencrypted
    /// direct message: never run (the homeserver alone cannot vouch for it),
    /// answered so that an app does not wait for nothing (oz-stroma-00 H2).
    async fn structured_in_clear(
        &self,
        room: &RoomId,
        ev: &Value,
        key: &str,
    ) -> Result<&'static str, SyncError> {
        let request_id = ev
            .pointer("/content")
            .and_then(|c| c.get(key))
            .and_then(|r| r.get("id"))
            .and_then(Value::as_str)
            .unwrap_or_else(|| text(ev, "event_id"))
            .to_owned();
        let reason = "a structured request is read only in your command center (the encrypted room with Stroma), where it is checked from your device";
        let mut content = json!({ "msgtype": "m.notice", "body": format!("⛔ {reason}.") });
        content[stroma_graph::ns::event_type("response.v1")] = json!({
            "request_id": request_id, "status": "refused", "code": "unencrypted", "reason": reason,
        });
        self.ctx
            .matrix
            .send(room, "m.room.message", &content)
            .await?;
        tracing::info!(room = %room, sender = text(ev, "sender"), key, "structured request in the clear: not run");
        Ok("structured request in the clear: refused")
    }

    async fn command(
        &self,
        room: &RoomId,
        sender: &str,
        ev: &Value,
    ) -> Result<&'static str, SyncError> {
        let body = ev
            .pointer("/content/body")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Ok(user) = UserId::parse(sender) else {
            return Ok("ignored: bad sender");
        };
        if dm_commands::parse(body, self.pipeline.catalog()).is_none() {
            return Ok("ignored: not a command");
        }
        // Never run here (the homeserver alone would vouch for it): the command center.
        tracing::info!(room = %room, sender, command = body.split_whitespace().next().unwrap_or(""), "command in the clear: pointed to the command center");
        let (text, html) = self.pointer(&user).await;
        let reply = dm_commands::Reply {
            body: format!("⛔ not run here. {text}"),
            html: format!("⛔ not run here. {html}"),
        };
        self.ctx
            .matrix
            .send(room, "m.room.message", &reply.content())
            .await?;
        Ok("command in the clear: pointed")
    }
}
