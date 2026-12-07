// SPDX-License-Identifier: AGPL-3.0-or-later
//! The ancestors table, kept in step with edges by difference, in SQL.
//!
//! Adding the edge `parent -> child` adds `P(d, child) * P(parent, a)` paths
//! to every pair (`d` descendant-or-self of the child, `a` ancestor-or-self
//! of the parent); removing it subtracts the same amount and deletes the
//! pairs left with no path. Same arithmetic as
//! [`stroma_graph::ancestors::Closure`], checked against its independent
//! recomputation in the tests.

use std::collections::BTreeSet;

use sqlx::PgConnection;
use stroma_graph::NodeKey;
use stroma_graph::ports::store::StoreError;

use crate::{db_err, decode_err};

/// Pairs touched by the edge $1 (parent) -> $2 (child), with their path counts.
const DELTA: &str = "
    WITH d AS (
        SELECT $2::text AS node, 1::bigint AS paths
        UNION ALL SELECT node, paths FROM ancestors WHERE ancestor = $2
    ), a AS (
        SELECT $1::text AS ancestor, 1::bigint AS paths
        UNION ALL SELECT ancestor, paths FROM ancestors WHERE node = $1
    ), delta AS (
        SELECT d.node, a.ancestor, d.paths * a.paths AS paths FROM d CROSS JOIN a
    )";

/// Records the edge in the ancestors table.
pub async fn link(
    conn: &mut PgConnection,
    parent: &NodeKey,
    child: &NodeKey,
) -> Result<(), StoreError> {
    let sql = format!(
        "{DELTA}
        INSERT INTO ancestors (node, ancestor, paths)
        SELECT node, ancestor, paths FROM delta
        ON CONFLICT (node, ancestor) DO UPDATE SET paths = ancestors.paths + EXCLUDED.paths"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(parent.as_str())
        .bind(child.as_str())
        .execute(&mut *conn)
        .await
        .map_err(db_err)?;
    Ok(())
}

/// Forgets the edge in the ancestors table.
pub async fn unlink(
    conn: &mut PgConnection,
    parent: &NodeKey,
    child: &NodeKey,
) -> Result<(), StoreError> {
    let sql = format!(
        "{DELTA}
        UPDATE ancestors t SET paths = t.paths - delta.paths
        FROM delta WHERE t.node = delta.node AND t.ancestor = delta.ancestor"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(parent.as_str())
        .bind(child.as_str())
        .execute(&mut *conn)
        .await
        .map_err(db_err)?;
    sqlx::query(
        "DELETE FROM ancestors WHERE paths = 0
         AND (node = $1 OR node IN (SELECT node FROM ancestors WHERE ancestor = $1))",
    )
    .bind(child.as_str())
    .execute(&mut *conn)
    .await
    .map_err(db_err)?;
    Ok(())
}

pub async fn ancestors_of(
    conn: &mut PgConnection,
    key: &NodeKey,
) -> Result<BTreeSet<NodeKey>, StoreError> {
    let rows: Vec<String> = sqlx::query_scalar("SELECT ancestor FROM ancestors WHERE node = $1")
        .bind(key.as_str())
        .fetch_all(&mut *conn)
        .await
        .map_err(db_err)?;
    rows.into_iter()
        .map(|s| NodeKey::parse(&s).map_err(|e| decode_err("key", e)))
        .collect()
}

pub async fn descendants_of(
    conn: &mut PgConnection,
    key: &NodeKey,
) -> Result<Vec<NodeKey>, StoreError> {
    let rows: Vec<String> =
        sqlx::query_scalar("SELECT node FROM ancestors WHERE ancestor = $1 ORDER BY node")
            .bind(key.as_str())
            .fetch_all(&mut *conn)
            .await
            .map_err(db_err)?;
    rows.into_iter()
        .map(|s| NodeKey::parse(&s).map_err(|e| decode_err("key", e)))
        .collect()
}

/// `ancestor` is an ancestor of `node`: one index lookup, whatever the depth.
pub async fn is_ancestor(
    conn: &mut PgConnection,
    ancestor: &NodeKey,
    node: &NodeKey,
) -> Result<bool, StoreError> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM ancestors WHERE node = $1 AND ancestor = $2)")
        .bind(node.as_str())
        .bind(ancestor.as_str())
        .fetch_one(&mut *conn)
        .await
        .map_err(db_err)
}

/// Every (node, ancestor, paths) row, ordered (for checks and the nightly comparison).
pub async fn all_rows(conn: &mut PgConnection) -> Result<Vec<(NodeKey, NodeKey, u64)>, StoreError> {
    let rows: Vec<(String, String, i64)> =
        sqlx::query_as("SELECT node, ancestor, paths FROM ancestors ORDER BY node, ancestor")
            .fetch_all(&mut *conn)
            .await
            .map_err(db_err)?;
    rows.into_iter()
        .map(|(n, a, p)| {
            Ok((
                NodeKey::parse(&n).map_err(|e| decode_err("key", e))?,
                NodeKey::parse(&a).map_err(|e| decode_err("key", e))?,
                u64::try_from(p).map_err(|e| decode_err("paths", e))?,
            ))
        })
        .collect()
}
