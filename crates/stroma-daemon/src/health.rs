// SPDX-License-Identifier: AGPL-3.0-or-later
//! `GET /healthz`: liveness of the daemon process. `GET /readyz`: Postgres answers.

use axum::{Json, extract::State, http::StatusCode};
use serde::Serialize;

use crate::wiring::AppState;

/// Body of `GET /healthz`.
#[derive(Debug, Serialize)]
pub struct Health {
    pub status: &'static str,
    pub version: &'static str,
    pub event_ns: &'static str,
}

/// Liveness only: answers as soon as the process serves HTTP.
pub async fn healthz() -> Json<Health> {
    Json(Health {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        event_ns: stroma_graph::ns::EVENT_NS,
    })
}

/// Body of `GET /readyz`.
#[derive(Debug, Serialize)]
pub struct Ready {
    pub status: &'static str,
    pub database: &'static str,
}

/// Readiness: 200 when Postgres answers, 503 otherwise.
pub async fn readyz(State(state): State<AppState>) -> (StatusCode, Json<Ready>) {
    match sqlx::query("SELECT 1").execute(&state.db).await {
        Ok(_) => (
            StatusCode::OK,
            Json(Ready {
                status: "ok",
                database: "ok",
            }),
        ),
        Err(err) => {
            tracing::warn!(error = %err, "readiness: database unreachable");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(Ready {
                    status: "unavailable",
                    database: "unreachable",
                }),
            )
        }
    }
}
