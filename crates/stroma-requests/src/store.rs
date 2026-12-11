// SPDX-License-Identifier: AGPL-3.0-or-later
//! What stroma-requests keeps (Postgres, migration `0011_requests` of
//! stroma-store, and `0022_impulse`): the command centers and Impulse rooms
//! (the two encrypted rooms of each person with Stroma's device), every request received once
//! (idempotence), and the master key Stroma trusts for each person.
//! [`MemRequestStore`] for tests.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::Value;
use sqlx::PgPool;
use stroma_graph::{IdentityTrust, UserId};

/// A request as received, before anything is decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Received {
    pub user: UserId,
    /// The client's request ID (structured requests) or the event ID.
    pub request_id: String,
    pub event_id: String,
    pub room_id: String,
    pub device: Option<String>,
    pub action: Option<String>,
}

/// How a request ended.
#[derive(Debug, Clone, PartialEq)]
pub struct Finished {
    /// `refused` (rule R3 or names), `done`, `held` or `failed` (the call
    /// itself was refused, denied, rejected or failed: see `action_calls`).
    pub status: String,
    pub code: Option<String>,
    pub reason: Option<String>,
    pub call_id: Option<String>,
    /// The answer sent (the structured response), sent again on a replay.
    pub reply: Value,
}

/// The first time a request ID is seen, or not.
#[derive(Debug, Clone, PartialEq)]
pub enum Begin {
    New,
    /// Seen before: its outcome (`None` while the first one is still running,
    /// or if the daemon stopped in between: never run twice).
    Seen(Option<Finished>),
}

/// The master key Stroma trusts for a person, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityRecord {
    pub user: UserId,
    pub master_key: String,
    pub trust: IdentityTrust,
    /// `first_use`, `sas` or `vouch`.
    pub how: String,
    pub by: Option<UserId>,
}

#[async_trait]
pub trait RequestStore: Send + Sync + fmt::Debug {
    /// The person an encrypted command room belongs to.
    async fn room_owner(&self, room: &str) -> Result<Option<UserId>, String>;
    /// The latest command center of a person (never their Impulse room).
    async fn room_of(&self, user: &UserId) -> Result<Option<String>, String>;
    async fn set_room(&self, room: &str, user: &UserId, by_stroma: bool) -> Result<(), String>;
    /// The latest Impulse room of a person (stroma-16).
    async fn impulse_of(&self, user: &UserId) -> Result<Option<String>, String>;
    /// Records a person's Impulse room (created by Stroma).
    async fn set_impulse(&self, room: &str, user: &UserId) -> Result<(), String>;
    /// Whether a room is an Impulse room.
    async fn is_impulse(&self, room: &str) -> Result<bool, String>;
    async fn begin(&self, r: &Received) -> Result<Begin, String>;
    async fn finish(&self, user: &UserId, request_id: &str, f: &Finished) -> Result<(), String>;
    async fn identity(&self, user: &UserId) -> Result<Option<IdentityRecord>, String>;
    async fn set_identity(&self, rec: &IdentityRecord) -> Result<(), String>;
}

/// Postgres.
#[derive(Debug, Clone)]
pub struct PgRequestStore {
    pool: PgPool,
}

impl PgRequestStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn e(err: sqlx::Error) -> String {
    err.to_string()
}

fn user(s: String) -> Result<UserId, String> {
    UserId::parse(&s).map_err(|e| e.to_string())
}

#[async_trait]
impl RequestStore for PgRequestStore {
    async fn room_owner(&self, room: &str) -> Result<Option<UserId>, String> {
        let row: Option<String> =
            sqlx::query_scalar("SELECT user_id FROM request_rooms WHERE room_id = $1")
                .bind(room)
                .fetch_optional(&self.pool)
                .await
                .map_err(e)?;
        row.map(user).transpose()
    }

    async fn room_of(&self, u: &UserId) -> Result<Option<String>, String> {
        sqlx::query_scalar(
            "SELECT room_id FROM request_rooms WHERE user_id = $1 AND purpose = 'command' ORDER BY created_at DESC LIMIT 1",
        )
        .bind(u.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(e)
    }

    async fn set_room(&self, room: &str, u: &UserId, by_stroma: bool) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO request_rooms (room_id, user_id, created_by) VALUES ($1, $2, $3)
             ON CONFLICT (room_id) DO NOTHING",
        )
        .bind(room)
        .bind(u.as_str())
        .bind(if by_stroma { "stroma" } else { "person" })
        .execute(&self.pool)
        .await
        .map_err(e)?;
        Ok(())
    }

    async fn impulse_of(&self, u: &UserId) -> Result<Option<String>, String> {
        sqlx::query_scalar(
            "SELECT room_id FROM request_rooms WHERE user_id = $1 AND purpose = 'impulse' ORDER BY created_at DESC LIMIT 1",
        )
        .bind(u.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(e)
    }

    async fn set_impulse(&self, room: &str, u: &UserId) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO request_rooms (room_id, user_id, created_by, purpose) VALUES ($1, $2, 'stroma', 'impulse')
             ON CONFLICT (room_id) DO NOTHING",
        )
        .bind(room)
        .bind(u.as_str())
        .execute(&self.pool)
        .await
        .map_err(e)?;
        Ok(())
    }

    async fn is_impulse(&self, room: &str) -> Result<bool, String> {
        let p: Option<String> =
            sqlx::query_scalar("SELECT purpose FROM request_rooms WHERE room_id = $1")
                .bind(room)
                .fetch_optional(&self.pool)
                .await
                .map_err(e)?;
        Ok(p.as_deref() == Some("impulse"))
    }

    async fn begin(&self, r: &Received) -> Result<Begin, String> {
        let inserted = sqlx::query(
            "INSERT INTO request_log (user_id, request_id, event_id, room_id, device_id, action, status)
             VALUES ($1, $2, $3, $4, $5, $6, 'received') ON CONFLICT (user_id, request_id) DO NOTHING",
        )
        .bind(r.user.as_str())
        .bind(&r.request_id)
        .bind(&r.event_id)
        .bind(&r.room_id)
        .bind(r.device.as_deref())
        .bind(r.action.as_deref())
        .execute(&self.pool)
        .await
        .map_err(e)?
        .rows_affected();
        if inserted == 1 {
            return Ok(Begin::New);
        }
        type Row = (
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<Value>,
        );
        let row: Option<Row> = sqlx::query_as(
            "SELECT status, code, reason, call_id, reply FROM request_log WHERE user_id = $1 AND request_id = $2",
        )
        .bind(r.user.as_str())
        .bind(&r.request_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(e)?;
        Ok(Begin::Seen(row.and_then(
            |(status, code, reason, call_id, reply)| {
                (status != "received").then(|| Finished {
                    status,
                    code,
                    reason,
                    call_id,
                    reply: reply.unwrap_or(Value::Null),
                })
            },
        )))
    }

    async fn finish(&self, u: &UserId, request_id: &str, f: &Finished) -> Result<(), String> {
        sqlx::query(
            "UPDATE request_log SET status = $3, code = $4, reason = $5, call_id = $6, reply = $7, updated_at = now()
             WHERE user_id = $1 AND request_id = $2",
        )
        .bind(u.as_str())
        .bind(request_id)
        .bind(&f.status)
        .bind(f.code.as_deref())
        .bind(f.reason.as_deref())
        .bind(f.call_id.as_deref())
        .bind(&f.reply)
        .execute(&self.pool)
        .await
        .map_err(e)?;
        Ok(())
    }

    async fn identity(&self, u: &UserId) -> Result<Option<IdentityRecord>, String> {
        let row: Option<(String, String, String, Option<String>)> = sqlx::query_as(
            "SELECT master_key, trust, how, by_user FROM request_identities WHERE user_id = $1",
        )
        .bind(u.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(e)?;
        row.map(|(master_key, trust, how, by)| {
            Ok(IdentityRecord {
                user: u.clone(),
                master_key,
                trust: if trust == "verified" {
                    IdentityTrust::Verified
                } else {
                    IdentityTrust::Tofu
                },
                how,
                by: by.map(user).transpose()?,
            })
        })
        .transpose()
    }

    async fn set_identity(&self, rec: &IdentityRecord) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO request_identities (user_id, master_key, trust, how, by_user) VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (user_id) DO UPDATE SET master_key = EXCLUDED.master_key, trust = EXCLUDED.trust,
               how = EXCLUDED.how, by_user = EXCLUDED.by_user, updated_at = now()",
        )
        .bind(rec.user.as_str())
        .bind(&rec.master_key)
        .bind(rec.trust.as_str())
        .bind(&rec.how)
        .bind(rec.by.as_ref().map(UserId::as_str))
        .execute(&self.pool)
        .await
        .map_err(e)?;
        Ok(())
    }
}

/// In memory, for tests.
#[derive(Debug, Clone, Default)]
pub struct MemRequestStore {
    inner: Arc<Mutex<Mem>>,
}

#[derive(Debug, Default)]
struct Mem {
    rooms: Vec<(String, UserId)>,
    impulse: Vec<(String, UserId)>,
    log: BTreeMap<(UserId, String), (Received, Option<Finished>)>,
    identities: BTreeMap<UserId, IdentityRecord>,
}

impl MemRequestStore {
    fn with<T>(&self, f: impl FnOnce(&mut Mem) -> T) -> Result<T, String> {
        let mut m = self.inner.lock().map_err(|e| e.to_string())?;
        Ok(f(&mut m))
    }

    /// Every request received (tests).
    pub fn log(&self) -> Vec<(Received, Option<Finished>)> {
        self.with(|m| m.log.values().cloned().collect())
            .unwrap_or_default()
    }
}

#[async_trait]
impl RequestStore for MemRequestStore {
    async fn room_owner(&self, room: &str) -> Result<Option<UserId>, String> {
        self.with(|m| {
            m.rooms
                .iter()
                .chain(m.impulse.iter())
                .find(|(r, _)| r == room)
                .map(|(_, u)| u.clone())
        })
    }

    async fn impulse_of(&self, u: &UserId) -> Result<Option<String>, String> {
        self.with(|m| {
            m.impulse
                .iter()
                .rev()
                .find(|(_, x)| x == u)
                .map(|(r, _)| r.clone())
        })
    }

    async fn set_impulse(&self, room: &str, u: &UserId) -> Result<(), String> {
        self.with(|m| {
            if !m.impulse.iter().any(|(r, _)| r == room) {
                m.impulse.push((room.to_owned(), u.clone()));
            }
        })
    }

    async fn is_impulse(&self, room: &str) -> Result<bool, String> {
        self.with(|m| m.impulse.iter().any(|(r, _)| r == room))
    }

    async fn room_of(&self, u: &UserId) -> Result<Option<String>, String> {
        self.with(|m| {
            m.rooms
                .iter()
                .rev()
                .find(|(_, x)| x == u)
                .map(|(r, _)| r.clone())
        })
    }

    async fn set_room(&self, room: &str, u: &UserId, _by_stroma: bool) -> Result<(), String> {
        self.with(|m| {
            if !m.rooms.iter().any(|(r, _)| r == room) {
                m.rooms.push((room.to_owned(), u.clone()));
            }
        })
    }

    async fn begin(&self, r: &Received) -> Result<Begin, String> {
        self.with(|m| {
            let key = (r.user.clone(), r.request_id.clone());
            match m.log.get(&key) {
                Some((_, f)) => Begin::Seen(f.clone()),
                None => {
                    m.log.insert(key, (r.clone(), None));
                    Begin::New
                }
            }
        })
    }

    async fn finish(&self, u: &UserId, request_id: &str, f: &Finished) -> Result<(), String> {
        self.with(|m| {
            if let Some(entry) = m.log.get_mut(&(u.clone(), request_id.to_owned())) {
                entry.1 = Some(f.clone());
            }
        })
    }

    async fn identity(&self, u: &UserId) -> Result<Option<IdentityRecord>, String> {
        self.with(|m| m.identities.get(u).cloned())
    }

    async fn set_identity(&self, rec: &IdentityRecord) -> Result<(), String> {
        self.with(|m| {
            m.identities.insert(rec.user.clone(), rec.clone());
        })
    }
}
