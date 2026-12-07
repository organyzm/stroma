// SPDX-License-Identifier: AGPL-3.0-or-later
//! Wiring: the one place that chooses an implementation for each port
//! (store, kinds, transport, Authorizer, Gate, impacts…) and builds the HTTP
//! router. Replacing an implementation (e.g. the Authorizer by stroma-authz)
//! changes this file only (test `tests/wiring.rs`).

use std::sync::Arc;
use std::time::Duration;

use axum::{Router, routing::get};
use sqlx::PgPool;
use stroma_actions::{Authorizer, Catalog, Pipeline};
use stroma_api::{ApiState, OpenIdVerifier, Sessions};
use stroma_graph::ports::kinds::KindSource;
use stroma_graph::ports::store::{ChangeFeed, GraphStore};
use stroma_matrix::inbound::Inbound;
use stroma_matrix::pl_authorizer::PlAuthorizer;
use stroma_matrix::projection::Projection;
use stroma_matrix::state::MatrixState;
use stroma_matrix::transport::appservice::{self, HsToken};
use stroma_matrix::{MatrixApi, MatrixCtx};
use tokio::sync::Notify;

use crate::{config::Config, inbox::PgInbox};

/// Shared state of the health and application-service routes.
#[derive(Debug, Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    /// Postgres, the source of truth (connected lazily).
    pub db: PgPool,
}

/// The implementations the daemon runs with.
#[derive(Debug, Clone)]
pub struct Components {
    /// `PgStore` serves both the store and the change feed.
    pub store: Arc<dyn GraphStore>,
    pub feed: Arc<dyn ChangeFeed>,
    pub kinds: Arc<dyn KindSource>,
    pub matrix: Arc<dyn MatrixApi>,
    pub state: Arc<dyn MatrixState>,
    pub verifier: Arc<dyn OpenIdVerifier>,
    pub public_url: Option<String>,
    pub session_ttl: Duration,
}

/// The Authorizer of this daemon: Matrix power levels in v0 (stroma-authz, 04,
/// replaces this line).
pub fn authorizer(c: &Components) -> Arc<dyn Authorizer> {
    Arc::new(PlAuthorizer::new(
        c.store.clone(),
        c.matrix.clone(),
        c.kinds.clone(),
    ))
}

/// Everything built from the components.
#[derive(Debug, Clone)]
pub struct Assembled {
    pub pipeline: Arc<Pipeline>,
    pub ctx: MatrixCtx,
    pub projection: Projection,
    pub inbound: Inbound,
    /// `/_stroma/v0`.
    pub api: Router,
}

/// Builds the write path (catalog, the given Authorizer, Gate `OpenGate` and
/// no impacts in v0), the projection, the inbound handler and the API.
pub fn assemble(c: &Components, authorizer: Arc<dyn Authorizer>) -> Result<Assembled, String> {
    let catalog = Catalog::builtin().map_err(|e| e.to_string())?;
    let pipeline = Arc::new(
        Pipeline::builder(catalog, c.store.clone(), c.kinds.clone())
            .authorizer(authorizer)
            .build()
            .map_err(|e| e.to_string())?,
    );
    let ctx = MatrixCtx {
        store: c.store.clone(),
        matrix: c.matrix.clone(),
        kinds: c.kinds.clone(),
        state: c.state.clone(),
        public_url: c.public_url.clone(),
    };
    let api = stroma_api::router(ApiState {
        pipeline: pipeline.clone(),
        store: c.store.clone(),
        kinds: c.kinds.clone(),
        sessions: Sessions::new(c.session_ttl),
        verifier: c.verifier.clone(),
        via: c.matrix.via().to_owned(),
    });
    Ok(Assembled {
        projection: Projection::new(ctx.clone(), c.feed.clone()),
        inbound: Inbound::new(ctx.clone(), pipeline.clone()),
        pipeline,
        ctx,
        api,
    })
}

/// Health, readiness and the application-service API (transactions recorded
/// in the Postgres inbox).
pub fn router(state: AppState) -> Router {
    router_with(state, None, Router::new())
}

/// [`router`] plus the API, the inbox waking its worker.
pub fn router_with(state: AppState, wake: Option<Arc<Notify>>, api: Router) -> Router {
    let mut inbox = PgInbox::new(state.db.clone());
    if let Some(w) = wake {
        inbox = inbox.waking(w);
    }
    let appservice = appservice::router(inbox, HsToken::new(state.config.matrix.hs_token.expose()));
    Router::new()
        .route("/healthz", get(crate::health::healthz))
        .route("/readyz", get(crate::health::readyz))
        .with_state(state)
        .merge(appservice)
        .merge(api)
}
