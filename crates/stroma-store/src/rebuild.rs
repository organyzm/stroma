// SPDX-License-Identifier: AGPL-3.0-or-later
//! Rebuild of the derived data from the source tables (`stroma rebuild`):
//! the ancestors table, recomputed from the edges and compared with what is
//! stored; with `fix`, the differences are written, the two tables locked
//! for the time of it (writes of the graph wait).

use std::collections::BTreeMap;

use serde::Serialize;
use stroma_graph::NodeKey;
use stroma_graph::ancestors::{Closure, has_cycle};
use stroma_graph::ports::store::StoreError;

use crate::{PgStore, ancestors, db_err, decode_err};

/// What differs between the stored ancestors table and the edges.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct AncestorsReport {
    pub nodes: usize,
    pub edges: usize,
    pub rows: usize,
    /// Rows the edges imply that are missing or hold another count.
    pub missing: Vec<(String, String, u64)>,
    /// Rows stored that the edges do not imply (or with another count).
    pub extra: Vec<(String, String, u64)>,
    pub fixed: bool,
}

impl AncestorsReport {
    pub fn differences(&self) -> usize {
        self.missing.len() + self.extra.len()
    }
}

/// Recomputes the ancestors table from the edges and compares; `fix` writes the difference.
pub async fn ancestors_table(store: &PgStore, fix: bool) -> Result<AncestorsReport, StoreError> {
    let mut tx = store.pool().begin().await.map_err(db_err)?;
    if fix {
        sqlx::query("LOCK TABLE edges, ancestors IN EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
    }
    let nodes: i64 = sqlx::query_scalar("SELECT count(*) FROM nodes")
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
    let edges: Vec<(String, String)> =
        sqlx::query_as("SELECT child, parent FROM edges ORDER BY child, position")
            .fetch_all(&mut *tx)
            .await
            .map_err(db_err)?;
    let mut parents: BTreeMap<NodeKey, Vec<NodeKey>> = BTreeMap::new();
    for (c, p) in &edges {
        let c = NodeKey::parse(c).map_err(|e| decode_err("key", e))?;
        let p = NodeKey::parse(p).map_err(|e| decode_err("key", e))?;
        parents.entry(c).or_default().push(p);
    }
    if has_cycle(&parents) {
        return Err(StoreError::Conflict(
            "the edges hold a cycle: the ancestors table cannot be rebuilt".into(),
        ));
    }
    let want: BTreeMap<(NodeKey, NodeKey), u64> = Closure::recompute(&parents)
        .rows()
        .into_iter()
        .map(|(n, a, p)| ((n, a), p))
        .collect();
    let have: BTreeMap<(NodeKey, NodeKey), u64> = ancestors::all_rows(&mut tx)
        .await?
        .into_iter()
        .map(|(n, a, p)| ((n, a), p))
        .collect();
    let row = |(n, a): &(NodeKey, NodeKey), p: u64| (n.to_string(), a.to_string(), p);
    let mut report = AncestorsReport {
        nodes: usize::try_from(nodes).unwrap_or_default(),
        edges: edges.len(),
        rows: have.len(),
        ..AncestorsReport::default()
    };
    for (k, p) in &want {
        if have.get(k) != Some(p) {
            report.missing.push(row(k, *p));
        }
    }
    for (k, p) in &have {
        if want.get(k) != Some(p) {
            report.extra.push(row(k, *p));
        }
    }
    if fix && report.differences() > 0 {
        for (n, a, _) in &report.extra {
            sqlx::query("DELETE FROM ancestors WHERE node = $1 AND ancestor = $2")
                .bind(n)
                .bind(a)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
        }
        for (n, a, p) in &report.missing {
            sqlx::query(
                "INSERT INTO ancestors (node, ancestor, paths) VALUES ($1, $2, $3)
                 ON CONFLICT (node, ancestor) DO UPDATE SET paths = EXCLUDED.paths",
            )
            .bind(n)
            .bind(a)
            .bind(i64::try_from(*p).unwrap_or(i64::MAX))
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }
        report.fixed = true;
    }
    tx.commit().await.map_err(db_err)?;
    Ok(report)
}
