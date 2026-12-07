// SPDX-License-Identifier: AGPL-3.0-or-later
//! Change outbox and its subscribers' cursors.

use async_trait::async_trait;
use sqlx::PgConnection;
use stroma_graph::Change;
use stroma_graph::ports::store::{ChangeFeed, FeedItem, FeedStart, StoreError};

use crate::pg_store::PgStore;
use crate::{db_err, decode_err, locks};

/// Appends a change; the first append of a transaction takes the outbox lock
/// so that sequence numbers follow commit order.
pub async fn append(
    conn: &mut PgConnection,
    locked: &mut bool,
    change: &Change,
) -> Result<i64, StoreError> {
    if !*locked {
        locks::lock_outbox(conn).await?;
        *locked = true;
    }
    let value = serde_json::to_value(change).map_err(|e| StoreError::Backend(e.to_string()))?;
    sqlx::query_scalar("INSERT INTO outbox (change) VALUES ($1) RETURNING seq")
        .bind(value)
        .fetch_one(&mut *conn)
        .await
        .map_err(db_err)
}

#[async_trait]
impl ChangeFeed for PgStore {
    async fn subscribe(&self, subscriber: &str, from: FeedStart) -> Result<i64, StoreError> {
        sqlx::query(
            "INSERT INTO subscribers (name, cursor)
             VALUES ($1, CASE WHEN $2 THEN (SELECT COALESCE(max(seq), 0) FROM outbox) ELSE 0 END)
             ON CONFLICT (name) DO NOTHING",
        )
        .bind(subscriber)
        .bind(from == FeedStart::Now)
        .execute(self.pool())
        .await
        .map_err(db_err)?;
        sqlx::query_scalar("SELECT cursor FROM subscribers WHERE name = $1")
            .bind(subscriber)
            .fetch_one(self.pool())
            .await
            .map_err(db_err)
    }

    async fn poll(&self, subscriber: &str, limit: u32) -> Result<Vec<FeedItem>, StoreError> {
        let cursor: Option<i64> =
            sqlx::query_scalar("SELECT cursor FROM subscribers WHERE name = $1")
                .bind(subscriber)
                .fetch_optional(self.pool())
                .await
                .map_err(db_err)?;
        let cursor =
            cursor.ok_or_else(|| StoreError::NotFound(format!("subscriber {subscriber}")))?;
        let rows: Vec<(i64, serde_json::Value)> =
            sqlx::query_as("SELECT seq, change FROM outbox WHERE seq > $1 ORDER BY seq LIMIT $2")
                .bind(cursor)
                .bind(i64::from(limit))
                .fetch_all(self.pool())
                .await
                .map_err(db_err)?;
        rows.into_iter()
            .map(|(seq, v)| {
                Ok(FeedItem {
                    seq,
                    change: serde_json::from_value(v).map_err(|e| decode_err("change", e))?,
                })
            })
            .collect()
    }

    async fn ack(&self, subscriber: &str, seq: i64) -> Result<(), StoreError> {
        self.set_cursor(subscriber, "GREATEST(cursor, $2)", seq)
            .await
    }

    async fn rewind(&self, subscriber: &str, seq: i64) -> Result<(), StoreError> {
        self.set_cursor(subscriber, "GREATEST($2, 0)", seq).await
    }
}

impl PgStore {
    async fn set_cursor(&self, subscriber: &str, expr: &str, seq: i64) -> Result<(), StoreError> {
        let sql =
            format!("UPDATE subscribers SET cursor = {expr}, updated_at = now() WHERE name = $1");
        let done = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(subscriber)
            .bind(seq)
            .execute(self.pool())
            .await
            .map_err(db_err)?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("subscriber {subscriber}")));
        }
        Ok(())
    }
}
