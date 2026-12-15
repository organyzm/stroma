// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where installations and sealed accounts live: Postgres in the daemon
//! (tables of migration `0013_capabilities` of stroma-store, written in a
//! transaction of the graph store with the journal entry of the call), memory
//! in tests.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::Value;
use sqlx::Row;
use stroma_graph::ports::store::{GraphTx, JournalEntry, StoreError};
use stroma_graph::{NodeKey, UserId};
use stroma_store::PgStore;

/// A capability enabled (or disabled) on a node, for it and everything below.
#[derive(Debug, Clone, PartialEq)]
pub struct Install {
    pub node: NodeKey,
    pub capability: String,
    pub instance: String,
    pub enabled: bool,
    /// Settings that are not secret (readable).
    pub settings: Value,
    pub by: Option<String>,
    pub updated_at_ms: i64,
}

/// Whose account: a space's (inherited below it) or a person's.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum SecretScope {
    Space(NodeKey),
    User(UserId),
}

impl SecretScope {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Space(_) => "space",
            Self::User(_) => "user",
        }
    }

    pub fn owner(&self) -> &str {
        match self {
            Self::Space(k) => k.as_str(),
            Self::User(u) => u.as_str(),
        }
    }
}

/// A sealed account: its field names are readable, its values are not.
#[derive(Clone, PartialEq)]
pub struct SealedAccount {
    pub scope: SecretScope,
    pub capability: String,
    pub instance: String,
    pub sealed: Vec<u8>,
    pub fields: Vec<String>,
    /// A person's own settings that are not secret (readable back: \`GET /accounts\`), sent
    /// instead of the installation's when her account is the one used (\`user_or_space\`).
    pub settings: Option<Value>,
    pub by: Option<String>,
    pub updated_at_ms: i64,
}

impl fmt::Debug for SealedAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedAccount")
            .field("scope", &self.scope)
            .field("capability", &self.capability)
            .field("instance", &self.instance)
            .field("fields", &self.fields)
            .finish_non_exhaustive()
    }
}

impl SealedAccount {
    /// The additional data a sealed value is bound to.
    pub fn aad(scope: &SecretScope, capability: &str, instance: &str) -> String {
        format!(
            "{}\n{}\n{capability}\n{instance}",
            scope.kind(),
            scope.owner()
        )
    }
}

/// One write: an installation and/or an account, with the call's journal entry.
#[derive(Debug, Clone, Default)]
pub struct CapWrite {
    pub install: Option<Install>,
    pub account: Option<SealedAccount>,
    /// An account taken away (scope, capability, instance): \`account.disconnect\`.
    pub remove_account: Option<(SecretScope, String, String)>,
    /// Published in the change outbox with the write (`node.capability_changed`).
    pub change: Option<stroma_graph::Change>,
}

#[async_trait]
pub trait CapStore: Send + Sync + fmt::Debug {
    /// Writes `w` and journals the call (`journal`, status done) in one transaction.
    async fn write(&self, w: &CapWrite, journal: &JournalEntry) -> Result<(), StoreError>;

    /// Installations on `node` or above (of `capability`, or all), nearest first.
    async fn installs_above(
        &self,
        node: &NodeKey,
        capability: Option<&str>,
    ) -> Result<Vec<Install>, StoreError>;

    /// Every row enabling `capability` (any instance), wherever it is.
    async fn enabled_installs(&self, capability: &str) -> Result<Vec<Install>, StoreError>;

    /// The space account of `capability`/`instance` on `node` or above, nearest first.
    async fn space_account(
        &self,
        node: &NodeKey,
        capability: &str,
        instance: &str,
    ) -> Result<Option<SealedAccount>, StoreError>;

    async fn user_account(
        &self,
        user: &UserId,
        capability: &str,
    ) -> Result<Option<SealedAccount>, StoreError>;

    async fn user_accounts(&self, user: &UserId) -> Result<Vec<SealedAccount>, StoreError>;

    async fn put_oauth_state(
        &self,
        state: &str,
        user: &UserId,
        capability: &str,
        at_ms: i64,
    ) -> Result<(), StoreError>;

    /// Takes (deletes) a state no older than `max_age_ms`.
    async fn take_oauth_state(
        &self,
        state: &str,
        now_ms: i64,
        max_age_ms: i64,
    ) -> Result<Option<(UserId, String)>, StoreError>;
}

// ---------------------------------------------------------------- memory

#[derive(Debug, Default)]
struct MemState {
    installs: BTreeMap<(NodeKey, String, String), Install>,
    accounts: BTreeMap<(SecretScope, String, String), SealedAccount>,
    states: BTreeMap<String, (UserId, String, i64)>,
    journal: Vec<JournalEntry>,
    changes: Vec<stroma_graph::Change>,
    /// Ancestors of each node, nearest first.
    above: BTreeMap<NodeKey, Vec<NodeKey>>,
}

/// In memory, for tests: the tree is given as ancestors lists.
#[derive(Debug, Clone, Default)]
pub struct MemCapStore {
    inner: Arc<Mutex<MemState>>,
}

impl MemCapStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// `node`'s ancestors, nearest first.
    pub fn set_above(&self, node: NodeKey, ancestors: Vec<NodeKey>) {
        self.lock().above.insert(node, ancestors);
    }

    pub fn journal(&self) -> Vec<JournalEntry> {
        self.lock().journal.clone()
    }

    pub fn accounts(&self) -> Vec<SealedAccount> {
        self.lock().accounts.values().cloned().collect()
    }

    /// The changes written (what Postgres would publish in the outbox).
    pub fn changes(&self) -> Vec<stroma_graph::Change> {
        self.lock().changes.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, MemState> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn chain(s: &MemState, node: &NodeKey) -> Vec<NodeKey> {
        let mut v = vec![node.clone()];
        v.extend(s.above.get(node).cloned().unwrap_or_default());
        v
    }
}

#[async_trait]
impl CapStore for MemCapStore {
    async fn write(&self, w: &CapWrite, journal: &JournalEntry) -> Result<(), StoreError> {
        let mut s = self.lock();
        if let Some(i) = &w.install {
            s.installs.insert(
                (i.node.clone(), i.capability.clone(), i.instance.clone()),
                i.clone(),
            );
        }
        if let Some(a) = &w.account {
            s.accounts.insert(
                (a.scope.clone(), a.capability.clone(), a.instance.clone()),
                a.clone(),
            );
        }
        if let Some(k) = &w.remove_account {
            s.accounts.remove(k);
        }
        if let Some(c) = &w.change {
            s.changes.push(c.clone());
        }
        s.journal.push(journal.clone());
        Ok(())
    }

    async fn enabled_installs(&self, capability: &str) -> Result<Vec<Install>, StoreError> {
        Ok(self
            .lock()
            .installs
            .values()
            .filter(|i| i.capability == capability && i.enabled)
            .cloned()
            .collect())
    }

    async fn installs_above(
        &self,
        node: &NodeKey,
        capability: Option<&str>,
    ) -> Result<Vec<Install>, StoreError> {
        let s = self.lock();
        let mut out = Vec::new();
        for n in Self::chain(&s, node) {
            out.extend(
                s.installs
                    .values()
                    .filter(|i| i.node == n && capability.is_none_or(|c| i.capability == c))
                    .cloned(),
            );
        }
        Ok(out)
    }

    async fn space_account(
        &self,
        node: &NodeKey,
        capability: &str,
        instance: &str,
    ) -> Result<Option<SealedAccount>, StoreError> {
        let s = self.lock();
        for n in Self::chain(&s, node) {
            if let Some(a) = s.accounts.get(&(
                SecretScope::Space(n),
                capability.to_owned(),
                instance.to_owned(),
            )) {
                return Ok(Some(a.clone()));
            }
        }
        Ok(None)
    }

    async fn user_account(
        &self,
        user: &UserId,
        capability: &str,
    ) -> Result<Option<SealedAccount>, StoreError> {
        let s = self.lock();
        Ok(s.accounts
            .get(&(
                SecretScope::User(user.clone()),
                capability.to_owned(),
                crate::DEFAULT_INSTANCE.to_owned(),
            ))
            .cloned())
    }

    async fn user_accounts(&self, user: &UserId) -> Result<Vec<SealedAccount>, StoreError> {
        let s = self.lock();
        Ok(s.accounts
            .values()
            .filter(|a| a.scope == SecretScope::User(user.clone()))
            .cloned()
            .collect())
    }

    async fn put_oauth_state(
        &self,
        state: &str,
        user: &UserId,
        capability: &str,
        at_ms: i64,
    ) -> Result<(), StoreError> {
        self.lock().states.insert(
            state.to_owned(),
            (user.clone(), capability.to_owned(), at_ms),
        );
        Ok(())
    }

    async fn take_oauth_state(
        &self,
        state: &str,
        now_ms: i64,
        max_age_ms: i64,
    ) -> Result<Option<(UserId, String)>, StoreError> {
        Ok(self
            .lock()
            .states
            .remove(state)
            .filter(|(_, _, at)| now_ms - at <= max_age_ms)
            .map(|(u, c, _)| (u, c)))
    }
}

// ---------------------------------------------------------------- Postgres

/// In Postgres (migration `0013_capabilities`).
#[derive(Debug, Clone)]
pub struct PgCapStore {
    store: PgStore,
}

fn db(e: sqlx::Error) -> StoreError {
    if let Some(d) = e.as_database_error() {
        match d.code().as_deref() {
            Some("40P01" | "40001") => return StoreError::Retry(d.message().to_owned()),
            Some("23503") => return StoreError::NotFound(d.message().to_owned()),
            _ => {}
        }
    }
    StoreError::Backend(e.to_string())
}

fn decode(what: &str, e: impl fmt::Display) -> StoreError {
    StoreError::Backend(format!("cannot decode {what}: {e}"))
}

fn install_of(row: &sqlx::postgres::PgRow) -> Result<Install, StoreError> {
    let node: String = row.try_get("node").map_err(db)?;
    Ok(Install {
        node: NodeKey::parse(&node).map_err(|e| decode("node", e))?,
        capability: row.try_get("capability").map_err(db)?,
        instance: row.try_get("instance").map_err(db)?,
        enabled: row.try_get("enabled").map_err(db)?,
        settings: row.try_get("settings").map_err(db)?,
        by: row.try_get("by_user").map_err(db)?,
        updated_at_ms: row.try_get("updated_at_ms").map_err(db)?,
    })
}

fn account_of(row: &sqlx::postgres::PgRow) -> Result<SealedAccount, StoreError> {
    let scope: String = row.try_get("scope").map_err(db)?;
    let owner: String = row.try_get("owner").map_err(db)?;
    let scope = match scope.as_str() {
        "space" => SecretScope::Space(NodeKey::parse(&owner).map_err(|e| decode("owner", e))?),
        _ => SecretScope::User(UserId::parse(&owner).map_err(|e| decode("owner", e))?),
    };
    Ok(SealedAccount {
        scope,
        capability: row.try_get("capability").map_err(db)?,
        instance: row.try_get("instance").map_err(db)?,
        sealed: row.try_get("sealed").map_err(db)?,
        fields: row.try_get("fields").map_err(db)?,
        settings: row.try_get("settings").map_err(db)?,
        by: row.try_get("by_user").map_err(db)?,
        updated_at_ms: row.try_get("updated_at_ms").map_err(db)?,
    })
}

/// Depth of a node: its number of ancestors (nearest installation first).
const DEPTH: &str = "(SELECT count(*) FROM ancestors d WHERE d.node = x.node)";

impl PgCapStore {
    pub fn new(store: PgStore) -> Self {
        Self { store }
    }
}

#[async_trait]
impl CapStore for PgCapStore {
    async fn write(&self, w: &CapWrite, journal: &JournalEntry) -> Result<(), StoreError> {
        for _ in 0..3 {
            let mut tx = self.store.begin_pg().await?;
            let res: Result<(), StoreError> = async {
                if let Some(SecretScope::Space(node)) = w.account.as_ref().map(|a| &a.scope) {
                    tx.lock_for(std::slice::from_ref(node)).await?;
                }
                if let Some(i) = &w.install {
                    tx.lock_for(std::slice::from_ref(&i.node)).await?;
                    sqlx::query(
                        "INSERT INTO capability_installs (node, capability, instance, enabled, settings, by_user, call_id,
                           updated_at_ms) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
                         ON CONFLICT (node, capability, instance) DO UPDATE SET enabled = EXCLUDED.enabled,
                           settings = EXCLUDED.settings, by_user = EXCLUDED.by_user, call_id = EXCLUDED.call_id,
                           updated_at_ms = EXCLUDED.updated_at_ms",
                    )
                    .bind(i.node.as_str())
                    .bind(&i.capability)
                    .bind(&i.instance)
                    .bind(i.enabled)
                    .bind(&i.settings)
                    .bind(i.by.as_deref())
                    .bind(&journal.call_id)
                    .bind(i.updated_at_ms)
                    .execute(&mut *tx.conn())
                    .await
                    .map_err(db)?;
                }
                if let Some(a) = &w.account {
                    sqlx::query(
                        "INSERT INTO capability_secrets (scope, owner, capability, instance, sealed, fields, by_user,
                           call_id, updated_at_ms, settings) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
                         ON CONFLICT (scope, owner, capability, instance) DO UPDATE SET sealed = EXCLUDED.sealed,
                           fields = EXCLUDED.fields, by_user = EXCLUDED.by_user, call_id = EXCLUDED.call_id,
                           updated_at_ms = EXCLUDED.updated_at_ms, settings = EXCLUDED.settings",
                    )
                    .bind(a.scope.kind())
                    .bind(a.scope.owner())
                    .bind(&a.capability)
                    .bind(&a.instance)
                    .bind(&a.sealed)
                    .bind(&a.fields)
                    .bind(a.by.as_deref())
                    .bind(&journal.call_id)
                    .bind(a.updated_at_ms)
                    .bind(a.settings.as_ref())
                    .execute(&mut *tx.conn())
                    .await
                    .map_err(db)?;
                }
                if let Some((scope, capability, instance)) = &w.remove_account {
                    if let SecretScope::Space(node) = scope {
                        tx.lock_for(std::slice::from_ref(node)).await?;
                    }
                    sqlx::query(
                        "DELETE FROM capability_secrets WHERE scope = $1 AND owner = $2 AND capability = $3
                           AND instance = $4",
                    )
                    .bind(scope.kind())
                    .bind(scope.owner())
                    .bind(capability)
                    .bind(instance)
                    .execute(&mut *tx.conn())
                    .await
                    .map_err(db)?;
                }
                if let Some(c) = &w.change {
                    tx.append_change(c).await?;
                }
                tx.journal(journal).await
            }
            .await;
            match res {
                Ok(()) => match tx.commit_pg().await {
                    Ok(()) => return Ok(()),
                    Err(StoreError::Retry(_)) => continue,
                    Err(e) => return Err(e),
                },
                Err(StoreError::Retry(_)) => {
                    let _ = GraphTx::rollback(Box::new(tx)).await;
                    continue;
                }
                Err(e) => {
                    let _ = GraphTx::rollback(Box::new(tx)).await;
                    return Err(e);
                }
            }
        }
        Err(StoreError::Retry(
            "capability write: gave up after 3 attempts".into(),
        ))
    }

    async fn installs_above(
        &self,
        node: &NodeKey,
        capability: Option<&str>,
    ) -> Result<Vec<Install>, StoreError> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT x.* FROM capability_installs x
              WHERE (x.node = $1 OR x.node IN (SELECT ancestor FROM ancestors WHERE node = $1))
                AND ($2::text IS NULL OR x.capability = $2)
              ORDER BY {DEPTH} DESC, x.capability, x.instance"
        )))
        .bind(node.as_str())
        .bind(capability)
        .fetch_all(self.store.pool())
        .await
        .map_err(db)?;
        rows.iter().map(install_of).collect()
    }

    async fn enabled_installs(&self, capability: &str) -> Result<Vec<Install>, StoreError> {
        let rows = sqlx::query(
            "SELECT x.* FROM capability_installs x WHERE x.capability = $1 AND x.enabled ORDER BY x.node, x.instance",
        )
        .bind(capability)
        .fetch_all(self.store.pool())
        .await
        .map_err(db)?;
        rows.iter().map(install_of).collect()
    }

    async fn space_account(
        &self,
        node: &NodeKey,
        capability: &str,
        instance: &str,
    ) -> Result<Option<SealedAccount>, StoreError> {
        let row = sqlx::query(
            "SELECT x.* FROM capability_secrets x
              WHERE x.scope = 'space' AND x.capability = $2 AND x.instance = $3
                AND (x.owner = $1 OR x.owner IN (SELECT ancestor FROM ancestors WHERE node = $1))
              ORDER BY (SELECT count(*) FROM ancestors d WHERE d.node = x.owner) DESC LIMIT 1",
        )
        .bind(node.as_str())
        .bind(capability)
        .bind(instance)
        .fetch_optional(self.store.pool())
        .await
        .map_err(db)?;
        row.as_ref().map(account_of).transpose()
    }

    async fn user_account(
        &self,
        user: &UserId,
        capability: &str,
    ) -> Result<Option<SealedAccount>, StoreError> {
        let row = sqlx::query(
            "SELECT * FROM capability_secrets WHERE scope = 'user' AND owner = $1 AND capability = $2 AND instance = $3",
        )
        .bind(user.as_str())
        .bind(capability)
        .bind(crate::DEFAULT_INSTANCE)
        .fetch_optional(self.store.pool())
        .await
        .map_err(db)?;
        row.as_ref().map(account_of).transpose()
    }

    async fn user_accounts(&self, user: &UserId) -> Result<Vec<SealedAccount>, StoreError> {
        let rows = sqlx::query(
            "SELECT * FROM capability_secrets WHERE scope = 'user' AND owner = $1 ORDER BY capability, instance",
        )
        .bind(user.as_str())
        .fetch_all(self.store.pool())
        .await
        .map_err(db)?;
        rows.iter().map(account_of).collect()
    }

    async fn put_oauth_state(
        &self,
        state: &str,
        user: &UserId,
        capability: &str,
        at_ms: i64,
    ) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM capability_oauth_states WHERE created_at_ms < $1")
            .bind(at_ms - 3_600_000)
            .execute(self.store.pool())
            .await
            .map_err(db)?;
        sqlx::query("INSERT INTO capability_oauth_states (state, user_id, capability, created_at_ms) VALUES ($1, $2, $3, $4)")
            .bind(state)
            .bind(user.as_str())
            .bind(capability)
            .bind(at_ms)
            .execute(self.store.pool())
            .await
            .map_err(db)?;
        Ok(())
    }

    async fn take_oauth_state(
        &self,
        state: &str,
        now_ms: i64,
        max_age_ms: i64,
    ) -> Result<Option<(UserId, String)>, StoreError> {
        let row: Option<(String, String, i64)> = sqlx::query_as(
            "DELETE FROM capability_oauth_states WHERE state = $1 RETURNING user_id, capability, created_at_ms",
        )
        .bind(state)
        .fetch_optional(self.store.pool())
        .await
        .map_err(db)?;
        match row {
            Some((u, c, at)) if now_ms - at <= max_age_ms => {
                Ok(Some((UserId::parse(&u).map_err(|e| decode("user", e))?, c)))
            }
            _ => Ok(None),
        }
    }
}
