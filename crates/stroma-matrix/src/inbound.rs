// SPDX-License-Identifier: AGPL-3.0-or-later
//! What Stroma does with the events the homeserver pushes (read from the
//! Postgres inbox by the daemon's worker, in order of arrival).
//!
//! - @stroma is invited: it joins (D20: Stroma only sees rooms it is invited
//!   to). A direct invite (`is_direct`) opens a command room for its sender.
//! - A message starting with `!` from the owner of a command room: a command
//!   ([`crate::dm_commands`]). Nothing else is read: rooms of spaces may be
//!   end-to-end encrypted and @stroma has no device there.
//! - A membership change in a room of the tree: a person without a role invited
//!   or joining a room @stroma created is removed (membership.rs).
//! - A structure event written by someone else than @stroma in a room of the
//!   tree: that room is reconciled at once.
//! - Any `EVENT_NS.*` event not sent by @stroma is ignored (spike stroma-00:
//!   only @stroma's word counts, never a display name).
//! - With requests from devices enabled (stroma-requests, [`SecureRooms`]), a
//!   new command room also opens the person's encrypted command room with
//!   Stroma's device, and `!secure` opens it again. The events of that room
//!   (Stroma's device is in the exclusive namespace) are not handled here.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_actions::Pipeline;
use stroma_graph::{Actor, RoomId, UserId};

use crate::events::{STRUCTURE_TYPES, is_stroma_type};
use crate::projection::{membership, reconcile};
use crate::{MatrixCtx, SyncError, dm_commands};

/// The encrypted command rooms of stroma-requests, as the unencrypted side
/// sees them: open one for a person (or give back the one they have).
#[async_trait]
pub trait SecureRooms: Send + Sync + fmt::Debug {
    /// The room ID of the person's encrypted command room (created and the
    /// person invited when they have none).
    async fn open_for(&self, user: &UserId) -> Result<String, String>;
}

/// Handles inbound events.
#[derive(Debug, Clone)]
pub struct Inbound {
    ctx: MatrixCtx,
    pipeline: Arc<Pipeline>,
    secure: Option<Arc<dyn SecureRooms>>,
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
        }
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
        self.ctx
            .state
            .set_command_room(room, &user)
            .await
            .map_err(SyncError::Other)?;
        // The Tree and the capabilities' widgets (D24). In a direct message the
        // invitee usually has the same level as the creator; if not, the
        // widgets are simply not added.
        if let Err(e) = crate::projection::sync_command_room(&self.ctx, room).await {
            if e.is_transient() {
                return Err(e);
            }
            tracing::info!(room = %room, error = %e, "command room: no widget");
        }
        let mut body =
            String::from("Hello, I am Stroma. Send !help for the commands, !tree for the tree.");
        let mut html = String::from(
            "Hello, I am Stroma. Send <code>!help</code> for the commands, <code>!tree</code> for the tree.",
        );
        match self.open_secure(&user).await {
            None => {}
            Some(Ok(_)) => {
                body.push_str(" I also invited you to your encrypted command room (\"Stroma (secure)\"): requests sent there are checked from your device, so the server cannot forge them. Verify Stroma there first (emojis, on the Stroma verification page).");
                html.push_str(" I also invited you to your <b>encrypted command room</b> (“Stroma (secure)”): requests sent there are checked from your device, so the server cannot forge them. Verify Stroma there first (emojis, on the Stroma verification page).");
            }
            Some(Err(e)) => {
                tracing::warn!(user = %user, error = %e, "cannot open the encrypted command room");
            }
        }
        let welcome = json!({ "msgtype": "m.notice", "body": body,
            "format": "org.matrix.custom.html", "formatted_body": html });
        self.ctx
            .matrix
            .send(room, "m.room.message", &welcome)
            .await?;
        Ok("command room opened")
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
        let reason = "a structured request is read only in your encrypted command room with Stroma, where it is checked from your device: send !secure here to get it, then send it there";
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
        let Some(cmd) = dm_commands::parse(body, self.pipeline.catalog()) else {
            return Ok("ignored: not a command");
        };
        tracing::info!(room = %room, sender, command = body.split_whitespace().next().unwrap_or(""), "command");
        let reply = match (cmd, self.secure.is_some()) {
            (dm_commands::Command::Secure, true) => match self.open_secure(&user).await {
                Some(Ok(r)) => dm_commands::Reply::text(format!(
                    "Your encrypted command room with Stroma: https://matrix.to/#/{r} (you are invited). Requests sent there are checked from your device."
                )),
                Some(Err(e)) => dm_commands::Reply::text(format!(
                    "⛔ cannot open your encrypted command room: {e}"
                )),
                None => unreachable!(),
            },
            (cmd, _) => {
                dm_commands::run(&self.ctx, &self.pipeline, &Actor::person(user), cmd).await?
            }
        };
        self.ctx
            .matrix
            .send(room, "m.room.message", &reply.content())
            .await?;
        Ok("command")
    }
}
