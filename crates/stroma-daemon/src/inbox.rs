// SPDX-License-Identifier: AGPL-3.0-or-later
//! Postgres inbox of application-service transactions: the implementation of
//! `stroma_matrix::transport::appservice::TransactionSink` chosen by the
//! daemon, and its processing.
//!
//! Recording: one SQL transaction per Matrix transaction: the transaction ID
//! (`appservice_txn`, primary key) and its events (`appservice_event`,
//! primary key `event_id`) are written together, so the homeserver's
//! acknowledgement means "durably recorded". A replayed transaction ID writes
//! nothing; an event ID already recorded is skipped. The tables come from the
//! migration `0008_appservice_inbox` of stroma-store.
//!
//! Processing ([`process_batch`]): events in order of arrival (`seq`), each
//! handed to `stroma_matrix::inbound::Inbound`, then marked processed. A
//! transient failure (homeserver or database down) stops the batch and is
//! retried, at most [`MAX_ATTEMPTS`] times. A command is marked processed
//! *before* it runs: after a crash it is never run twice.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use sqlx::{PgPool, postgres::PgPoolOptions, types::Json};
use stroma_matrix::inbound::Inbound;
use stroma_matrix::transport::appservice::{Recorded, SinkError, Transaction, TransactionSink};
use stroma_store::PgStore;
use tokio::sync::Notify;

use crate::config::DatabaseConfig;

/// Attempts before an event that keeps failing is set aside.
pub const MAX_ATTEMPTS: i32 = 5;

/// A pool that connects on first use (the daemon starts even if Postgres is late).
pub fn lazy_pool(db: &DatabaseConfig) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(db.max_connections)
        .acquire_timeout(Duration::from_secs(5))
        .connect_lazy(db.url.expose())
}

/// Applies the migrations of stroma-store, retrying while Postgres is not
/// reachable (at most `attempts`).
pub async fn migrate(store: &PgStore, attempts: u32) -> Result<(), String> {
    let mut delay = Duration::from_millis(500);
    let mut attempt = 1;
    loop {
        match store.migrate().await {
            Ok(()) => return Ok(()),
            Err(err) if attempt < attempts => {
                tracing::warn!(attempt, error = %err, "database not ready, retrying");
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(5));
                attempt += 1;
            }
            Err(err) => return Err(err.to_string()),
        }
    }
}

/// The Postgres inbox.
#[derive(Debug, Clone)]
pub struct PgInbox {
    pool: PgPool,
    wake: Option<Arc<Notify>>,
}

impl PgInbox {
    pub fn new(pool: PgPool) -> Self {
        Self { pool, wake: None }
    }

    /// Wakes the inbox worker after each recorded transaction.
    pub fn waking(mut self, wake: Arc<Notify>) -> Self {
        self.wake = Some(wake);
        self
    }

    async fn record_txn(&self, txn: &Transaction) -> Result<Recorded, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let fresh = sqlx::query(
            "INSERT INTO appservice_txn (txn_id, event_count) VALUES ($1, $2) ON CONFLICT (txn_id) DO NOTHING",
        )
        .bind(&txn.txn_id)
        .bind(i32::try_from(txn.events.len()).unwrap_or(i32::MAX))
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if fresh == 0 {
            tx.rollback().await?;
            return Ok(Recorded {
                duplicate_txn: true,
                new_events: 0,
                duplicate_events: txn.events.len(),
            });
        }
        let mut recorded = Recorded::default();
        for event in &txn.events {
            let written = sqlx::query(
                "INSERT INTO appservice_event (event_id, txn_id, room_id, event_type, sender, state_key, event) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (event_id) DO NOTHING",
            )
            .bind(&event.event_id)
            .bind(&txn.txn_id)
            .bind(&event.room_id)
            .bind(&event.event_type)
            .bind(&event.sender)
            .bind(&event.state_key)
            .bind(Json(&event.raw))
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if written == 0 {
                recorded.duplicate_events += 1;
            } else {
                recorded.new_events += 1;
            }
        }
        tx.commit().await?;
        Ok(recorded)
    }
}

impl TransactionSink for PgInbox {
    async fn record(&self, txn: &Transaction) -> Result<Recorded, SinkError> {
        let out = self
            .record_txn(txn)
            .await
            .map_err(|e| SinkError(e.to_string()))?;
        if let Some(w) = &self.wake {
            w.notify_one();
        }
        Ok(out)
    }
}

async fn mark(
    pool: &PgPool,
    event_id: &str,
    done: bool,
    note: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE appservice_event SET attempts = attempts + 1, last_error = $2, \
         processed_at = CASE WHEN $3 THEN now() ELSE processed_at END WHERE event_id = $1",
    )
    .bind(event_id)
    .bind(note)
    .bind(done)
    .execute(pool)
    .await
    .map(|_| ())
}

/// Processes up to `limit` pending events in order; returns how many were
/// marked processed.
pub async fn process_batch(
    inbound: &Inbound,
    pool: &PgPool,
    limit: i64,
) -> Result<usize, sqlx::Error> {
    let rows: Vec<(String, Json<Value>, i32)> = sqlx::query_as(
        "SELECT event_id, event, attempts FROM appservice_event WHERE processed_at IS NULL ORDER BY seq LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let mut done = 0;
    for (event_id, Json(event), attempts) in rows {
        let command = inbound.is_command(&event).await.unwrap_or(false);
        if command {
            mark(pool, &event_id, true, Some("command")).await?;
        }
        match inbound.handle(&event).await {
            Ok(what) => {
                if !command {
                    mark(pool, &event_id, true, None).await?;
                }
                tracing::info!(event_id = %event_id, outcome = what, "inbound event processed");
                inbound.observe(&event);
            }
            Err(e) if e.is_transient() && !command && attempts + 1 < MAX_ATTEMPTS => {
                mark(pool, &event_id, false, Some(&e.to_string())).await?;
                tracing::warn!(event_id = %event_id, error = %e, "inbound event: retrying later");
                return Ok(done);
            }
            Err(e) => {
                if !command {
                    mark(pool, &event_id, true, Some(&e.to_string())).await?;
                }
                tracing::warn!(event_id = %event_id, error = %e, "inbound event failed");
                inbound.observe(&event);
            }
        }
        done += 1;
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_inbox_migration_keeps_existing_tables() {
        let sql = include_str!("../../stroma-store/migrations/0008_appservice_inbox.sql");
        assert_eq!(sql.matches("CREATE TABLE IF NOT EXISTS").count(), 2);
        assert!(sql.contains("txn_id      text PRIMARY KEY"));
        assert!(sql.contains("event_id     text PRIMARY KEY"));
        assert!(!sql.contains("DROP TABLE"));
    }
}
