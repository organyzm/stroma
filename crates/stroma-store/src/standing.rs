// SPDX-License-Identifier: AGPL-3.0-or-later
//! Agreements given for good (`standing_approvals`, oz-confirmations): see
//! [`Standings`](stroma_graph::ports::standing::Standings).

use async_trait::async_trait;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use stroma_graph::ports::held::Standing;
use stroma_graph::ports::standing::Standings;
use stroma_graph::ports::store::StoreError;
use stroma_graph::{NodeKey, UserId};

use crate::{db_err, decode_err};

#[derive(Debug, Clone)]
pub struct PgStandings {
    pool: PgPool,
}

impl PgStandings {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn row(r: &PgRow) -> Result<Standing, StoreError> {
    let user: String = r.try_get("user_id").map_err(db_err)?;
    let node: String = r.try_get("node_key").map_err(db_err)?;
    Ok(Standing {
        id: r.try_get("id").map_err(db_err)?,
        user: UserId::parse(&user).map_err(|e| decode_err("standing user", e))?,
        action: r.try_get("action").map_err(db_err)?,
        node: NodeKey::parse(&node).map_err(|e| decode_err("standing node", e))?,
        call_id: r.try_get("call_id").map_err(db_err)?,
        at_ms: r.try_get("at_ms").map_err(db_err)?,
    })
}

const COLS: &str = "SELECT id, user_id, action, node_key, call_id, at_ms FROM standing_approvals";

#[async_trait]
impl Standings for PgStandings {
    async fn add(&self, s: &Standing) -> Result<Standing, StoreError> {
        sqlx::query(
            "INSERT INTO standing_approvals (id, user_id, action, node_key, call_id, at_ms)
             VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (user_id, action, node_key) DO NOTHING",
        )
        .bind(&s.id)
        .bind(s.user.as_str())
        .bind(&s.action)
        .bind(s.node.as_str())
        .bind(&s.call_id)
        .bind(s.at_ms)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        let sql = format!("{COLS} WHERE user_id = $1 AND action = $2 AND node_key = $3");
        let r = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(s.user.as_str())
            .bind(&s.action)
            .bind(s.node.as_str())
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
        row(&r)
    }

    async fn remove(&self, user: &UserId, id: &str) -> Result<bool, StoreError> {
        let done = sqlx::query("DELETE FROM standing_approvals WHERE id = $1 AND user_id = $2")
            .bind(id)
            .bind(user.as_str())
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(done.rows_affected() > 0)
    }

    async fn of(
        &self,
        user: &UserId,
        nodes: Option<&[NodeKey]>,
    ) -> Result<Vec<Standing>, StoreError> {
        let keys: Option<Vec<&str>> = nodes.map(|n| n.iter().map(NodeKey::as_str).collect());
        let sql = format!(
            "{COLS} WHERE user_id = $1 AND ($2::text[] IS NULL OR node_key = ANY($2)) ORDER BY at_ms DESC, id DESC LIMIT 500"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(user.as_str())
            .bind(keys)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
        rows.iter().map(row).collect()
    }
}
