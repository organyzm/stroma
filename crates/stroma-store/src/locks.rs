// SPDX-License-Identifier: AGPL-3.0-or-later
//! Advisory locks, held until the end of the transaction.
//!
//! One lock per root of the graph: a write takes the locks of every root
//! above the nodes it touches, so writes under a common root run one after
//! the other and two concurrent moves cannot close a cycle. Roots are read
//! before locking: after taking the locks they are read again, and any new
//! root is locked too (a deadlock between two such writes is detected by
//! Postgres and reported as [`StoreError::Retry`]).

use std::collections::BTreeSet;

use sqlx::PgConnection;
use stroma_graph::NodeKey;
use stroma_graph::ports::store::StoreError;

use crate::db_err;

/// Advisory lock class of graph roots ("ST" + 1).
pub const LOCK_CLASS_ROOT: i32 = 0x5354_0001;
/// Advisory lock class of the outbox ("ST" + 2).
pub const LOCK_CLASS_OUTBOX: i32 = 0x5354_0002;

/// Lock id of a root (FNV-1a, 32 bits). Two roots sharing an id only
/// serialise more than needed.
pub fn root_lock_id(root: &str) -> i32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in root.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    i32::from_ne_bytes(h.to_ne_bytes())
}

/// Roots above the given nodes (a node without parent is its own root).
const ROOTS: &str = "
    SELECT a.ancestor FROM ancestors a
     WHERE a.node = ANY($1::text[])
       AND NOT EXISTS (SELECT 1 FROM edges e WHERE e.child = a.ancestor)
    UNION
    SELECT u.k FROM unnest($1::text[]) AS u(k)
     WHERE NOT EXISTS (SELECT 1 FROM edges e WHERE e.child = u.k)";

pub async fn roots_of(
    conn: &mut PgConnection,
    nodes: &[NodeKey],
) -> Result<Vec<String>, StoreError> {
    let keys: Vec<String> = nodes.iter().map(|k| k.as_str().to_owned()).collect();
    sqlx::query_scalar(ROOTS)
        .bind(&keys[..])
        .fetch_all(&mut *conn)
        .await
        .map_err(db_err)
}

/// Locks every root above `nodes` not already in `held`.
pub async fn lock_roots(
    conn: &mut PgConnection,
    nodes: &[NodeKey],
    held: &mut BTreeSet<i32>,
) -> Result<(), StoreError> {
    if nodes.is_empty() {
        return Ok(());
    }
    for _ in 0..8 {
        let mut wanted: Vec<i32> = roots_of(conn, nodes)
            .await?
            .iter()
            .map(|r| root_lock_id(r))
            .filter(|id| !held.contains(id))
            .collect();
        if wanted.is_empty() {
            return Ok(());
        }
        wanted.sort_unstable();
        wanted.dedup();
        for id in wanted {
            sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
                .bind(LOCK_CLASS_ROOT)
                .bind(id)
                .execute(&mut *conn)
                .await
                .map_err(db_err)?;
            held.insert(id);
        }
    }
    Err(StoreError::Retry(
        "the roots kept changing while locking".into(),
    ))
}

/// Serialises appends to the outbox until commit.
pub async fn lock_outbox(conn: &mut PgConnection) -> Result<(), StoreError> {
    sqlx::query("SELECT pg_advisory_xact_lock($1, 0)")
        .bind(LOCK_CLASS_OUTBOX)
        .execute(&mut *conn)
        .await
        .map_err(db_err)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_ids_are_stable() {
        assert_eq!(root_lock_id("k3x9a2"), root_lock_id("k3x9a2"));
        assert_ne!(root_lock_id("k3x9a2"), root_lock_id("k3x9a3"));
        // FNV-1a of the empty string.
        assert_eq!(
            root_lock_id(""),
            i32::from_ne_bytes(0x811c_9dc5u32.to_ne_bytes())
        );
    }
}
