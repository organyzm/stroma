// SPDX-License-Identifier: AGPL-3.0-or-later
//! Postgres storage for the Stroma graph: nodes, edges, the ancestors table,
//! slug history, kind sets, the change outbox and the call journal.
//!
//! Postgres is the source of truth; Matrix is a projection of it. Implements
//! the ports of `stroma-graph` ([`GraphStore`](stroma_graph::ports::store::GraphStore),
//! [`ChangeFeed`](stroma_graph::ports::store::ChangeFeed)) and depends on no
//! other `stroma-*` crate (checked in CI by `ci/check-deps.py`).
//!
//! Queries are checked at run time (`sqlx::query`, no database at build
//! time); the tests run against the Postgres service of the CI.

pub mod ancestors;
pub mod locks;
pub mod outbox;
pub mod packages;
pub mod pg_store;
pub mod rebuild;
pub mod standing;

pub use packages::PgPackages;
pub use pg_store::{MIGRATOR, PgStore, PgTx};
pub use standing::PgStandings;
pub use stroma_graph;

use stroma_graph::ports::store::StoreError;

/// Maps a database error to the store port's errors.
pub(crate) fn db_err(e: sqlx::Error) -> StoreError {
    if let Some(db) = e.as_database_error() {
        let msg = db.message().to_owned();
        match db.code().as_deref() {
            Some("40P01" | "40001") => return StoreError::Retry(msg),
            Some("23505") => return StoreError::Conflict(msg),
            Some("23503") => return StoreError::NotFound(msg),
            _ => {}
        }
    }
    StoreError::Backend(e.to_string())
}

pub(crate) fn decode_err(what: &str, e: impl std::fmt::Display) -> StoreError {
    StoreError::Backend(format!("cannot decode {what}: {e}"))
}
