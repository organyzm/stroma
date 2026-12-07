// SPDX-License-Identifier: AGPL-3.0-or-later
//! Wiring: the one place that chooses an implementation for each port
//! (store, kinds, transport, Authorizer, Gate, impacts…) and builds the HTTP
//! router. Replacing an implementation changes this file only (test
//! `tests/wiring.rs`): the Authorizer is the model of stroma-authz
//! ([`authorizer`]), which also gives the access port (tree filtered by
//! `view`, room audiences), the impacts of previews and the `role.*` actions.
//! With requests from devices enabled (stroma-requests), the encrypted command
//! rooms are a second Matrix entry of the same write path, `member.vouch` is
//! in the catalog and `/_stroma/verify` is served; whatever the
//! configuration, the Gate keeps the model's `device:` actions for callers
//! checked from a device.

use std::sync::Arc;
use std::time::Duration;

use axum::{Router, routing::get};
use sqlx::PgPool;
use stroma_actions::{Authorizer, Catalog, ExecutorRef, OpenGate, Pipeline};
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
use stroma_requests::{DeviceGate, DeviceHandle, IdentityMode, Processor, RequestStore};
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
    /// Requests from devices (stroma-requests); `None`: not enabled.
    pub requests: Option<RequestsWiring>,
}

/// The parts of stroma-requests chosen by the daemon.
#[derive(Debug, Clone)]
pub struct RequestsWiring {
    /// Stroma's device, set once it runs.
    pub handle: DeviceHandle,
    pub store: Arc<dyn RequestStore>,
    pub mode: IdentityMode,
    /// Sign-in code of the verification page.
    pub verify_code: String,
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
    /// Requests of the encrypted command rooms (stroma-requests), if enabled.
    pub processor: Option<Arc<Processor>>,
    /// `/_stroma/v0`.
    pub api: Router,
}

/// Builds the write path (catalog with the actions of roles, the given
/// Authorizer, Gate `OpenGate`, the impacts of the model), the projection,
/// the inbound handler, the room membership worker and the API.
pub fn assemble(c: &Components, authorizer: Arc<dyn Authorizer>) -> Result<Assembled, String> {
    let mut catalog = Catalog::builtin().map_err(|e| e.to_string())?;
    stroma_authz::executor::register(&mut catalog).map_err(|e| e.to_string())?;
    if c.requests.is_some() {
        stroma_requests::vouch::register(&mut catalog).map_err(|e| e.to_string())?;
    }
    let gate = DeviceGate::new(Arc::new(OpenGate), c.authz.model().device.clone());
    let mut builder = Pipeline::builder(catalog, c.store.clone(), c.kinds.clone())
        .authorizer(authorizer)
        .gate(Arc::new(gate))
        .executor(
            ExecutorRef(EXECUTOR.to_owned()),
            Arc::new(AuthzExecutor::new(c.authz.clone())),
        )
        .impacts(c.authz.clone());
    if let Some(r) = &c.requests {
        builder = builder.executor(
            ExecutorRef(stroma_requests::vouch::EXECUTOR.to_owned()),
            Arc::new(stroma_requests::RequestsExecutor::new(
                c.store.clone(),
                r.store.clone(),
                Arc::new(r.handle.clone()),
            )),
        );
    }
    let pipeline = Arc::new(builder.build().map_err(|e| e.to_string())?);
    let ctx = MatrixCtx {
        store: c.store.clone(),
        matrix: c.matrix.clone(),
        kinds: c.kinds.clone(),
        state: c.state.clone(),
        public_url: c.public_url.clone(),
        access: c.authz.clone(),
    };
    let mut api = stroma_api::router(ApiState {
        pipeline: pipeline.clone(),
        store: c.store.clone(),
        kinds: c.kinds.clone(),
        sessions: Sessions::new(c.session_ttl),
        verifier: c.verifier.clone(),
        via: c.matrix.via().to_owned(),
        access: c.authz.clone(),
    });
    let mut inbound = Inbound::new(ctx.clone(), pipeline.clone());
    let mut processor = None;
    if let Some(r) = &c.requests {
        inbound = inbound.with_secure_rooms(Arc::new(r.handle.clone()));
        processor = Some(Arc::new(Processor {
            ctx: ctx.clone(),
            pipeline: pipeline.clone(),
            store: r.store.clone(),
            mode: r.mode,
        }));
        api = api.merge(stroma_requests::verify::router(
            Arc::new(r.handle.clone()),
            r.verify_code.clone(),
        ));
    }
    Ok(Assembled {
        projection: Projection::new(ctx.clone(), c.feed.clone()),
        inbound,
        processor,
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
