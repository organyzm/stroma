// SPDX-License-Identifier: AGPL-3.0-or-later
//! `GET /healthz`: liveness of the daemon process.

use axum::Json;
use serde::Serialize;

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
