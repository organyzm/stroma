// SPDX-License-Identifier: AGPL-3.0-or-later
//! Wiring: the one place that chooses an implementation for each port
//! (store, authorizer, gate, transport…) and builds the HTTP router.

use std::sync::Arc;

use axum::{Router, routing::get};
use sqlx::PgPool;
use stroma_matrix::transport::appservice::{self, HsToken};

use crate::{config::Config, inbox::PgInbox};

/// Shared state handed to HTTP handlers and workers.
#[derive(Debug, Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    /// Postgres, the source of truth (connected lazily).
    pub db: PgPool,
}

/// Builds the HTTP router of the daemon: health, readiness and the
/// application-service API (transactions recorded in the Postgres inbox).
pub fn router(state: AppState) -> Router {
    let appservice = appservice::router(
        PgInbox::new(state.db.clone()),
        HsToken::new(state.config.matrix.hs_token.expose()),
    );
    Router::new()
        .route("/healthz", get(crate::health::healthz))
        .route("/readyz", get(crate::health::readyz))
        .with_state(state)
        .merge(appservice)
}
