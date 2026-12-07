// SPDX-License-Identifier: AGPL-3.0-or-later
//! Wiring: the one place that chooses an implementation for each port
//! (store, kinds, transport, Authorizer, Gate, impacts…) and builds the HTTP
//! router. Replacing an implementation changes this file only (test
//! `tests/wiring.rs`): the Authorizer is the model of stroma-authz
//! ([`authorizer`]), which also gives the access port (tree filtered by
//! `view`, room audiences), the impacts of previews and the `role.*` actions.

use std::sync::Arc;
use std::time::Duration;

use axum::{Router, routing::get};
use sqlx::PgPool;
use stroma_actions::{Authorizer, Catalog, ExecutorRef, Pipeline};
use stroma_api::{ApiState, OpenIdVerifier, Sessions};
use stroma_authz::Authz;
use stroma_authz::executor::{AuthzExecutor, EXECUTOR};
use stroma_authz::rooms::Rooms;
use stroma_graph::ports::kinds::KindSource;
use stroma_graph::ports::store::{ChangeFeed, GraphStore};
use stroma_matrix::inbound::Inbound;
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
    /// The authorization model (roles in Postgres, tuples in OpenFGA).
    pub authz: Arc<Authz>,
}

/// The Authorizer of this daemon: the model of stroma-authz.
pub fn authorizer(c: &Components) -> Arc<dyn Authorizer> {
    c.authz.clone()
}

/// Everything built from the components.
#[derive(Debug, Clone)]
pub struct Assembled {
    pub pipeline: Arc<Pipeline>,
    pub ctx: MatrixCtx,
    pub projection: Projection,
    pub inbound: Inbound,
    /// Room membership from roles (stroma-authz).
    pub rooms: Rooms,
    /// `/_stroma/v0`.
    pub api: Router,
}

/// Builds the write path (catalog with the actions of roles, the given
/// Authorizer, Gate `OpenGate`, the impacts of the model), the projection,
/// the inbound handler, the room membership worker and the API.
pub fn assemble(c: &Components, authorizer: Arc<dyn Authorizer>) -> Result<Assembled, String> {
    let mut catalog = Catalog::builtin().map_err(|e| e.to_string())?;
    stroma_authz::executor::register(&mut catalog).map_err(|e| e.to_string())?;
    let pipeline = Arc::new(
        Pipeline::builder(catalog, c.store.clone(), c.kinds.clone())
            .authorizer(authorizer)
            .executor(
                ExecutorRef(EXECUTOR.to_owned()),
                Arc::new(AuthzExecutor::new(c.authz.clone())),
            )
            .impacts(c.authz.clone())
            .build()
            .map_err(|e| e.to_string())?,
    );
    let ctx = MatrixCtx {
        store: c.store.clone(),
        matrix: c.matrix.clone(),
        kinds: c.kinds.clone(),
        state: c.state.clone(),
        public_url: c.public_url.clone(),
        access: c.authz.clone(),
    };
    let api = stroma_api::router(ApiState {
        pipeline: pipeline.clone(),
        store: c.store.clone(),
        kinds: c.kinds.clone(),
        sessions: Sessions::new(c.session_ttl),
        verifier: c.verifier.clone(),
        via: c.matrix.via().to_owned(),
        access: c.authz.clone(),
    });
    Ok(Assembled {
        projection: Projection::new(ctx.clone(), c.feed.clone()),
        inbound: Inbound::new(ctx.clone(), pipeline.clone()),
        rooms: Rooms::new(c.authz.clone(), c.matrix.clone()),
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
