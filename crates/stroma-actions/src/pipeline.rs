// SPDX-License-Identifier: AGPL-3.0-or-later
//! The pipeline: the one path every action call takes.
//!
//! catalog → input schema → targets resolved → kinds → Authorizer → Gate →
//! executor → journal + outbox. Entries (HTTP API, Matrix commands, widget,
//! CLI, MCP) build a [`CallRequest`] with an actor they have checked, and
//! call [`Pipeline::call`] or [`Pipeline::preview`]; nothing else writes.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use stroma_graph::ports::impacts::{ImpactProvider, NoImpacts};
use stroma_graph::ports::kinds::KindSource;
use stroma_graph::ports::store::{CallStatus, GraphStore, StoreError};
use stroma_graph::preview::{Preview, StructurePreview};
use stroma_graph::{Actor, ChangeEvent, NodeId, NodeRef, RuleViolation};

use crate::catalog::Catalog;
use crate::descriptor::{ActionDescriptor, ExecutorRef};
use crate::executor::{BuiltinExecutor, ExecCall, ExecError, ExecMode, Executor};
use crate::journal;
use crate::ports::authorizer::{Authorizer, AuthzDecision, AuthzRequest, AuthzTarget};
use crate::ports::gate::{Gate, GateDecision, GateRequest, OpenGate};

/// A call, as an entry hands it over (the actor already authenticated).
#[derive(Debug, Clone, PartialEq)]
pub struct CallRequest {
    pub actor: Actor,
    pub action: String,
    pub input: Value,
}

/// A call that went through.
#[derive(Debug, Clone, PartialEq)]
pub enum CallOutcome {
    Done {
        call_id: String,
        node: Option<NodeId>,
        changes: Vec<ChangeEvent>,
        output: Value,
    },
    /// Suspended by the Gate (approval): journaled with its input.
    Held { call_id: String, reason: String },
}

/// Why a call did not go through.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CallError {
    #[error("unknown action {0}")]
    UnknownAction(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("{action} is not offered in a space of kind {kind}")]
    KindNotOffered { action: String, kind: String },
    #[error("refused: {0}")]
    Refused(String),
    #[error("denied: {0}")]
    Denied(String),
    #[error(transparent)]
    Rule(RuleViolation),
    #[error(transparent)]
    Store(StoreError),
    #[error("executor: {0}")]
    Executor(String),
}

impl CallError {
    /// How the call is journaled.
    pub fn status(&self) -> CallStatus {
        match self {
            Self::UnknownAction(_)
            | Self::InvalidInput(_)
            | Self::NotFound(_)
            | Self::KindNotOffered { .. } => CallStatus::Rejected,
            Self::Refused(_) => CallStatus::Refused,
            Self::Denied(_) => CallStatus::Denied,
            Self::Rule(_) | Self::Store(_) | Self::Executor(_) => CallStatus::Failed,
        }
    }
}

impl From<StoreError> for CallError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}

impl From<ExecError> for CallError {
    fn from(e: ExecError) -> Self {
        match e {
            ExecError::Unsupported(s) => Self::Executor(format!("unsupported action {s}")),
            ExecError::Invalid(s) => Self::InvalidInput(s),
            ExecError::NotFound(s) => Self::NotFound(s),
            ExecError::Rule(r) => Self::Rule(r),
            ExecError::Store(s) => Self::Store(s),
        }
    }
}

/// A failed call, with the id it was journaled under.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("call {call_id}: {error}")]
pub struct CallFailure {
    pub call_id: String,
    pub error: CallError,
}

/// The write path.
#[derive(Debug, Clone)]
pub struct Pipeline {
    catalog: Arc<Catalog>,
    store: Arc<dyn GraphStore>,
    authorizer: Arc<dyn Authorizer>,
    gate: Arc<dyn Gate>,
    impacts: Arc<dyn ImpactProvider>,
    executors: HashMap<ExecutorRef, Arc<dyn Executor>>,
}

/// Builds a [`Pipeline`]. The Authorizer has no default: it must be chosen.
#[derive(Debug)]
pub struct PipelineBuilder {
    catalog: Catalog,
    store: Arc<dyn GraphStore>,
    authorizer: Option<Arc<dyn Authorizer>>,
    gate: Arc<dyn Gate>,
    impacts: Arc<dyn ImpactProvider>,
    executors: HashMap<ExecutorRef, Arc<dyn Executor>>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BuildError {
    #[error("no Authorizer chosen")]
    NoAuthorizer,
    #[error("action {action} uses executor {executor}, which is not registered")]
    MissingExecutor { action: String, executor: String },
}

impl PipelineBuilder {
    pub fn authorizer(mut self, a: Arc<dyn Authorizer>) -> Self {
        self.authorizer = Some(a);
        self
    }

    pub fn gate(mut self, g: Arc<dyn Gate>) -> Self {
        self.gate = g;
        self
    }

    pub fn impacts(mut self, i: Arc<dyn ImpactProvider>) -> Self {
        self.impacts = i;
        self
    }

    pub fn executor(mut self, name: ExecutorRef, e: Arc<dyn Executor>) -> Self {
        self.executors.insert(name, e);
        self
    }

    pub fn build(self) -> Result<Pipeline, BuildError> {
        let authorizer = self.authorizer.ok_or(BuildError::NoAuthorizer)?;
        for d in self.catalog.list() {
            if !self.executors.contains_key(&d.executor) {
                return Err(BuildError::MissingExecutor {
                    action: d.name.clone(),
                    executor: d.executor.0.clone(),
                });
            }
        }
        Ok(Pipeline {
            catalog: Arc::new(self.catalog),
            store: self.store,
            authorizer,
            gate: self.gate,
            impacts: self.impacts,
            executors: self.executors,
        })
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

impl Pipeline {
    /// Starts a pipeline over `store`, with the built-in executor, an
    /// [`OpenGate`] and no impacts.
    pub fn builder(
        catalog: Catalog,
        store: Arc<dyn GraphStore>,
        kinds: Arc<dyn KindSource>,
    ) -> PipelineBuilder {
        let mut executors: HashMap<ExecutorRef, Arc<dyn Executor>> = HashMap::new();
        executors.insert(
            ExecutorRef::builtin(),
            Arc::new(BuiltinExecutor::new(store.clone(), kinds)),
        );
        PipelineBuilder {
            catalog,
            store,
            authorizer: None,
            gate: Arc::new(OpenGate),
            impacts: Arc::new(NoImpacts),
            executors,
        }
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// Runs one call through the whole path. Every call is journaled.
    pub async fn call(&self, req: CallRequest) -> Result<CallOutcome, CallFailure> {
        let call_id = uuid::Uuid::now_v7().to_string();
        let now = now_ms();
        match self.run(&req, &call_id, now).await {
            Ok(outcome) => Ok(outcome),
            Err(error) => {
                let mut e = journal::entry(&call_id, &req.action, &req.actor, &req.input, now);
                e.status = error.status();
                e.reason = Some(error.to_string());
                if let Err(je) = journal::record(self.store.as_ref(), &e).await {
                    tracing::error!(call_id, error = %je, "journal write failed");
                }
                Err(CallFailure { call_id, error })
            }
        }
    }

    async fn run(
        &self,
        req: &CallRequest,
        call_id: &str,
        now: i64,
    ) -> Result<CallOutcome, CallError> {
        let desc = self.admit(req).await?;
        let targets = self.authorize(desc, req).await?;
        let gate = self
            .gate
            .check(&GateRequest {
                call_id: call_id.to_owned(),
                actor: req.actor.clone(),
                action: req.action.clone(),
                input: req.input.clone(),
                targets,
            })
            .await;
        let entry = journal::entry(call_id, &req.action, &req.actor, &req.input, now);
        match gate {
            GateDecision::Allow => {}
            GateDecision::Deny { reason } => return Err(CallError::Denied(reason)),
            GateDecision::Hold { reason } => {
                let mut e = entry;
                e.status = CallStatus::Held;
                e.reason = Some(reason.clone());
                journal::record(self.store.as_ref(), &e).await?;
                return Ok(CallOutcome::Held {
                    call_id: call_id.to_owned(),
                    reason,
                });
            }
        }
        let exec = self.executor_for(desc)?;
        let call = ExecCall {
            call_id: call_id.to_owned(),
            actor: req.actor.clone(),
            action: req.action.clone(),
            input: req.input.clone(),
            now_ms: now,
        };
        let out = exec.execute(&call, ExecMode::Commit, &entry).await?;
        Ok(CallOutcome::Done {
            call_id: call_id.to_owned(),
            node: out.node,
            changes: out.changes,
            output: out.output,
        })
    }

    /// Exact preview: the same checks up to the Authorizer, then the action
    /// is executed and rolled back; impacts come from the ImpactProvider.
    /// Not journaled; the Gate is not asked.
    pub async fn preview(&self, req: CallRequest) -> Result<Preview, CallError> {
        let desc = self.admit(&req).await?;
        self.authorize(desc, &req).await?;
        let exec = self.executor_for(desc)?;
        let call = ExecCall {
            call_id: format!("preview-{}", uuid::Uuid::now_v7()),
            actor: req.actor.clone(),
            action: req.action.clone(),
            input: req.input.clone(),
            now_ms: now_ms(),
        };
        let entry = journal::entry(
            &call.call_id,
            &req.action,
            &req.actor,
            &req.input,
            call.now_ms,
        );
        let out = exec.execute(&call, ExecMode::DryRun, &entry).await?;
        let structure = StructurePreview {
            action: req.action.clone(),
            node: out.node,
            changes: out.changes,
        };
        let impacts = self.impacts.impacts(&req.actor, &structure).await;
        Ok(Preview { structure, impacts })
    }

    /// Catalog and input schema.
    async fn admit(&self, req: &CallRequest) -> Result<&ActionDescriptor, CallError> {
        let desc = self
            .catalog
            .get(&req.action)
            .ok_or_else(|| CallError::UnknownAction(req.action.clone()))?;
        self.catalog
            .validate(&desc.name, &req.input)
            .map_err(CallError::InvalidInput)?;
        Ok(desc)
    }

    /// Targets resolved, kinds, Authorizer.
    async fn authorize(
        &self,
        desc: &ActionDescriptor,
        req: &CallRequest,
    ) -> Result<Vec<AuthzTarget>, CallError> {
        let targets = self.resolve_targets(desc, &req.input).await?;
        if let (Some(allowed), Some(main)) =
            (&desc.kinds, targets.first().and_then(|t| t.kind.as_ref()))
            && !allowed.contains(main)
        {
            return Err(CallError::KindNotOffered {
                action: desc.name.clone(),
                kind: main.to_string(),
            });
        }
        let request = AuthzRequest {
            actor: req.actor.clone(),
            action: desc.name.clone(),
            targets: targets.clone(),
            input: req.input.clone(),
        };
        match self.authorizer.authorize(&request).await {
            AuthzDecision::Permit => Ok(targets),
            AuthzDecision::Refuse { reason } => Err(CallError::Refused(reason)),
        }
    }

    async fn resolve_targets(
        &self,
        desc: &ActionDescriptor,
        input: &Value,
    ) -> Result<Vec<AuthzTarget>, CallError> {
        let named = |field: &str| input.get(field).and_then(Value::as_str).map(str::to_owned);
        let mut tx = None;
        let mut out = Vec::with_capacity(desc.targets.len());
        for t in &desc.targets {
            let (node, kind) = match named(&t.field) {
                Some(s) => {
                    let r =
                        NodeRef::parse(&s).map_err(|e| CallError::InvalidInput(e.to_string()))?;
                    if tx.is_none() {
                        tx = Some(self.store.begin().await?);
                    }
                    let Some(tx) = tx.as_mut() else {
                        unreachable!()
                    };
                    let resolved = tx
                        .resolve(&r)
                        .await?
                        .ok_or_else(|| CallError::NotFound(s.clone()))?;
                    let node = tx
                        .node(&resolved.key)
                        .await?
                        .ok_or_else(|| CallError::NotFound(s.clone()))?;
                    (Some(resolved.key), Some(node.kind))
                }
                None => (None, None),
            };
            out.push(AuthzTarget {
                role: t.role.clone(),
                permission: t.permission.clone(),
                node,
                kind,
            });
        }
        if let Some(tx) = tx {
            tx.rollback().await?;
        }
        Ok(out)
    }

    fn executor_for(&self, desc: &ActionDescriptor) -> Result<&Arc<dyn Executor>, CallError> {
        self.executors
            .get(&desc.executor)
            .ok_or_else(|| CallError::Executor(format!("no executor {}", desc.executor.0)))
    }
}
