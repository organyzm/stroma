// SPDX-License-Identifier: AGPL-3.0-or-later
//! Wiring: the one place that chooses an implementation for each port
//! (store, authorizer, gate, transport…) and builds the HTTP router.

use std::sync::Arc;

use axum::{Router, routing::get};

use crate::config::Config;

/// Shared state handed to HTTP handlers and workers.
#[derive(Debug, Clone)]
pub struct AppState {
    pub config: Arc<Config>,
}

/// Builds the HTTP router of the daemon.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(crate::health::healthz))
        .with_state(state)
}
