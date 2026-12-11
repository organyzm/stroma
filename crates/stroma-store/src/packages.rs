// SPDX-License-Identifier: AGPL-3.0-or-later
//! Packages of received actions over Postgres (`action_uploads`, `received_actions`).

use async_trait::async_trait;
use sqlx::{PgPool, Row};
use stroma_graph::ports::packages::{PackageStore, ReceivedPackage, UPLOAD_TTL_MS, Upload};
use stroma_graph::ports::store::StoreError;

use crate::db_err;

#[derive(Debug, Clone)]
pub struct PgPackages {
    pool: PgPool,
}

impl PgPackages {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn row(r: &sqlx::postgres::PgRow) -> Result<ReceivedPackage, StoreError> {
    let version: i32 = r.try_get("version").map_err(db_err)?;
    Ok(ReceivedPackage {
        id: r.try_get("id").map_err(db_err)?,
        version: u32::try_from(version).unwrap_or(1),
        package: r.try_get("package").map_err(db_err)?,
        created_by: r.try_get("created_by").map_err(db_err)?,
        created_at_ms: r.try_get("created_at_ms").map_err(db_err)?,
        updated_by: r.try_get("updated_by").map_err(db_err)?,
        updated_at_ms: r.try_get("updated_at_ms").map_err(db_err)?,
    })
}

macro_rules! select {
    () => {
        "SELECT id, version, package, created_by, created_at_ms, updated_by, updated_at_ms FROM received_actions"
    };
}

#[async_trait]
impl PackageStore for PgPackages {
    async fn put_upload(&self, u: &Upload) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM action_uploads WHERE at_ms < $1")
            .bind(u.at_ms - UPLOAD_TTL_MS)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        sqlx::query(
            "INSERT INTO action_uploads (id, user_id, bytes, at_ms) VALUES ($1, $2, $3, $4)",
        )
        .bind(&u.id)
        .bind(&u.user)
        .bind(&u.bytes)
        .bind(u.at_ms)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn upload(&self, id: &str) -> Result<Option<Upload>, StoreError> {
        let r = sqlx::query("SELECT id, user_id, bytes, at_ms FROM action_uploads WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?;
        r.map(|r| {
            Ok(Upload {
                id: r.try_get("id").map_err(db_err)?,
                user: r.try_get("user_id").map_err(db_err)?,
                bytes: r.try_get("bytes").map_err(db_err)?,
                at_ms: r.try_get("at_ms").map_err(db_err)?,
            })
        })
        .transpose()
    }

    async fn save(&self, p: &ReceivedPackage) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO received_actions (id, version, package, created_by, created_at_ms, updated_by, updated_at_ms)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (id) DO UPDATE SET version = EXCLUDED.version, package = EXCLUDED.package,
               updated_by = EXCLUDED.updated_by, updated_at_ms = EXCLUDED.updated_at_ms",
        )
        .bind(&p.id)
        .bind(i32::try_from(p.version).unwrap_or(i32::MAX))
        .bind(&p.package)
        .bind(&p.created_by)
        .bind(p.created_at_ms)
        .bind(p.updated_by.as_deref())
        .bind(p.updated_at_ms)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn remove(&self, id: &str) -> Result<bool, StoreError> {
        let n = sqlx::query("DELETE FROM received_actions WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?
            .rows_affected();
        Ok(n > 0)
    }

    async fn get(&self, id: &str) -> Result<Option<ReceivedPackage>, StoreError> {
        let r = sqlx::query(concat!(select!(), " WHERE id = $1"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?;
        r.as_ref().map(row).transpose()
    }

    async fn list(&self) -> Result<Vec<ReceivedPackage>, StoreError> {
        let rows = sqlx::query(concat!(select!(), " ORDER BY created_at_ms, id"))
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
        rows.iter().map(row).collect()
    }
}
