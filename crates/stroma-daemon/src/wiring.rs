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
//! checked from a device. Inside it, the approval Gate (stroma-approval)
//! holds the actions of the model's `approvals:`; the core checks decisions
//! with the model (access port) and the runner plays the approval flows,
//! writing through Stroma's device.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use stroma_approval::{ApprovalGate, By, Flows, Notifier, Policy, Rule, Rules, Runner, When};
use stroma_authz::model::{ApprovalWhen, Model};
use stroma_graph::UserId;

use axum::{Router, routing::get};
use sqlx::PgPool;
use stroma_actions::{Authorizer, Catalog, Clock, ExecutorRef, Pipeline, SystemClock};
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
    /// Approvals (stroma-approval); `None`: the model's rules with the
    /// default flow and no agents.
    pub approval: Option<ApprovalWiring>,
}

/// The parts of stroma-approval chosen by the daemon.
#[derive(Debug, Clone)]
pub struct ApprovalWiring {
    pub policy: Arc<Policy>,
    /// Accounts that are agents (`[agents] users`).
    pub agents: BTreeSet<UserId>,
}

/// The approval policy of a model: its `approvals:`, with the flows known
/// and the delays of the configuration.
pub fn approval_policy(
    model: &Model,
    flows: Flows,
    params: BTreeMap<String, String>,
) -> Result<Policy, String> {
    let mut rules = Rules::new();
    for (action, spec) in &model.approvals {
        rules.insert(
            action.clone(),
            Rule {
                by: By::parse(&spec.by),
                when: match spec.when {
                    ApprovalWhen::Always => When::Always,
                    ApprovalWhen::Agent => When::Agent,
                },
                flow: spec.flow.clone(),
                params: spec.params.clone(),
            },
        );
    }
    Policy::new(rules, flows, params).map_err(|e| e.to_string())
}

/// Stroma's device writes the messages of the approval flows, each in the
/// person's encrypted command room.
#[derive(Debug, Clone)]
pub struct DeviceNotifier(pub DeviceHandle);

#[async_trait]
impl Notifier for DeviceNotifier {
    async fn send_to(&self, user: &UserId, content: Value) -> Result<(String, String), String> {
        self.0.send_to(user, content).await
    }
}

/// Without requests from devices: no command room to write to.
#[derive(Debug, Clone, Copy)]
struct NoNotifier;

#[async_trait]
impl Notifier for NoNotifier {
    async fn send_to(&self, _user: &UserId, _content: Value) -> Result<(String, String), String> {
        Err("requests from devices are not enabled: no encrypted command room to ask in".into())
    }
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
    /// The approval flows (stroma-approval), one pass per tick.
    pub runner: Runner,
    /// `/_stroma/v0`.
    pub api: Router,
}

/// Builds the write path (catalog with the actions of roles, the given
/// Authorizer, Gate (device-only actions around approvals), the impacts of the model), the projection,
/// the inbound handler, the room membership worker and the API.
pub fn assemble(c: &Components, authorizer: Arc<dyn Authorizer>) -> Result<Assembled, String> {
    let mut catalog = Catalog::builtin().map_err(|e| e.to_string())?;
    stroma_authz::executor::register(&mut catalog).map_err(|e| e.to_string())?;
    if c.requests.is_some() {
        stroma_requests::vouch::register(&mut catalog).map_err(|e| e.to_string())?;
    }
    let approval = match &c.approval {
        Some(a) => a.clone(),
        None => ApprovalWiring {
            policy: Arc::new(approval_policy(
                c.authz.model(),
                Flows::with_default(),
                BTreeMap::new(),
            )?),
            agents: BTreeSet::new(),
        },
    };
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let approval_gate = ApprovalGate::new(approval.policy.clone(), c.authz.clone(), clock.clone());
    let gate = DeviceGate::new(Arc::new(approval_gate), c.authz.model().device.clone());
    let mut builder = Pipeline::builder(catalog, c.store.clone(), c.kinds.clone())
        .authorizer(authorizer)
        .gate(Arc::new(gate))
        .access(c.authz.clone())
        .clock(clock.clone())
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
            agents: Arc::new(approval.agents.clone()),
        }));
        api = api.merge(stroma_requests::verify::router(
            Arc::new(r.handle.clone()),
            r.verify_code.clone(),
        ));
    }
    let notifier: Arc<dyn Notifier> = match &c.requests {
        Some(r) => Arc::new(DeviceNotifier(r.handle.clone())),
        None => Arc::new(NoNotifier),
    };
    let runner = Runner::new(
        pipeline.clone(),
        c.store.clone(),
        approval.policy.clone(),
        notifier,
        clock,
    )
    .with_feed(c.feed.clone())
    .with_agents(approval.agents.clone());
    Ok(Assembled {
        runner,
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
