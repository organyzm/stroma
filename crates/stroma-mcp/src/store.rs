// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where delegations, registered agents and the OAuth clients of the MCP
//! server live: Postgres in the daemon (migration `0016_agents` of
//! stroma-store, each write with its journal entry in one transaction of the
//! graph store), memory in tests.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::Value;
use sqlx::Row;
use stroma_graph::ports::store::{GraphTx, JournalEntry, StoreError};
use stroma_graph::{NodeKey, UserId};
use stroma_store::PgStore;

use crate::delegation::Delegation;

/// An OAuth client of the MCP server (registered dynamically, public: PKCE).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthClient {
    pub client_id: String,
    pub name: Option<String>,
    pub redirect_uris: Vec<String>,
    pub created_at_ms: i64,
}

/// A refresh token, as stored (its hash only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshRecord {
    pub token_hash: String,
    pub client_id: String,
    pub account: UserId,
    pub resource: String,
    pub scope: String,
    pub expires_at_ms: i64,
}

#[async_trait]
pub trait McpStore: Send + Sync + fmt::Debug {
    /// Records a delegation and journals its call, in one transaction.
    async fn grant(&self, d: &Delegation, journal: &JournalEntry) -> Result<(), StoreError>;
    /// Revokes delegations (by id) and journals the call.
    async fn revoke(
        &self,
        ids: &[String],
        by: &UserId,
        at_ms: i64,
        journal: &JournalEntry,
    ) -> Result<(), StoreError>;
    async fn delegation(&self, id: &str) -> Result<Option<Delegation>, StoreError>;
    /// Every delegation (live or not) from `delegator` to `agent`.
    async fn delegations_between(
        &self,
        delegator: &UserId,
        agent: &UserId,
    ) -> Result<Vec<Delegation>, StoreError>;
    /// Every delegation (live or not) to `agent`.
    async fn delegations_to(&self, agent: &UserId) -> Result<Vec<Delegation>, StoreError>;
    /// Every delegation (live or not) from `delegator`.
    async fn delegations_from(&self, delegator: &UserId) -> Result<Vec<Delegation>, StoreError>;

    async fn register_agent(
        &self,
        user: &UserId,
        at_ms: i64,
        journal: &JournalEntry,
    ) -> Result<(), StoreError>;
    /// Forgets a registered agent and revokes every delegation to it.
    async fn unregister_agent(
        &self,
        user: &UserId,
        at_ms: i64,
        journal: &JournalEntry,
    ) -> Result<(), StoreError>;
    async fn registered_agent(&self, user: &UserId) -> Result<bool, StoreError>;

    async fn put_client(&self, c: &OAuthClient) -> Result<(), StoreError>;
    async fn client(&self, client_id: &str) -> Result<Option<OAuthClient>, StoreError>;
    async fn put_refresh(&self, r: &RefreshRecord) -> Result<(), StoreError>;
    /// Uses a refresh token once: the record if it was valid and unused (it is
    /// then marked used), else `None`.
    async fn take_refresh(
        &self,
        token_hash: &str,
        now_ms: i64,
    ) -> Result<Option<RefreshRecord>, StoreError>;
}

#[derive(Debug, Default)]
struct Mem {
    delegations: BTreeMap<String, Delegation>,
    agents: BTreeMap<UserId, i64>,
    clients: BTreeMap<String, OAuthClient>,
    refresh: BTreeMap<String, (RefreshRecord, bool)>,
    journal: Vec<JournalEntry>,
}

/// Memory, for tests.
#[derive(Debug, Clone, Default)]
pub struct MemMcpStore {
    inner: Arc<Mutex<Mem>>,
}

impl MemMcpStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Mem> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The journal entries written with the store's writes.
    pub fn journal(&self) -> Vec<JournalEntry> {
        self.lock().journal.clone()
    }
}

#[async_trait]
impl McpStore for MemMcpStore {
    async fn grant(&self, d: &Delegation, journal: &JournalEntry) -> Result<(), StoreError> {
        let mut m = self.lock();
        m.delegations.insert(d.id.clone(), d.clone());
        m.journal.push(journal.clone());
        Ok(())
    }

    async fn revoke(
        &self,
        ids: &[String],
        by: &UserId,
        at_ms: i64,
        journal: &JournalEntry,
    ) -> Result<(), StoreError> {
        let mut m = self.lock();
        for id in ids {
            if let Some(d) = m.delegations.get_mut(id)
                && d.revoked_at_ms.is_none()
            {
                d.revoked_at_ms = Some(at_ms);
                d.revoked_by = Some(by.clone());
            }
        }
        m.journal.push(journal.clone());
        Ok(())
    }

    async fn delegation(&self, id: &str) -> Result<Option<Delegation>, StoreError> {
        Ok(self.lock().delegations.get(id).cloned())
    }

    async fn delegations_between(
        &self,
        delegator: &UserId,
        agent: &UserId,
    ) -> Result<Vec<Delegation>, StoreError> {
        Ok(self
            .lock()
            .delegations
            .values()
            .filter(|d| &d.delegator == delegator && &d.agent == agent)
            .cloned()
            .collect())
    }

    async fn delegations_to(&self, agent: &UserId) -> Result<Vec<Delegation>, StoreError> {
        Ok(self
            .lock()
            .delegations
            .values()
            .filter(|d| &d.agent == agent)
            .cloned()
            .collect())
    }

    async fn delegations_from(&self, delegator: &UserId) -> Result<Vec<Delegation>, StoreError> {
        Ok(self
            .lock()
            .delegations
            .values()
            .filter(|d| &d.delegator == delegator)
            .cloned()
            .collect())
    }

    async fn register_agent(
        &self,
        user: &UserId,
        at_ms: i64,
        journal: &JournalEntry,
    ) -> Result<(), StoreError> {
        let mut m = self.lock();
        m.agents.entry(user.clone()).or_insert(at_ms);
        m.journal.push(journal.clone());
        Ok(())
    }

    async fn unregister_agent(
        &self,
        user: &UserId,
        at_ms: i64,
        journal: &JournalEntry,
    ) -> Result<(), StoreError> {
        let mut m = self.lock();
        m.agents.remove(user);
        for d in m.delegations.values_mut() {
            if &d.agent == user && d.revoked_at_ms.is_none() {
                d.revoked_at_ms = Some(at_ms);
                d.revoked_by = Some(user.clone());
            }
        }
        m.journal.push(journal.clone());
        Ok(())
    }

    async fn registered_agent(&self, user: &UserId) -> Result<bool, StoreError> {
        Ok(self.lock().agents.contains_key(user))
    }

    async fn put_client(&self, c: &OAuthClient) -> Result<(), StoreError> {
        self.lock().clients.insert(c.client_id.clone(), c.clone());
        Ok(())
    }

    async fn client(&self, client_id: &str) -> Result<Option<OAuthClient>, StoreError> {
        Ok(self.lock().clients.get(client_id).cloned())
    }

    async fn put_refresh(&self, r: &RefreshRecord) -> Result<(), StoreError> {
        self.lock()
            .refresh
            .insert(r.token_hash.clone(), (r.clone(), false));
        Ok(())
    }

    async fn take_refresh(
        &self,
        token_hash: &str,
        now_ms: i64,
    ) -> Result<Option<RefreshRecord>, StoreError> {
        let mut m = self.lock();
        match m.refresh.get_mut(token_hash) {
            Some((r, used)) if !*used && r.expires_at_ms > now_ms => {
                *used = true;
                Ok(Some(r.clone()))
            }
            _ => Ok(None),
        }
    }
}

/// Postgres (tables of migration `0016_agents`).
#[derive(Debug, Clone)]
pub struct PgMcpStore {
    store: PgStore,
}

impl PgMcpStore {
    pub fn new(store: PgStore) -> Self {
        Self { store }
    }
}

fn db(e: sqlx::Error) -> StoreError {
    if let Some(d) = e.as_database_error()
        && matches!(d.code().as_deref(), Some("40P01" | "40001"))
    {
        return StoreError::Retry(d.message().to_owned());
    }
    StoreError::Backend(e.to_string())
}

fn decode(what: &str, e: impl fmt::Display) -> StoreError {
    StoreError::Backend(format!("cannot decode {what}: {e}"))
}

const DELEGATION_COLUMNS: &str = "id, delegator, agent, node_key, actions, note, created_at_ms, expires_at_ms, \
     revoked_at_ms, revoked_by, call_id";

fn delegation_of(r: &sqlx::postgres::PgRow) -> Result<Delegation, StoreError> {
    let user = |c: &str| -> Result<UserId, StoreError> {
        let s: String = r.try_get(c).map_err(db)?;
        UserId::parse(&s).map_err(|e| decode(c, e))
    };
    let node: String = r.try_get("node_key").map_err(db)?;
    let actions: Value = r.try_get("actions").map_err(db)?;
    let revoked_by: Option<String> = r.try_get("revoked_by").map_err(db)?;
    Ok(Delegation {
        id: r.try_get("id").map_err(db)?,
        delegator: user("delegator")?,
        agent: user("agent")?,
        node: NodeKey::parse(&node).map_err(|e| decode("node_key", e))?,
        actions: serde_json::from_value(actions).map_err(|e| decode("actions", e))?,
        note: r.try_get("note").map_err(db)?,
        created_at_ms: r.try_get("created_at_ms").map_err(db)?,
        expires_at_ms: r.try_get("expires_at_ms").map_err(db)?,
        revoked_at_ms: r.try_get("revoked_at_ms").map_err(db)?,
        revoked_by: revoked_by
            .map(|u| UserId::parse(&u).map_err(|e| decode("revoked_by", e)))
            .transpose()?,
        call_id: r.try_get("call_id").map_err(db)?,
    })
}

impl PgMcpStore {
    async fn select(
        &self,
        filter: &str,
        a: &str,
        b: Option<&str>,
    ) -> Result<Vec<Delegation>, StoreError> {
        let sql = format!(
            "SELECT {DELEGATION_COLUMNS} FROM delegations WHERE {filter} ORDER BY created_at_ms"
        );
        // The filter is one of this file's constants: never user input.
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(a);
        if let Some(b) = b {
            q = q.bind(b);
        }
        let rows = q.fetch_all(self.store.pool()).await.map_err(db)?;
        rows.iter().map(delegation_of).collect()
    }
}

#[async_trait]
impl McpStore for PgMcpStore {
    async fn grant(&self, d: &Delegation, journal: &JournalEntry) -> Result<(), StoreError> {
        let mut tx = self.store.begin_pg().await?;
        sqlx::query(
            "INSERT INTO delegations (id, delegator, agent, node_key, actions, note, created_at_ms, expires_at_ms, call_id)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(&d.id)
        .bind(d.delegator.as_str())
        .bind(d.agent.as_str())
        .bind(d.node.as_str())
        .bind(serde_json::to_value(&d.actions).unwrap_or(Value::Null))
        .bind(d.note.as_deref())
        .bind(d.created_at_ms)
        .bind(d.expires_at_ms)
        .bind(&d.call_id)
        .execute(&mut *tx.conn())
        .await
        .map_err(db)?;
        tx.journal(journal).await?;
        tx.commit_pg().await
    }

    async fn revoke(
        &self,
        ids: &[String],
        by: &UserId,
        at_ms: i64,
        journal: &JournalEntry,
    ) -> Result<(), StoreError> {
        let mut tx = self.store.begin_pg().await?;
        sqlx::query(
            "UPDATE delegations SET revoked_at_ms = $2, revoked_by = $3 WHERE id = ANY($1) AND revoked_at_ms IS NULL",
        )
        .bind(ids)
        .bind(at_ms)
        .bind(by.as_str())
        .execute(&mut *tx.conn())
        .await
        .map_err(db)?;
        tx.journal(journal).await?;
        tx.commit_pg().await
    }

    async fn delegation(&self, id: &str) -> Result<Option<Delegation>, StoreError> {
        Ok(self.select("id = $1", id, None).await?.into_iter().next())
    }

    async fn delegations_between(
        &self,
        delegator: &UserId,
        agent: &UserId,
    ) -> Result<Vec<Delegation>, StoreError> {
        self.select(
            "delegator = $1 AND agent = $2",
            delegator.as_str(),
            Some(agent.as_str()),
        )
        .await
    }

    async fn delegations_to(&self, agent: &UserId) -> Result<Vec<Delegation>, StoreError> {
        self.select("agent = $1", agent.as_str(), None).await
    }

    async fn delegations_from(&self, delegator: &UserId) -> Result<Vec<Delegation>, StoreError> {
        self.select("delegator = $1", delegator.as_str(), None)
            .await
    }

    async fn register_agent(
        &self,
        user: &UserId,
        at_ms: i64,
        journal: &JournalEntry,
    ) -> Result<(), StoreError> {
        let mut tx = self.store.begin_pg().await?;
        sqlx::query(
            "INSERT INTO agents (user_id, how, call_id, at_ms) VALUES ($1, 'registered', $2, $3)
             ON CONFLICT (user_id) DO NOTHING",
        )
        .bind(user.as_str())
        .bind(&journal.call_id)
        .bind(at_ms)
        .execute(&mut *tx.conn())
        .await
        .map_err(db)?;
        tx.journal(journal).await?;
        tx.commit_pg().await
    }

    async fn unregister_agent(
        &self,
        user: &UserId,
        at_ms: i64,
        journal: &JournalEntry,
    ) -> Result<(), StoreError> {
        let mut tx = self.store.begin_pg().await?;
        sqlx::query("DELETE FROM agents WHERE user_id = $1")
            .bind(user.as_str())
            .execute(&mut *tx.conn())
            .await
            .map_err(db)?;
        sqlx::query(
            "UPDATE delegations SET revoked_at_ms = $2, revoked_by = $1 WHERE agent = $1 AND revoked_at_ms IS NULL",
        )
        .bind(user.as_str())
        .bind(at_ms)
        .execute(&mut *tx.conn())
        .await
        .map_err(db)?;
        tx.journal(journal).await?;
        tx.commit_pg().await
    }

    async fn registered_agent(&self, user: &UserId) -> Result<bool, StoreError> {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM agents WHERE user_id = $1")
            .bind(user.as_str())
            .fetch_one(self.store.pool())
            .await
            .map_err(db)?;
        Ok(n > 0)
    }

    async fn put_client(&self, c: &OAuthClient) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO oauth_clients (client_id, name, redirect_uris, created_at_ms) VALUES ($1, $2, $3, $4)",
        )
        .bind(&c.client_id)
        .bind(c.name.as_deref())
        .bind(serde_json::to_value(&c.redirect_uris).unwrap_or(Value::Null))
        .bind(c.created_at_ms)
        .execute(self.store.pool())
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn client(&self, client_id: &str) -> Result<Option<OAuthClient>, StoreError> {
        let row = sqlx::query("SELECT client_id, name, redirect_uris, created_at_ms FROM oauth_clients WHERE client_id = $1")
            .bind(client_id)
            .fetch_optional(self.store.pool())
            .await
            .map_err(db)?;
        row.map(|r| {
            let uris: Value = r.try_get("redirect_uris").map_err(db)?;
            Ok(OAuthClient {
                client_id: r.try_get("client_id").map_err(db)?,
                name: r.try_get("name").map_err(db)?,
                redirect_uris: serde_json::from_value(uris)
                    .map_err(|e| decode("redirect_uris", e))?,
                created_at_ms: r.try_get("created_at_ms").map_err(db)?,
            })
        })
        .transpose()
    }

    async fn put_refresh(&self, r: &RefreshRecord) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO oauth_refresh_tokens (token_hash, client_id, account, resource, scope, expires_at_ms)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(&r.token_hash)
        .bind(&r.client_id)
        .bind(r.account.as_str())
        .bind(&r.resource)
        .bind(&r.scope)
        .bind(r.expires_at_ms)
        .execute(self.store.pool())
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn take_refresh(
        &self,
        token_hash: &str,
        now_ms: i64,
    ) -> Result<Option<RefreshRecord>, StoreError> {
        let row = sqlx::query(
            "UPDATE oauth_refresh_tokens SET used_at_ms = $2
             WHERE token_hash = $1 AND used_at_ms IS NULL AND expires_at_ms > $2
             RETURNING token_hash, client_id, account, resource, scope, expires_at_ms",
        )
        .bind(token_hash)
        .bind(now_ms)
        .fetch_optional(self.store.pool())
        .await
        .map_err(db)?;
        row.map(|r| {
            let account: String = r.try_get("account").map_err(db)?;
            Ok(RefreshRecord {
                token_hash: r.try_get("token_hash").map_err(db)?,
                client_id: r.try_get("client_id").map_err(db)?,
                account: UserId::parse(&account).map_err(|e| decode("account", e))?,
                resource: r.try_get("resource").map_err(db)?,
                scope: r.try_get("scope").map_err(db)?,
                expires_at_ms: r.try_get("expires_at_ms").map_err(db)?,
            })
        })
        .transpose()
    }
}
