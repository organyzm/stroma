// SPDX-License-Identifier: AGPL-3.0-or-later
//! [`AuthzStore`] in Postgres (tables of migration `0010_authz` of
//! stroma-store). A write runs in a [`PgTx`] of the graph store: it takes
//! the same root locks as graph writes and journals the call in the same
//! transaction.

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use sqlx::PgPool;
use stroma_graph::ports::store::{CallStatus, GraphTx, StoreError};
use stroma_graph::{NodeKey, UserId};
use stroma_store::PgStore;

use super::{AuthzChange, AuthzError, AuthzStore, Grant, Write, WriteCtx};
use crate::model::{OWNER, Visibility};
use crate::tuple::Tuple;

fn db(e: sqlx::Error) -> AuthzError {
    if let Some(d) = e.as_database_error() {
        match d.code().as_deref() {
            Some("40P01" | "40001") => {
                return AuthzError::Store(StoreError::Retry(d.message().to_owned()));
            }
            Some("23503") => return AuthzError::NotFound(d.message().to_owned()),
            _ => {}
        }
    }
    AuthzError::Store(StoreError::Backend(e.to_string()))
}

fn decode<T>(what: &str, r: Result<T, impl std::fmt::Display>) -> Result<T, AuthzError> {
    r.map_err(|e| AuthzError::Store(StoreError::Backend(format!("cannot decode {what}: {e}"))))
}

fn grant_of(row: (String, String, String)) -> Result<Grant, AuthzError> {
    Ok(Grant {
        node: decode("node", NodeKey::parse(&row.0))?,
        user: decode("user", UserId::parse(&row.1))?,
        role: row.2,
    })
}

/// Roles and visibility in Postgres.
#[derive(Debug, Clone)]
pub struct PgAuthzStore {
    store: PgStore,
    barriers: std::sync::Arc<std::sync::RwLock<std::collections::BTreeSet<stroma_graph::KindName>>>,
}

impl PgAuthzStore {
    pub fn new(store: PgStore) -> Self {
        Self {
            store,
            barriers: std::sync::Arc::default(),
        }
    }

    fn pool(&self) -> &PgPool {
        self.store.pool()
    }
}

#[async_trait]
impl AuthzStore for PgAuthzStore {
    async fn grants_on(&self, nodes: &[NodeKey]) -> Result<Vec<Grant>, AuthzError> {
        let keys: Vec<&str> = nodes.iter().map(NodeKey::as_str).collect();
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT node, subject, role FROM role_grants WHERE node = ANY($1) ORDER BY node, subject",
        )
        .bind(&keys)
        .fetch_all(self.pool())
        .await
        .map_err(db)?;
        rows.into_iter().map(grant_of).collect()
    }

    async fn grants_of(&self, user: &UserId) -> Result<Vec<Grant>, AuthzError> {
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT node, subject, role FROM role_grants WHERE subject = $1 ORDER BY node",
        )
        .bind(user.as_str())
        .fetch_all(self.pool())
        .await
        .map_err(db)?;
        rows.into_iter().map(grant_of).collect()
    }

    async fn visibilities(&self) -> Result<BTreeMap<NodeKey, Visibility>, AuthzError> {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT node, visibility FROM node_visibility")
                .fetch_all(self.pool())
                .await
                .map_err(db)?;
        rows.into_iter()
            .map(|(n, v)| {
                Ok((
                    decode("node", NodeKey::parse(&n))?,
                    Visibility::parse(&v)
                        .ok_or_else(|| AuthzError::Other(format!("visibility {v}")))?,
                ))
            })
            .collect()
    }

    fn set_barrier_kinds(&self, kinds: std::collections::BTreeSet<stroma_graph::KindName>) {
        *self
            .barriers
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kinds;
    }

    async fn write(&self, w: &Write, ctx: &WriteCtx) -> Result<Option<AuthzChange>, AuthzError> {
        let node = w.node();
        let filled;
        let ctx = if ctx.barrier_kinds.is_empty() {
            let mut c = ctx.clone();
            c.barrier_kinds = self
                .barriers
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            filled = c;
            &filled
        } else {
            ctx
        };
        let mut last = AuthzError::Store(StoreError::Retry("not attempted".into()));
        for _ in 0..3 {
            let mut tx = self.store.begin_pg().await?;
            match write_in(&mut tx, w, ctx, node).await {
                Ok(change) => match tx.commit_pg().await {
                    Ok(()) => return Ok(change),
                    Err(e @ StoreError::Retry(_)) => last = e.into(),
                    Err(e) => return Err(e.into()),
                },
                Err(e)
                    if e.is_transient() && matches!(e, AuthzError::Store(StoreError::Retry(_))) =>
                {
                    let _ = tx.rollback_pg().await;
                    last = e;
                }
                Err(e) => {
                    let _ = tx.rollback_pg().await;
                    return Err(e);
                }
            }
        }
        Err(last)
    }

    async fn log_poll(
        &self,
        reader: &str,
        limit: u32,
    ) -> Result<Vec<(i64, AuthzChange)>, AuthzError> {
        sqlx::query("INSERT INTO authz_cursors (name) VALUES ($1) ON CONFLICT (name) DO NOTHING")
            .bind(reader)
            .execute(self.pool())
            .await
            .map_err(db)?;
        let rows: Vec<(i64, serde_json::Value)> = sqlx::query_as(
            "SELECT seq, change FROM authz_log
              WHERE seq > (SELECT cursor FROM authz_cursors WHERE name = $1)
              ORDER BY seq LIMIT $2",
        )
        .bind(reader)
        .bind(i64::from(limit))
        .fetch_all(self.pool())
        .await
        .map_err(db)?;
        rows.into_iter()
            .map(|(seq, v)| Ok((seq, decode("authz change", serde_json::from_value(v))?)))
            .collect()
    }

    async fn log_ack(&self, reader: &str, seq: i64) -> Result<(), AuthzError> {
        sqlx::query(
            "INSERT INTO authz_cursors (name, cursor) VALUES ($1, $2)
             ON CONFLICT (name) DO UPDATE SET cursor = GREATEST(authz_cursors.cursor, $2), updated_at = now()",
        )
        .bind(reader)
        .bind(seq)
        .execute(self.pool())
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn mirror(&self, objects: Option<&[String]>) -> Result<BTreeSet<Tuple>, AuthzError> {
        let rows: Vec<(String, String, String)> = match objects {
            None => sqlx::query_as("SELECT object, relation, subject FROM authz_tuples")
                .fetch_all(self.pool())
                .await
                .map_err(db)?,
            Some(o) => sqlx::query_as(
                "SELECT object, relation, subject FROM authz_tuples WHERE object = ANY($1)",
            )
            .bind(o)
            .fetch_all(self.pool())
            .await
            .map_err(db)?,
        };
        Ok(rows
            .into_iter()
            .map(|(object, relation, subject)| Tuple {
                object,
                relation,
                subject,
            })
            .collect())
    }

    async fn mirror_apply(&self, add: &[Tuple], remove: &[Tuple]) -> Result<(), AuthzError> {
        let mut tx = self.pool().begin().await.map_err(db)?;
        let cols = |ts: &[Tuple]| {
            (
                ts.iter().map(|t| t.object.clone()).collect::<Vec<_>>(),
                ts.iter().map(|t| t.relation.clone()).collect::<Vec<_>>(),
                ts.iter().map(|t| t.subject.clone()).collect::<Vec<_>>(),
            )
        };
        if !remove.is_empty() {
            let (o, r, s) = cols(remove);
            sqlx::query(
                "DELETE FROM authz_tuples t USING unnest($1::text[], $2::text[], $3::text[]) AS d(o, r, s)
                  WHERE t.object = d.o AND t.relation = d.r AND t.subject = d.s",
            )
            .bind(&o)
            .bind(&r)
            .bind(&s)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        if !add.is_empty() {
            let (o, r, s) = cols(add);
            sqlx::query(
                "INSERT INTO authz_tuples (object, relation, subject)
                 SELECT * FROM unnest($1::text[], $2::text[], $3::text[]) ON CONFLICT DO NOTHING",
            )
            .bind(&o)
            .bind(&r)
            .bind(&s)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)
    }

    async fn mirror_replace(&self, all: &BTreeSet<Tuple>) -> Result<(), AuthzError> {
        let mut tx = self.pool().begin().await.map_err(db)?;
        sqlx::query("DELETE FROM authz_tuples")
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        let all: Vec<&Tuple> = all.iter().collect();
        for chunk in all.chunks(5000) {
            let o: Vec<&str> = chunk.iter().map(|t| t.object.as_str()).collect();
            let r: Vec<&str> = chunk.iter().map(|t| t.relation.as_str()).collect();
            let s: Vec<&str> = chunk.iter().map(|t| t.subject.as_str()).collect();
            sqlx::query(
                "INSERT INTO authz_tuples (object, relation, subject)
                 SELECT * FROM unnest($1::text[], $2::text[], $3::text[]) ON CONFLICT DO NOTHING",
            )
            .bind(&o)
            .bind(&r)
            .bind(&s)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)
    }

    async fn meta_get(&self, key: &str) -> Result<Option<serde_json::Value>, AuthzError> {
        sqlx::query_scalar("SELECT value FROM authz_meta WHERE key = $1")
            .bind(key)
            .fetch_optional(self.pool())
            .await
            .map_err(db)
    }

    async fn meta_set(&self, key: &str, value: &serde_json::Value) -> Result<(), AuthzError> {
        sqlx::query(
            "INSERT INTO authz_meta (key, value) VALUES ($1, $2)
             ON CONFLICT (key) DO UPDATE SET value = $2, at = now()",
        )
        .bind(key)
        .bind(value)
        .execute(self.pool())
        .await
        .map_err(db)?;
        Ok(())
    }
}

/// One write of roles or visibility in a transaction of the graph store
/// (also used by `stroma import`, which writes nodes and roles together).
pub async fn write_in(
    tx: &mut stroma_store::PgTx,
    w: &Write,
    ctx: &WriteCtx,
    node: &NodeKey,
) -> Result<Option<AuthzChange>, AuthzError> {
    // The roots above the node, locked as a graph write would: a role write
    // and a move under the same root run one after the other.
    tx.lock_for(std::slice::from_ref(node)).await?;
    let Some(n) = tx.node(node).await? else {
        return Err(AuthzError::NotFound(format!("node {node}")));
    };
    // A root, or a barrier (unless a removal from above leaves it without owner).
    let is_root =
        n.parents.is_empty() || (ctx.barrier_kinds.contains(&n.kind) && !ctx.orphan_barrier);
    let conn = tx.conn();
    let last_owner = |user: &UserId| AuthzError::LastOwner {
        node: n.id().to_string(),
        user: user.to_string(),
    };
    let change = match w {
        Write::Grant { user, role, .. } => {
            let prev: Option<String> = sqlx::query_scalar(
                "SELECT role FROM role_grants WHERE node = $1 AND subject = $2 FOR UPDATE",
            )
            .bind(node.as_str())
            .bind(user.as_str())
            .fetch_optional(&mut *conn)
            .await
            .map_err(db)?;
            if prev.as_deref() == Some(role.as_str()) || (ctx.only_if_none && prev.is_some()) {
                None
            } else {
                if is_root
                    && prev.as_deref() == Some(OWNER)
                    && !other_owner(conn, node, user).await?
                {
                    return Err(last_owner(user));
                }
                sqlx::query(
                    "INSERT INTO role_grants (node, subject, role, granted_by, call_id)
                     VALUES ($1, $2, $3, $4, $5)
                     ON CONFLICT (node, subject) DO UPDATE
                       SET role = $3, granted_by = $4, call_id = $5, at = now()",
                )
                .bind(node.as_str())
                .bind(user.as_str())
                .bind(role)
                .bind(ctx.by.as_ref().map(UserId::as_str))
                .bind(ctx.call_id.as_deref())
                .execute(&mut *conn)
                .await
                .map_err(db)?;
                Some(AuthzChange::RoleGranted {
                    node: node.clone(),
                    user: user.clone(),
                    role: role.clone(),
                    previous: prev,
                    by: ctx.by.clone(),
                    call_id: ctx.call_id.clone(),
                })
            }
        }
        Write::Revoke { user, .. } => {
            let prev: Option<String> = sqlx::query_scalar(
                "SELECT role FROM role_grants WHERE node = $1 AND subject = $2 FOR UPDATE",
            )
            .bind(node.as_str())
            .bind(user.as_str())
            .fetch_optional(&mut *conn)
            .await
            .map_err(db)?;
            let Some(prev) = prev else {
                return Err(AuthzError::NotFound(format!(
                    "{user} has no role on {}",
                    n.id()
                )));
            };
            if is_root && prev == OWNER && !other_owner(conn, node, user).await? {
                return Err(last_owner(user));
            }
            sqlx::query("DELETE FROM role_grants WHERE node = $1 AND subject = $2")
                .bind(node.as_str())
                .bind(user.as_str())
                .execute(&mut *conn)
                .await
                .map_err(db)?;
            Some(AuthzChange::RoleRevoked {
                node: node.clone(),
                user: user.clone(),
                previous: prev,
                by: ctx.by.clone(),
                call_id: ctx.call_id.clone(),
            })
        }
        Write::SetVisibility { visibility, .. } => {
            let prev: Option<String> = sqlx::query_scalar(
                "SELECT visibility FROM node_visibility WHERE node = $1 FOR UPDATE",
            )
            .bind(node.as_str())
            .fetch_optional(&mut *conn)
            .await
            .map_err(db)?;
            let prev = prev.as_deref().and_then(Visibility::parse);
            if prev == Some(*visibility) {
                None
            } else {
                sqlx::query(
                    "INSERT INTO node_visibility (node, visibility) VALUES ($1, $2)
                     ON CONFLICT (node) DO UPDATE SET visibility = $2, at = now()",
                )
                .bind(node.as_str())
                .bind(visibility.as_str())
                .execute(&mut *conn)
                .await
                .map_err(db)?;
                Some(AuthzChange::VisibilitySet {
                    node: node.clone(),
                    visibility: *visibility,
                    previous: prev,
                    by: ctx.by.clone(),
                    call_id: ctx.call_id.clone(),
                })
            }
        }
    };
    if let Some(c) = &change {
        let v = serde_json::to_value(c).map_err(|e| AuthzError::Other(e.to_string()))?;
        sqlx::query("INSERT INTO authz_log (change) VALUES ($1)")
            .bind(v)
            .execute(&mut *tx.conn())
            .await
            .map_err(db)?;
    }
    if let Some(j) = &ctx.journal {
        let mut e = j.clone();
        e.status = CallStatus::Done;
        tx.journal(&e).await?;
    }
    Ok(change)
}

async fn other_owner(
    conn: &mut sqlx::PgConnection,
    node: &NodeKey,
    user: &UserId,
) -> Result<bool, AuthzError> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM role_grants WHERE node = $1 AND subject <> $2 AND role = $3)",
    )
    .bind(node.as_str())
    .bind(user.as_str())
    .bind(OWNER)
    .fetch_one(conn)
    .await
    .map_err(db)
}
