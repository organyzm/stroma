// SPDX-License-Identifier: AGPL-3.0-or-later
//! Postgres inbox of application-service transactions: the implementation of
//! `stroma_matrix::transport::appservice::TransactionSink` chosen by the daemon.
//!
//! One SQL transaction per Matrix transaction: the transaction ID
//! (`appservice_txn`, primary key) and its events (`appservice_event`, primary
//! key `event_id`) are written together, so the homeserver's acknowledgement
//! means "durably recorded". A replayed transaction ID writes nothing; an event
//! ID already recorded is skipped. Processing the inbox (`processed_at`) is
//! the job of the workers (stroma-03 C).
//!
//! The tables are created at startup (`IF NOT EXISTS`) until they move into the
//! migrations of `stroma-store`.

use std::time::Duration;

use sqlx::{PgPool, postgres::PgPoolOptions, types::Json};
use stroma_matrix::transport::appservice::{Recorded, SinkError, Transaction, TransactionSink};

use crate::config::DatabaseConfig;

/// Schema of the inbox. Idempotent.
pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS appservice_txn (
    txn_id      text PRIMARY KEY,
    received_at timestamptz NOT NULL DEFAULT now(),
    event_count integer NOT NULL
);
CREATE TABLE IF NOT EXISTS appservice_event (
    event_id     text PRIMARY KEY,
    txn_id       text NOT NULL REFERENCES appservice_txn (txn_id),
    room_id      text,
    event_type   text,
    sender       text,
    state_key    text,
    event        jsonb NOT NULL,
    received_at  timestamptz NOT NULL DEFAULT now(),
    processed_at timestamptz
);
CREATE INDEX IF NOT EXISTS appservice_event_unprocessed
    ON appservice_event (received_at) WHERE processed_at IS NULL;
"#;

/// A pool that connects on first use (the daemon starts even if Postgres is late).
pub fn lazy_pool(db: &DatabaseConfig) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(db.max_connections)
        .acquire_timeout(Duration::from_secs(5))
        .connect_lazy(db.url.expose())
}

/// Creates the inbox tables, retrying while Postgres is not reachable (at most `attempts`).
pub async fn ensure_schema(pool: &PgPool, attempts: u32) -> Result<(), sqlx::Error> {
    let mut delay = Duration::from_millis(500);
    let mut attempt = 1;
    loop {
        match sqlx::raw_sql(SCHEMA).execute(pool).await {
            Ok(_) => return Ok(()),
            Err(err) if attempt < attempts => {
                tracing::warn!(attempt, error = %err, "database not ready, retrying");
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(5));
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

/// The Postgres inbox.
#[derive(Debug, Clone)]
pub struct PgInbox {
    pool: PgPool,
}

impl PgInbox {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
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
        self.record_txn(txn)
            .await
            .map_err(|e| SinkError(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_is_idempotent_and_keyed_by_ids() {
        assert!(SCHEMA.matches("CREATE TABLE IF NOT EXISTS").count() == 2);
        assert!(SCHEMA.contains("txn_id      text PRIMARY KEY"));
        assert!(SCHEMA.contains("event_id     text PRIMARY KEY"));
        assert!(!SCHEMA.contains("DROP"));
    }
}
