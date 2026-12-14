// SPDX-License-Identifier: AGPL-3.0-or-later
//! One-time import of the v0 power levels as roles, for graphs made before
//! stroma-authz (the bench's): in each room of the tree, a joined person at
//! level 50 or more (or a creator of a room v12) becomes **owner** there, any
//! other joined person **member**, unless a role from above already covers
//! it. Shallow nodes first, so that roles are given as high as possible.
//! Recorded in `authz_meta` (`v0_import`): never run twice.

use serde_json::{Value, json};
use stroma_graph::UserId;

use crate::Authz;
use crate::model::OWNER;
use crate::store::{AuthzError, Write, WriteCtx};

/// Meta key of the import.
pub const META_IMPORT: &str = "v0_import";

impl Authz {
    /// Runs the import if it never ran; returns the roles given.
    pub async fn import_v0(&self) -> Result<Option<usize>, AuthzError> {
        if self.store().meta_get(META_IMPORT).await?.is_some() {
            return Ok(None);
        }
        let Some(matrix) = self.matrix().cloned() else {
            return Ok(None);
        };
        let me = matrix.me().to_string();
        let mut nodes = Vec::new();
        {
            let mut tx = self.engine.graph.begin().await?;
            for n in tx.hydrated().await? {
                let depth = tx.ancestors(&n.key).await?.len();
                nodes.push((depth, n));
            }
            tx.rollback().await?;
        }
        nodes.sort_by(|a, b| (a.0, &a.1.key).cmp(&(b.0, &b.1.key)));
        let mut given = 0;
        let mut rooms = 0;
        for (_, n) in &nodes {
            let Some(room) = n.hydration.room_id() else {
                continue;
            };
            let state = match matrix.room_state(room).await {
                Ok(s) => s,
                Err(e) if e.is_transient() => return Err(AuthzError::Other(e.to_string())),
                Err(e) => {
                    tracing::warn!(room = %room, error = %e, "v0 import: room skipped");
                    continue;
                }
            };
            rooms += 1;
            let pl = state
                .iter()
                .find(|e| e.event_type == "m.room.power_levels" && e.state_key.is_empty())
                .map(|e| e.content.clone())
                .unwrap_or(Value::Null);
            let create = state
                .iter()
                .find(|e| e.event_type == "m.room.create" && e.state_key.is_empty());
            for ev in state.iter().filter(|e| e.event_type == "m.room.member") {
                if ev.content.get("membership").and_then(Value::as_str) != Some("join")
                    || ev.state_key == me
                {
                    continue;
                }
                let Ok(user) = UserId::parse(&ev.state_key) else {
                    continue;
                };
                let level = pl
                    .get("users")
                    .and_then(|u| u.get(user.as_str()))
                    .and_then(Value::as_i64)
                    .or_else(|| pl.get("users_default").and_then(Value::as_i64))
                    .unwrap_or(0);
                let creator = create.is_some_and(|c| {
                    c.sender == user.as_str()
                        || c.content
                            .get("additional_creators")
                            .and_then(Value::as_array)
                            .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(user.as_str())))
                });
                let role = if level >= 50 || creator {
                    OWNER
                } else {
                    "member"
                };
                if !self.model().has_role(role) {
                    continue;
                }
                let held = self.engine.role_of(&user, &n.key).await?;
                if held
                    .as_deref()
                    .is_some_and(|h| self.model().includes(h, role))
                {
                    continue;
                }
                let w = Write::Grant {
                    node: n.key.clone(),
                    user,
                    role: role.to_owned(),
                };
                let ctx = WriteCtx {
                    by: None,
                    call_id: Some("import-v0".into()),
                    journal: None,
                    only_if_none: false,
                    ..Default::default()
                };
                if self.store().write(&w, &ctx).await?.is_some() {
                    given += 1;
                }
            }
        }
        self.store()
            .meta_set(
                META_IMPORT,
                &json!({ "rooms": rooms, "roles": given, "at_ms": stroma_matrix::now_ms() }),
            )
            .await?;
        self.bump();
        self.wake.notify_waiters();
        tracing::info!(
            rooms,
            roles = given,
            "authz: v0 power levels imported as roles"
        );
        Ok(Some(given))
    }
}
