// SPDX-License-Identifier: AGPL-3.0-or-later
//! Postgres implementation of `stroma_matrix::state::MatrixState`: command
//! rooms and reconciliation findings (migration `0009_matrix`). A reported
//! finding identical to one recorded in the last 24 hours is not recorded
//! again (periodic reconciliation would repeat it); corrections always are.

use async_trait::async_trait;
use sqlx::PgPool;
use stroma_graph::{RoomId, UserId};
use stroma_matrix::state::{Finding, MatrixState};

#[derive(Debug, Clone)]
pub struct PgMatrixState {
    pool: PgPool,
}

impl PgMatrixState {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl MatrixState for PgMatrixState {
    async fn command_room(&self, room: &RoomId) -> Result<Option<UserId>, String> {
        let user: Option<String> =
            sqlx::query_scalar("SELECT user_id FROM command_rooms WHERE room_id = $1")
                .bind(room.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
        Ok(user.and_then(|u| UserId::parse(&u).ok()))
    }

    async fn set_command_room(&self, room: &RoomId, user: &UserId) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO command_rooms (room_id, user_id) VALUES ($1, $2) \
             ON CONFLICT (room_id) DO UPDATE SET user_id = EXCLUDED.user_id",
        )
        .bind(room.as_str())
        .bind(user.as_str())
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    async fn command_rooms_of(&self, user: &UserId) -> Result<Vec<RoomId>, String> {
        let rooms: Vec<String> =
            sqlx::query_scalar("SELECT room_id FROM command_rooms WHERE user_id = $1")
                .bind(user.as_str())
                .fetch_all(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
        Ok(rooms.iter().filter_map(|r| RoomId::parse(r).ok()).collect())
    }

    async fn command_rooms(&self) -> Result<Vec<RoomId>, String> {
        let rooms: Vec<String> =
            sqlx::query_scalar("SELECT room_id FROM command_rooms ORDER BY room_id")
                .fetch_all(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
        Ok(rooms.iter().filter_map(|r| RoomId::parse(r).ok()).collect())
    }

    async fn record_finding(&self, f: &Finding) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO reconcile_findings (room_id, node_key, finding, detail, outcome) \
             SELECT $1, $2, $3, $4, $5::text WHERE $5::text <> 'reported' OR NOT EXISTS ( \
               SELECT 1 FROM reconcile_findings WHERE room_id = $1 AND finding = $3 AND detail = $4 \
                 AND outcome = $5::text AND at > now() - interval '24 hours')",
        )
        .bind(f.room_id.as_str())
        .bind(f.node.as_ref().map(|k| k.to_string()))
        .bind(&f.finding)
        .bind(&f.detail)
        .bind(f.outcome.as_str())
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
    }
}
