// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where links, identities, hosts, one-time links and the map of messages are kept: Postgres (the
//! graph store's transactions, a write and its journal entry together) and memory (tests).

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;
use stroma_graph::ports::store::{GraphTx, JournalEntry, StoreError};
use stroma_graph::{NodeKey, UserId};
use stroma_store::PgStore;

/// A place linked to a node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub id: String,
    pub node: NodeKey,
    pub channel: String,
    pub place: String,
    pub place_name: String,
    pub host: Option<String>,
    pub created_place: bool,
    pub created_by: UserId,
    pub call_id: String,
    pub created_at_ms: i64,
    pub ended_at_ms: Option<i64>,
}

impl Link {
    pub fn view(&self) -> Value {
        json!({
            "id": self.id, "node": self.node.as_str(), "channel": self.channel, "place": self.place,
            "place_name": self.place_name, "host": self.host, "created_place": self.created_place,
            "created_by": self.created_by.as_str(), "created_at_ms": self.created_at_ms,
            "ended_at_ms": self.ended_at_ms, "live": self.ended_at_ms.is_none(),
        })
    }
}

/// A person of a service linked to her Matrix account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub platform: String,
    pub external_id: String,
    pub user: UserId,
    pub device_id: String,
    pub name: String,
    pub call_id: String,
    pub created_at_ms: i64,
}

impl Identity {
    pub fn row(&self) -> String {
        row(&self.platform, &self.external_id)
    }

    pub fn view(&self) -> Value {
        json!({
            "platform": self.platform, "external_id": self.external_id, "user": self.user.as_str(),
            "device_id": self.device_id, "name": self.name, "created_at_ms": self.created_at_ms,
        })
    }
}

/// The row a session is sealed for.
pub fn row(platform: &str, external_id: &str) -> String {
    format!("{platform}:{external_id}")
}

/// A session waiting for `identity.bind`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub id: String,
    pub platform: String,
    pub external_id: String,
    pub name: String,
    pub user: UserId,
    pub device_id: String,
    pub session: Vec<u8>,
    pub expires_at_ms: i64,
}

/// A host attached to a node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    pub channel: String,
    pub host: String,
    pub node: NodeKey,
    pub created_by: UserId,
    pub call_id: String,
    pub created_at_ms: i64,
}

/// A one-time link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: String,
    pub channel: String,
    pub data: Value,
    pub expires_at_ms: i64,
    pub used: bool,
}

/// An outside message and its Matrix event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapped {
    pub channel: String,
    pub place: String,
    pub external_id: String,
    pub event_id: String,
    pub room_id: String,
    pub sender: String,
    pub at_ms: i64,
}

/// What the connector asked in the outside service and waits an answer to (oz-confirmations): a held
/// call put to a linked person in her private conversation (`confirm`), or the choices of a message
/// with buttons (`choice`), in a place or in private.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub id: String,
    /// `confirm` or `choice`.
    pub kind: String,
    /// The held call (`confirm`).
    pub call_id: Option<String>,
    pub platform: String,
    pub channel: String,
    /// `` for a private conversation.
    pub place: String,
    /// Who is asked (her outside account); `` for anyone of a place.
    pub external_id: String,
    pub user: Option<UserId>,
    /// The outside message that asked (as [`crate::Adapter::message_key`] reads it), when the service
    /// gives it.
    pub message_key: Option<String>,
    /// The Matrix event a choice answers (a poll, a message with choices) and its room.
    pub room_id: Option<String>,
    pub event_id: Option<String>,
    /// The choices: `{label, value}`.
    pub options: Value,
    /// `device` or `server` (`confirm`).
    pub level: Option<String>,
    /// `open`, then `answered` or `closed`.
    pub state: String,
    pub at_ms: i64,
}

#[async_trait]
pub trait ChannelStore: Send + Sync + fmt::Debug {
    /// Records a question; `false` when that held call was already put to that outside account.
    async fn ask_put(&self, a: &Ask) -> Result<bool, StoreError>;
    /// The open questions of a conversation (a place, or the private one with `external_id`), newest
    /// first; those to anyone of the place too.
    async fn asks_open(
        &self,
        channel: &str,
        place: &str,
        external_id: &str,
    ) -> Result<Vec<Ask>, StoreError>;
    /// The open questions about held calls (to close those decided elsewhere).
    async fn asks_open_calls(&self) -> Result<Vec<Ask>, StoreError>;
    async fn ask_close(&self, id: &str, state: &str) -> Result<(), StoreError>;
    /// The outside messages that asked (their keys, separated by spaces).
    async fn ask_set_key(&self, id: &str, key: &str) -> Result<(), StoreError>;

    async fn link_insert(&self, link: &Link, journal: &JournalEntry) -> Result<(), StoreError>;
    /// Ends a link (`journal`: none when the node was archived: the archive is the call).
    async fn link_end(
        &self,
        id: &str,
        by: &UserId,
        at_ms: i64,
        journal: Option<&JournalEntry>,
    ) -> Result<(), StoreError>;
    async fn link(&self, id: &str) -> Result<Option<Link>, StoreError>;
    async fn live_link_at(&self, channel: &str, place: &str) -> Result<Option<Link>, StoreError>;
    async fn live_links(&self) -> Result<Vec<Link>, StoreError>;

    async fn pending_put(&self, p: &Pending) -> Result<(), StoreError>;
    async fn pending(&self, id: &str) -> Result<Option<Pending>, StoreError>;
    /// Binds (replacing any former identity of this outside account) and forgets the pending session.
    async fn bind(
        &self,
        id: &Identity,
        session: &[u8],
        pending: &str,
        journal: &JournalEntry,
    ) -> Result<(), StoreError>;
    async fn unbind(
        &self,
        platform: &str,
        external_id: &str,
        journal: Option<&JournalEntry>,
    ) -> Result<(), StoreError>;
    async fn identity(
        &self,
        platform: &str,
        external_id: &str,
    ) -> Result<Option<(Identity, Vec<u8>)>, StoreError>;
    async fn identities_of(&self, user: &UserId) -> Result<Vec<Identity>, StoreError>;
    async fn identities_on(&self, platform: &str) -> Result<Vec<Identity>, StoreError>;
    async fn session_update(
        &self,
        platform: &str,
        external_id: &str,
        session: &[u8],
    ) -> Result<(), StoreError>;

    async fn host_attach(&self, h: &Host, journal: &JournalEntry) -> Result<(), StoreError>;
    async fn host_detach(
        &self,
        channel: &str,
        host: &str,
        journal: &JournalEntry,
    ) -> Result<(), StoreError>;
    async fn hosts(&self, channel: &str) -> Result<Vec<Host>, StoreError>;

    async fn token_put(&self, hash: &str, t: &Token) -> Result<(), StoreError>;
    /// The token, marked used (once only); `None` when unknown, used or expired.
    async fn token_take(&self, hash: &str, now_ms: i64) -> Result<Option<Token>, StoreError>;
    async fn token_peek(&self, hash: &str, now_ms: i64) -> Result<Option<Token>, StoreError>;

    async fn map_put(&self, m: &Mapped) -> Result<(), StoreError>;
    async fn map_by_external(
        &self,
        channel: &str,
        place: &str,
        external_id: &str,
    ) -> Result<Option<Mapped>, StoreError>;
    async fn map_by_event(
        &self,
        channel: &str,
        event_id: &str,
    ) -> Result<Option<Mapped>, StoreError>;
    /// The last message of a private conversation written into this room (any channel): where the
    /// agent's answers there go back.
    async fn map_last_private(&self, room_id: &str) -> Result<Option<Mapped>, StoreError>;

    async fn org_set(
        &self,
        platform: &str,
        external_id: &str,
        org: &NodeKey,
    ) -> Result<(), StoreError>;
    async fn org(&self, platform: &str, external_id: &str) -> Result<Option<NodeKey>, StoreError>;

    /// A journal entry alone (channel.admit decides, writes nothing of its own).
    async fn journal(&self, journal: &JournalEntry) -> Result<(), StoreError>;
}

// ---------------------------------------------------------------- memory

#[derive(Debug, Default)]
struct Mem {
    links: Vec<Link>,
    pending: HashMap<String, Pending>,
    identities: HashMap<String, (Identity, Vec<u8>)>,
    hosts: Vec<Host>,
    tokens: HashMap<String, Token>,
    maps: Vec<Mapped>,
    orgs: HashMap<String, NodeKey>,
    journal: Vec<JournalEntry>,
    asks: Vec<Ask>,
}

/// Memory store (tests).
#[derive(Debug, Default, Clone)]
pub struct MemChannelStore(Arc<Mutex<Mem>>);

impl MemChannelStore {
    fn lock(&self) -> std::sync::MutexGuard<'_, Mem> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The journal entries written (tests).
    pub fn journal_entries(&self) -> Vec<JournalEntry> {
        self.lock().journal.clone()
    }
}

#[async_trait]
impl ChannelStore for MemChannelStore {
    async fn ask_put(&self, a: &Ask) -> Result<bool, StoreError> {
        let mut m = self.lock();
        if a.call_id.is_some()
            && m.asks.iter().any(|x| {
                x.call_id == a.call_id && x.platform == a.platform && x.external_id == a.external_id
            })
        {
            return Ok(false);
        }
        m.asks.push(a.clone());
        Ok(true)
    }
    async fn asks_open(
        &self,
        channel: &str,
        place: &str,
        external_id: &str,
    ) -> Result<Vec<Ask>, StoreError> {
        let mut out: Vec<Ask> = self
            .lock()
            .asks
            .iter()
            .filter(|a| {
                a.state == "open"
                    && a.channel == channel
                    && a.place == place
                    && (a.external_id == external_id || a.external_id.is_empty())
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then(b.id.cmp(&a.id)));
        Ok(out)
    }
    async fn asks_open_calls(&self) -> Result<Vec<Ask>, StoreError> {
        Ok(self
            .lock()
            .asks
            .iter()
            .filter(|a| a.state == "open" && a.call_id.is_some())
            .cloned()
            .collect())
    }
    async fn ask_close(&self, id: &str, state: &str) -> Result<(), StoreError> {
        for a in self.lock().asks.iter_mut().filter(|a| a.id == id) {
            a.state = state.to_owned();
        }
        Ok(())
    }
    async fn ask_set_key(&self, id: &str, key: &str) -> Result<(), StoreError> {
        for a in self.lock().asks.iter_mut().filter(|a| a.id == id) {
            a.message_key = Some(key.to_owned());
        }
        Ok(())
    }
    async fn link_insert(&self, link: &Link, journal: &JournalEntry) -> Result<(), StoreError> {
        let mut m = self.lock();
        if m.links
            .iter()
            .any(|l| l.ended_at_ms.is_none() && l.channel == link.channel && l.place == link.place)
        {
            return Err(StoreError::Conflict("this place is already linked".into()));
        }
        m.links.push(link.clone());
        m.journal.push(journal.clone());
        Ok(())
    }
    async fn link_end(
        &self,
        id: &str,
        by: &UserId,
        at_ms: i64,
        journal: Option<&JournalEntry>,
    ) -> Result<(), StoreError> {
        let _ = by;
        let mut m = self.lock();
        if let Some(l) = m
            .links
            .iter_mut()
            .find(|l| l.id == id && l.ended_at_ms.is_none())
        {
            l.ended_at_ms = Some(at_ms);
        }
        if let Some(j) = journal {
            m.journal.push(j.clone());
        }
        Ok(())
    }
    async fn link(&self, id: &str) -> Result<Option<Link>, StoreError> {
        Ok(self.lock().links.iter().find(|l| l.id == id).cloned())
    }
    async fn live_link_at(&self, channel: &str, place: &str) -> Result<Option<Link>, StoreError> {
        Ok(self
            .lock()
            .links
            .iter()
            .find(|l| l.ended_at_ms.is_none() && l.channel == channel && l.place == place)
            .cloned())
    }
    async fn live_links(&self) -> Result<Vec<Link>, StoreError> {
        Ok(self
            .lock()
            .links
            .iter()
            .filter(|l| l.ended_at_ms.is_none())
            .cloned()
            .collect())
    }
    async fn pending_put(&self, p: &Pending) -> Result<(), StoreError> {
        self.lock().pending.insert(p.id.clone(), p.clone());
        Ok(())
    }
    async fn pending(&self, id: &str) -> Result<Option<Pending>, StoreError> {
        Ok(self.lock().pending.get(id).cloned())
    }
    async fn bind(
        &self,
        id: &Identity,
        session: &[u8],
        pending: &str,
        journal: &JournalEntry,
    ) -> Result<(), StoreError> {
        let mut m = self.lock();
        m.identities
            .insert(id.row(), (id.clone(), session.to_vec()));
        m.pending.remove(pending);
        m.journal.push(journal.clone());
        Ok(())
    }
    async fn unbind(
        &self,
        platform: &str,
        external_id: &str,
        journal: Option<&JournalEntry>,
    ) -> Result<(), StoreError> {
        let mut m = self.lock();
        m.identities.remove(&row(platform, external_id));
        if let Some(j) = journal {
            m.journal.push(j.clone());
        }
        Ok(())
    }
    async fn identity(
        &self,
        platform: &str,
        external_id: &str,
    ) -> Result<Option<(Identity, Vec<u8>)>, StoreError> {
        Ok(self
            .lock()
            .identities
            .get(&row(platform, external_id))
            .cloned())
    }
    async fn identities_of(&self, user: &UserId) -> Result<Vec<Identity>, StoreError> {
        Ok(self
            .lock()
            .identities
            .values()
            .filter(|(i, _)| &i.user == user)
            .map(|(i, _)| i.clone())
            .collect())
    }
    async fn identities_on(&self, platform: &str) -> Result<Vec<Identity>, StoreError> {
        Ok(self
            .lock()
            .identities
            .values()
            .filter(|(i, _)| i.platform == platform)
            .map(|(i, _)| i.clone())
            .collect())
    }
    async fn session_update(
        &self,
        platform: &str,
        external_id: &str,
        session: &[u8],
    ) -> Result<(), StoreError> {
        if let Some(e) = self.lock().identities.get_mut(&row(platform, external_id)) {
            e.1 = session.to_vec();
        }
        Ok(())
    }
    async fn host_attach(&self, h: &Host, journal: &JournalEntry) -> Result<(), StoreError> {
        let mut m = self.lock();
        m.hosts
            .retain(|x| !(x.channel == h.channel && x.host == h.host));
        m.hosts.push(h.clone());
        m.journal.push(journal.clone());
        Ok(())
    }
    async fn host_detach(
        &self,
        channel: &str,
        host: &str,
        journal: &JournalEntry,
    ) -> Result<(), StoreError> {
        let mut m = self.lock();
        m.hosts
            .retain(|x| !(x.channel == channel && x.host == host));
        m.journal.push(journal.clone());
        Ok(())
    }
    async fn hosts(&self, channel: &str) -> Result<Vec<Host>, StoreError> {
        Ok(self
            .lock()
            .hosts
            .iter()
            .filter(|h| h.channel == channel)
            .cloned()
            .collect())
    }
    async fn token_put(&self, hash: &str, t: &Token) -> Result<(), StoreError> {
        self.lock().tokens.insert(hash.to_owned(), t.clone());
        Ok(())
    }
    async fn token_take(&self, hash: &str, now_ms: i64) -> Result<Option<Token>, StoreError> {
        let mut m = self.lock();
        match m.tokens.get_mut(hash) {
            Some(t) if !t.used && t.expires_at_ms > now_ms => {
                t.used = true;
                Ok(Some(t.clone()))
            }
            _ => Ok(None),
        }
    }
    async fn token_peek(&self, hash: &str, now_ms: i64) -> Result<Option<Token>, StoreError> {
        Ok(self
            .lock()
            .tokens
            .get(hash)
            .filter(|t| !t.used && t.expires_at_ms > now_ms)
            .cloned())
    }
    async fn map_put(&self, x: &Mapped) -> Result<(), StoreError> {
        let mut m = self.lock();
        if !m
            .maps
            .iter()
            .any(|y| y.channel == x.channel && y.place == x.place && y.external_id == x.external_id)
        {
            m.maps.push(x.clone());
        }
        Ok(())
    }
    async fn map_by_external(
        &self,
        channel: &str,
        place: &str,
        external_id: &str,
    ) -> Result<Option<Mapped>, StoreError> {
        Ok(self
            .lock()
            .maps
            .iter()
            .find(|y| y.channel == channel && y.place == place && y.external_id == external_id)
            .cloned())
    }
    async fn map_by_event(
        &self,
        channel: &str,
        event_id: &str,
    ) -> Result<Option<Mapped>, StoreError> {
        Ok(self
            .lock()
            .maps
            .iter()
            .find(|y| y.channel == channel && y.event_id == event_id)
            .cloned())
    }
    async fn map_last_private(&self, room_id: &str) -> Result<Option<Mapped>, StoreError> {
        Ok(self
            .lock()
            .maps
            .iter()
            .filter(|y| y.place.is_empty() && y.room_id == room_id)
            .max_by_key(|y| y.at_ms)
            .cloned())
    }
    async fn org_set(
        &self,
        platform: &str,
        external_id: &str,
        org: &NodeKey,
    ) -> Result<(), StoreError> {
        self.lock()
            .orgs
            .insert(row(platform, external_id), org.clone());
        Ok(())
    }
    async fn org(&self, platform: &str, external_id: &str) -> Result<Option<NodeKey>, StoreError> {
        Ok(self.lock().orgs.get(&row(platform, external_id)).cloned())
    }
    async fn journal(&self, journal: &JournalEntry) -> Result<(), StoreError> {
        self.lock().journal.push(journal.clone());
        Ok(())
    }
}

// ---------------------------------------------------------------- Postgres

/// Postgres store (the graph store's pool and transactions).
#[derive(Debug, Clone)]
pub struct PgChannelStore {
    store: PgStore,
}

impl PgChannelStore {
    pub fn new(store: PgStore) -> Self {
        Self { store }
    }
}

fn db(e: sqlx::Error) -> StoreError {
    if let Some(d) = e.as_database_error() {
        if matches!(d.code().as_deref(), Some("40P01" | "40001")) {
            return StoreError::Retry(d.message().to_owned());
        }
        if d.code().as_deref() == Some("23505") {
            return StoreError::Conflict(d.message().to_owned());
        }
    }
    StoreError::Backend(e.to_string())
}

fn user(s: String) -> Result<UserId, StoreError> {
    UserId::parse(&s).map_err(|e| StoreError::Backend(format!("a stored user: {e}")))
}

fn key(s: String) -> Result<NodeKey, StoreError> {
    NodeKey::parse(&s).map_err(|e| StoreError::Backend(format!("a stored node: {e}")))
}

const LINK_COLUMNS: &str = "id, node_key, channel, place, place_name, host, created_place, created_by, call_id, created_at_ms, ended_at_ms";

fn link_of(r: &sqlx::postgres::PgRow) -> Result<Link, StoreError> {
    Ok(Link {
        id: r.try_get("id").map_err(db)?,
        node: key(r.try_get("node_key").map_err(db)?)?,
        channel: r.try_get("channel").map_err(db)?,
        place: r.try_get("place").map_err(db)?,
        place_name: r.try_get("place_name").map_err(db)?,
        host: r.try_get("host").map_err(db)?,
        created_place: r.try_get("created_place").map_err(db)?,
        created_by: user(r.try_get("created_by").map_err(db)?)?,
        call_id: r.try_get("call_id").map_err(db)?,
        created_at_ms: r.try_get("created_at_ms").map_err(db)?,
        ended_at_ms: r.try_get("ended_at_ms").map_err(db)?,
    })
}

const IDENTITY_COLUMNS: &str =
    "platform, external_id, user_id, device_id, name, call_id, created_at_ms, session";

fn identity_of(r: &sqlx::postgres::PgRow) -> Result<(Identity, Vec<u8>), StoreError> {
    Ok((
        Identity {
            platform: r.try_get("platform").map_err(db)?,
            external_id: r.try_get("external_id").map_err(db)?,
            user: user(r.try_get("user_id").map_err(db)?)?,
            device_id: r.try_get("device_id").map_err(db)?,
            name: r.try_get("name").map_err(db)?,
            call_id: r.try_get("call_id").map_err(db)?,
            created_at_ms: r.try_get("created_at_ms").map_err(db)?,
        },
        r.try_get("session").map_err(db)?,
    ))
}

fn host_of(r: &sqlx::postgres::PgRow) -> Result<Host, StoreError> {
    Ok(Host {
        channel: r.try_get("channel").map_err(db)?,
        host: r.try_get("host").map_err(db)?,
        node: key(r.try_get("node_key").map_err(db)?)?,
        created_by: user(r.try_get("created_by").map_err(db)?)?,
        call_id: r.try_get("call_id").map_err(db)?,
        created_at_ms: r.try_get("created_at_ms").map_err(db)?,
    })
}

fn mapped_of(r: &sqlx::postgres::PgRow) -> Result<Mapped, StoreError> {
    Ok(Mapped {
        channel: r.try_get("channel").map_err(db)?,
        place: r.try_get("place").map_err(db)?,
        external_id: r.try_get("external_id").map_err(db)?,
        event_id: r.try_get("event_id").map_err(db)?,
        room_id: r.try_get("room_id").map_err(db)?,
        sender: r.try_get("sender").map_err(db)?,
        at_ms: r.try_get("at_ms").map_err(db)?,
    })
}

fn token_of(r: &sqlx::postgres::PgRow) -> Result<Token, StoreError> {
    let used: Option<i64> = r.try_get("used_at_ms").map_err(db)?;
    let data: sqlx::types::Json<Value> = r.try_get("data").map_err(db)?;
    Ok(Token {
        kind: r.try_get("kind").map_err(db)?,
        channel: r.try_get("channel").map_err(db)?,
        data: data.0,
        expires_at_ms: r.try_get("expires_at_ms").map_err(db)?,
        used: used.is_some(),
    })
}

const ASK_COLUMNS: &str = "id, kind, call_id, platform, channel, place, external_id, user_id, message_key, room_id, event_id, options, level, state, at_ms";

fn ask_of(r: &sqlx::postgres::PgRow) -> Result<Ask, StoreError> {
    let u: Option<String> = r.try_get("user_id").map_err(db)?;
    Ok(Ask {
        id: r.try_get("id").map_err(db)?,
        kind: r.try_get("kind").map_err(db)?,
        call_id: r.try_get("call_id").map_err(db)?,
        platform: r.try_get("platform").map_err(db)?,
        channel: r.try_get("channel").map_err(db)?,
        place: r.try_get("place").map_err(db)?,
        external_id: r.try_get("external_id").map_err(db)?,
        user: u.map(user).transpose()?,
        message_key: r.try_get("message_key").map_err(db)?,
        room_id: r.try_get("room_id").map_err(db)?,
        event_id: r.try_get("event_id").map_err(db)?,
        options: r.try_get("options").map_err(db)?,
        level: r.try_get("level").map_err(db)?,
        state: r.try_get("state").map_err(db)?,
        at_ms: r.try_get("at_ms").map_err(db)?,
    })
}

#[async_trait]
impl ChannelStore for PgChannelStore {
    async fn ask_put(&self, a: &Ask) -> Result<bool, StoreError> {
        let done = sqlx::query(
            "INSERT INTO channel_asks (id, kind, call_id, platform, channel, place, external_id, user_id, message_key,
               room_id, event_id, options, level, state, at_ms)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15) ON CONFLICT DO NOTHING",
        )
        .bind(&a.id)
        .bind(&a.kind)
        .bind(&a.call_id)
        .bind(&a.platform)
        .bind(&a.channel)
        .bind(&a.place)
        .bind(&a.external_id)
        .bind(a.user.as_ref().map(UserId::as_str))
        .bind(&a.message_key)
        .bind(&a.room_id)
        .bind(&a.event_id)
        .bind(&a.options)
        .bind(&a.level)
        .bind(&a.state)
        .bind(a.at_ms)
        .execute(self.store.pool())
        .await
        .map_err(db)?;
        Ok(done.rows_affected() > 0)
    }

    async fn asks_open(
        &self,
        channel: &str,
        place: &str,
        external_id: &str,
    ) -> Result<Vec<Ask>, StoreError> {
        let sql = format!(
            "SELECT {ASK_COLUMNS} FROM channel_asks WHERE state = 'open' AND channel = $1 AND place = $2
               AND (external_id = $3 OR external_id = '') ORDER BY at_ms DESC, id DESC LIMIT 50"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(channel)
            .bind(place)
            .bind(external_id)
            .fetch_all(self.store.pool())
            .await
            .map_err(db)?;
        rows.iter().map(ask_of).collect()
    }

    async fn asks_open_calls(&self) -> Result<Vec<Ask>, StoreError> {
        let sql = format!(
            "SELECT {ASK_COLUMNS} FROM channel_asks WHERE state = 'open' AND call_id IS NOT NULL ORDER BY at_ms LIMIT 500"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_all(self.store.pool())
            .await
            .map_err(db)?;
        rows.iter().map(ask_of).collect()
    }

    async fn ask_close(&self, id: &str, state: &str) -> Result<(), StoreError> {
        sqlx::query("UPDATE channel_asks SET state = $2 WHERE id = $1")
            .bind(id)
            .bind(state)
            .execute(self.store.pool())
            .await
            .map_err(db)?;
        Ok(())
    }

    async fn ask_set_key(&self, id: &str, key: &str) -> Result<(), StoreError> {
        sqlx::query("UPDATE channel_asks SET message_key = $2 WHERE id = $1")
            .bind(id)
            .bind(key)
            .execute(self.store.pool())
            .await
            .map_err(db)?;
        Ok(())
    }
    async fn link_insert(&self, l: &Link, journal: &JournalEntry) -> Result<(), StoreError> {
        let mut tx = self.store.begin_pg().await?;
        sqlx::query(
            "INSERT INTO channel_links (id, node_key, channel, place, place_name, host, created_place, created_by, call_id, created_at_ms)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(&l.id)
        .bind(l.node.as_str())
        .bind(&l.channel)
        .bind(&l.place)
        .bind(&l.place_name)
        .bind(l.host.as_deref())
        .bind(l.created_place)
        .bind(l.created_by.as_str())
        .bind(&l.call_id)
        .bind(l.created_at_ms)
        .execute(&mut *tx.conn())
        .await
        .map_err(db)?;
        tx.journal(journal).await?;
        tx.commit_pg().await
    }

    async fn link_end(
        &self,
        id: &str,
        by: &UserId,
        at_ms: i64,
        journal: Option<&JournalEntry>,
    ) -> Result<(), StoreError> {
        let mut tx = self.store.begin_pg().await?;
        sqlx::query("UPDATE channel_links SET ended_at_ms = $2, ended_by = $3 WHERE id = $1 AND ended_at_ms IS NULL")
            .bind(id)
            .bind(at_ms)
            .bind(by.as_str())
            .execute(&mut *tx.conn())
            .await
            .map_err(db)?;
        if let Some(j) = journal {
            tx.journal(j).await?;
        }
        tx.commit_pg().await
    }

    async fn link(&self, id: &str) -> Result<Option<Link>, StoreError> {
        let sql = format!("SELECT {LINK_COLUMNS} FROM channel_links WHERE id = $1");
        let r = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(self.store.pool())
            .await
            .map_err(db)?;
        r.as_ref().map(link_of).transpose()
    }

    async fn live_link_at(&self, channel: &str, place: &str) -> Result<Option<Link>, StoreError> {
        let sql = format!(
            "SELECT {LINK_COLUMNS} FROM channel_links WHERE channel = $1 AND place = $2 AND ended_at_ms IS NULL"
        );
        let r = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(channel)
            .bind(place)
            .fetch_optional(self.store.pool())
            .await
            .map_err(db)?;
        r.as_ref().map(link_of).transpose()
    }

    async fn live_links(&self) -> Result<Vec<Link>, StoreError> {
        let sql = format!(
            "SELECT {LINK_COLUMNS} FROM channel_links WHERE ended_at_ms IS NULL ORDER BY created_at_ms"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_all(self.store.pool())
            .await
            .map_err(db)?;
        rows.iter().map(link_of).collect()
    }

    async fn pending_put(&self, p: &Pending) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM channel_pending WHERE expires_at_ms < $1")
            .bind(p.expires_at_ms - 3_600_000)
            .execute(self.store.pool())
            .await
            .map_err(db)?;
        sqlx::query(
            "INSERT INTO channel_pending (id, platform, external_id, name, user_id, device_id, session, expires_at_ms)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(&p.id)
        .bind(&p.platform)
        .bind(&p.external_id)
        .bind(&p.name)
        .bind(p.user.as_str())
        .bind(&p.device_id)
        .bind(&p.session)
        .bind(p.expires_at_ms)
        .execute(self.store.pool())
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn pending(&self, id: &str) -> Result<Option<Pending>, StoreError> {
        let r = sqlx::query(
            "SELECT id, platform, external_id, name, user_id, device_id, session, expires_at_ms FROM channel_pending WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(self.store.pool())
        .await
        .map_err(db)?;
        let Some(r) = r else { return Ok(None) };
        Ok(Some(Pending {
            id: r.try_get("id").map_err(db)?,
            platform: r.try_get("platform").map_err(db)?,
            external_id: r.try_get("external_id").map_err(db)?,
            name: r.try_get("name").map_err(db)?,
            user: user(r.try_get("user_id").map_err(db)?)?,
            device_id: r.try_get("device_id").map_err(db)?,
            session: r.try_get("session").map_err(db)?,
            expires_at_ms: r.try_get("expires_at_ms").map_err(db)?,
        }))
    }

    async fn bind(
        &self,
        i: &Identity,
        session: &[u8],
        pending: &str,
        journal: &JournalEntry,
    ) -> Result<(), StoreError> {
        let mut tx = self.store.begin_pg().await?;
        sqlx::query(
            "INSERT INTO channel_identities (platform, external_id, user_id, device_id, session, name, call_id, created_at_ms)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (platform, external_id) DO UPDATE SET user_id = EXCLUDED.user_id, device_id = EXCLUDED.device_id,
               session = EXCLUDED.session, name = EXCLUDED.name, call_id = EXCLUDED.call_id, created_at_ms = EXCLUDED.created_at_ms",
        )
        .bind(&i.platform)
        .bind(&i.external_id)
        .bind(i.user.as_str())
        .bind(&i.device_id)
        .bind(session)
        .bind(&i.name)
        .bind(&i.call_id)
        .bind(i.created_at_ms)
        .execute(&mut *tx.conn())
        .await
        .map_err(db)?;
        sqlx::query("DELETE FROM channel_pending WHERE id = $1")
            .bind(pending)
            .execute(&mut *tx.conn())
            .await
            .map_err(db)?;
        tx.journal(journal).await?;
        tx.commit_pg().await
    }

    async fn unbind(
        &self,
        platform: &str,
        external_id: &str,
        journal: Option<&JournalEntry>,
    ) -> Result<(), StoreError> {
        let mut tx = self.store.begin_pg().await?;
        sqlx::query("DELETE FROM channel_identities WHERE platform = $1 AND external_id = $2")
            .bind(platform)
            .bind(external_id)
            .execute(&mut *tx.conn())
            .await
            .map_err(db)?;
        if let Some(j) = journal {
            tx.journal(j).await?;
        }
        tx.commit_pg().await
    }

    async fn identity(
        &self,
        platform: &str,
        external_id: &str,
    ) -> Result<Option<(Identity, Vec<u8>)>, StoreError> {
        let sql = format!(
            "SELECT {IDENTITY_COLUMNS} FROM channel_identities WHERE platform = $1 AND external_id = $2"
        );
        let r = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(platform)
            .bind(external_id)
            .fetch_optional(self.store.pool())
            .await
            .map_err(db)?;
        r.as_ref().map(identity_of).transpose()
    }

    async fn identities_of(&self, u: &UserId) -> Result<Vec<Identity>, StoreError> {
        let sql = format!(
            "SELECT {IDENTITY_COLUMNS} FROM channel_identities WHERE user_id = $1 ORDER BY created_at_ms"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(u.as_str())
            .fetch_all(self.store.pool())
            .await
            .map_err(db)?;
        rows.iter()
            .map(|r| identity_of(r).map(|(i, _)| i))
            .collect()
    }

    async fn identities_on(&self, platform: &str) -> Result<Vec<Identity>, StoreError> {
        let sql = format!("SELECT {IDENTITY_COLUMNS} FROM channel_identities WHERE platform = $1");
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(platform)
            .fetch_all(self.store.pool())
            .await
            .map_err(db)?;
        rows.iter()
            .map(|r| identity_of(r).map(|(i, _)| i))
            .collect()
    }

    async fn session_update(
        &self,
        platform: &str,
        external_id: &str,
        session: &[u8],
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE channel_identities SET session = $3 WHERE platform = $1 AND external_id = $2",
        )
        .bind(platform)
        .bind(external_id)
        .bind(session)
        .execute(self.store.pool())
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn host_attach(&self, h: &Host, journal: &JournalEntry) -> Result<(), StoreError> {
        let mut tx = self.store.begin_pg().await?;
        sqlx::query(
            "INSERT INTO channel_hosts (channel, host, node_key, created_by, call_id, created_at_ms) VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (channel, host) DO UPDATE SET node_key = EXCLUDED.node_key, created_by = EXCLUDED.created_by,
               call_id = EXCLUDED.call_id, created_at_ms = EXCLUDED.created_at_ms",
        )
        .bind(&h.channel)
        .bind(&h.host)
        .bind(h.node.as_str())
        .bind(h.created_by.as_str())
        .bind(&h.call_id)
        .bind(h.created_at_ms)
        .execute(&mut *tx.conn())
        .await
        .map_err(db)?;
        tx.journal(journal).await?;
        tx.commit_pg().await
    }

    async fn host_detach(
        &self,
        channel: &str,
        host: &str,
        journal: &JournalEntry,
    ) -> Result<(), StoreError> {
        let mut tx = self.store.begin_pg().await?;
        sqlx::query("DELETE FROM channel_hosts WHERE channel = $1 AND host = $2")
            .bind(channel)
            .bind(host)
            .execute(&mut *tx.conn())
            .await
            .map_err(db)?;
        tx.journal(journal).await?;
        tx.commit_pg().await
    }

    async fn hosts(&self, channel: &str) -> Result<Vec<Host>, StoreError> {
        let rows = sqlx::query(
            "SELECT channel, host, node_key, created_by, call_id, created_at_ms FROM channel_hosts WHERE channel = $1 ORDER BY created_at_ms",
        )
        .bind(channel)
        .fetch_all(self.store.pool())
        .await
        .map_err(db)?;
        rows.iter().map(host_of).collect()
    }

    async fn token_put(&self, hash: &str, t: &Token) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM channel_tokens WHERE expires_at_ms < $1")
            .bind(t.expires_at_ms - 86_400_000)
            .execute(self.store.pool())
            .await
            .map_err(db)?;
        sqlx::query("INSERT INTO channel_tokens (hash, kind, channel, data, expires_at_ms) VALUES ($1, $2, $3, $4, $5)")
            .bind(hash)
            .bind(&t.kind)
            .bind(&t.channel)
            .bind(sqlx::types::Json(&t.data))
            .bind(t.expires_at_ms)
            .execute(self.store.pool())
            .await
            .map_err(db)?;
        Ok(())
    }

    async fn token_take(&self, hash: &str, now_ms: i64) -> Result<Option<Token>, StoreError> {
        let r = sqlx::query(
            "UPDATE channel_tokens SET used_at_ms = $2 WHERE hash = $1 AND used_at_ms IS NULL AND expires_at_ms > $2
             RETURNING kind, channel, data, expires_at_ms, NULL::bigint AS used_at_ms",
        )
        .bind(hash)
        .bind(now_ms)
        .fetch_optional(self.store.pool())
        .await
        .map_err(db)?;
        r.as_ref().map(token_of).transpose()
    }

    async fn token_peek(&self, hash: &str, now_ms: i64) -> Result<Option<Token>, StoreError> {
        let r = sqlx::query(
            "SELECT kind, channel, data, expires_at_ms, used_at_ms FROM channel_tokens WHERE hash = $1 AND used_at_ms IS NULL AND expires_at_ms > $2",
        )
        .bind(hash)
        .bind(now_ms)
        .fetch_optional(self.store.pool())
        .await
        .map_err(db)?;
        r.as_ref().map(token_of).transpose()
    }

    async fn map_put(&self, m: &Mapped) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO channel_messages (channel, place, external_id, event_id, room_id, sender, at_ms) VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (channel, place, external_id) DO NOTHING",
        )
        .bind(&m.channel)
        .bind(&m.place)
        .bind(&m.external_id)
        .bind(&m.event_id)
        .bind(&m.room_id)
        .bind(&m.sender)
        .bind(m.at_ms)
        .execute(self.store.pool())
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn map_by_external(
        &self,
        channel: &str,
        place: &str,
        external_id: &str,
    ) -> Result<Option<Mapped>, StoreError> {
        let r = sqlx::query(
            "SELECT channel, place, external_id, event_id, room_id, sender, at_ms FROM channel_messages WHERE channel = $1 AND place = $2 AND external_id = $3",
        )
        .bind(channel)
        .bind(place)
        .bind(external_id)
        .fetch_optional(self.store.pool())
        .await
        .map_err(db)?;
        r.as_ref().map(mapped_of).transpose()
    }

    async fn map_by_event(
        &self,
        channel: &str,
        event_id: &str,
    ) -> Result<Option<Mapped>, StoreError> {
        let r = sqlx::query(
            "SELECT channel, place, external_id, event_id, room_id, sender, at_ms FROM channel_messages WHERE channel = $1 AND event_id = $2 LIMIT 1",
        )
        .bind(channel)
        .bind(event_id)
        .fetch_optional(self.store.pool())
        .await
        .map_err(db)?;
        r.as_ref().map(mapped_of).transpose()
    }

    async fn map_last_private(&self, room_id: &str) -> Result<Option<Mapped>, StoreError> {
        let r = sqlx::query(
            "SELECT channel, place, external_id, event_id, room_id, sender, at_ms FROM channel_messages WHERE place = '' AND room_id = $1 ORDER BY at_ms DESC LIMIT 1",
        )
        .bind(room_id)
        .fetch_optional(self.store.pool())
        .await
        .map_err(db)?;
        r.as_ref().map(mapped_of).transpose()
    }

    async fn org_set(
        &self,
        platform: &str,
        external_id: &str,
        org: &NodeKey,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO channel_private (platform, external_id, org_key) VALUES ($1, $2, $3)
             ON CONFLICT (platform, external_id) DO UPDATE SET org_key = EXCLUDED.org_key",
        )
        .bind(platform)
        .bind(external_id)
        .bind(org.as_str())
        .execute(self.store.pool())
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn org(&self, platform: &str, external_id: &str) -> Result<Option<NodeKey>, StoreError> {
        let r: Option<(String,)> = sqlx::query_as(
            "SELECT org_key FROM channel_private WHERE platform = $1 AND external_id = $2",
        )
        .bind(platform)
        .bind(external_id)
        .fetch_optional(self.store.pool())
        .await
        .map_err(db)?;
        r.map(|(k,)| key(k)).transpose()
    }

    async fn journal(&self, journal: &JournalEntry) -> Result<(), StoreError> {
        let mut tx = self.store.begin_pg().await?;
        tx.journal(journal).await?;
        tx.commit_pg().await
    }
}

/// Queries of the graph and roles that the connector needs and the ports do not give: nodes of a
/// person (by her roles), the first level under a root.
#[derive(Debug, Clone)]
pub struct PgGraphQueries {
    store: PgStore,
}

impl PgGraphQueries {
    pub fn new(store: PgStore) -> Self {
        Self { store }
    }
}

#[async_trait]
impl crate::ports::GraphQueries for PgGraphQueries {
    async fn nodes_with_role(
        &self,
        user: &UserId,
        roles: &[String],
    ) -> Result<Vec<NodeKey>, StoreError> {
        // The nodes where she holds one of these roles, and every node below them (rights flow down; the
        // Authorizer checks each one afterwards).
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT x.k FROM (
               SELECT g.node AS k FROM role_grants g WHERE g.subject = $1 AND g.role = ANY($2)
               UNION
               SELECT a.node AS k FROM role_grants g JOIN ancestors a ON a.ancestor = g.node
                WHERE g.subject = $1 AND g.role = ANY($2)
             ) x JOIN nodes n ON n.key = x.k WHERE NOT n.archived ORDER BY n.created_at DESC, n.key LIMIT 1000",
        )
        .bind(user.as_str())
        .bind(roles)
        .fetch_all(self.store.pool())
        .await
        .map_err(db)?;
        rows.into_iter().map(|(k,)| key(k)).collect()
    }

    async fn owned_of_kind(&self, user: &UserId, kind: &str) -> Result<Vec<NodeKey>, StoreError> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT n.key FROM role_grants g JOIN nodes n ON n.key = g.node
              WHERE g.subject = $1 AND g.role = 'owner' AND n.kind = $2 AND NOT n.archived ORDER BY n.created_at",
        )
        .bind(user.as_str())
        .bind(kind)
        .fetch_all(self.store.pool())
        .await
        .map_err(db)?;
        rows.into_iter().map(|(k,)| key(k)).collect()
    }

    async fn ever_owned_of_kind(&self, user: &UserId, kind: &str) -> Result<bool, StoreError> {
        let r: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM role_grants g JOIN nodes n ON n.key = g.node
              WHERE g.subject = $1 AND g.role = 'owner' AND n.kind = $2 LIMIT 1",
        )
        .bind(user.as_str())
        .bind(kind)
        .fetch_optional(self.store.pool())
        .await
        .map_err(db)?;
        Ok(r.is_some())
    }

    async fn visibility(&self, node: &NodeKey) -> Result<Option<String>, StoreError> {
        let r: Option<(String,)> =
            sqlx::query_as("SELECT visibility FROM node_visibility WHERE node = $1")
                .bind(node.as_str())
                .fetch_optional(self.store.pool())
                .await
                .map_err(db)?;
        Ok(r.map(|(v,)| v))
    }
}
