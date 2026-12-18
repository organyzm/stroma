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

use serde_json::{Value, json};
use stroma_graph::ports::held::{Approver, HeldCall, HeldEvent, HeldState};
use stroma_graph::ports::impacts::{ImpactProvider, NoImpacts};
use stroma_graph::ports::kinds::KindSource;
use stroma_graph::ports::store::{CallStatus, GraphStore, StoreError};
use stroma_graph::preview::{GatePreview, Preview, StructurePreview};
use stroma_graph::{Actor, ChangeEvent, IdentityTrust, NodeId, NodeKey, NodeRef, RuleViolation};

use crate::catalog::Catalog;
use crate::descriptor::{ActionDescriptor, ExecutorKind, ExecutorRef};
use crate::executor::{BuiltinExecutor, ExecCall, ExecError, ExecMode, Executor};
use crate::held::{self as core_held, CORE_EXECUTOR};
use crate::journal;
use crate::manifest::MAX_DEPTH;
use crate::ports::access::Access;
use crate::ports::authorizer::{Authorizer, AuthzDecision, AuthzRequest, AuthzTarget};
use crate::ports::gate::{Gate, GateDecision, GateRequest, Hold, OpenGate};
use crate::reads::{self, READS_EXECUTOR, ReadExecutor};

/// A call, as an entry hands it over (the actor already authenticated).
#[derive(Debug, Clone, PartialEq)]
pub struct CallRequest {
    pub actor: Actor,
    pub action: String,
    pub input: Value,
}

/// The flow of a proposal the Gate did not hold itself (the default approval
/// flow of stroma-approval; an unknown name falls back to it).
pub const PROPOSAL_FLOW: &str = "stroma/default/approval";

/// Why a call may only be proposed, who holds the right to approve it, and
/// the target it is held on when not the call's node (a joint call).
pub(crate) type Proposal = (String, String, Option<String>);

/// A proposal never runs on the proposer's authority: when the Gate lets it
/// through, it waits for who holds `by` on its node, or on the target `on`
/// of a joint call (default flow).
fn self_hold(
    gate: GateDecision,
    proposed: Option<&Proposal>,
    targets: &[AuthzTarget],
) -> GateDecision {
    match (gate, proposed) {
        (GateDecision::Allow, Some((reason, by, on))) => GateDecision::Hold(Hold {
            reason: reason.clone(),
            by: Approver::Permission(by.clone()),
            node: match on {
                Some(on) => targets
                    .iter()
                    .find(|t| t.role == *on)
                    .and_then(|t| t.node.clone()),
                None => main_node(targets),
            },
            expires_at_ms: 0,
            flow: PROPOSAL_FLOW.to_owned(),
            // Someone else decides a proposal: from her device (rule R3).
            level: stroma_graph::ports::held::Level::Device,
        }),
        (g, _) => g,
    }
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
    /// An action it depends on was revoked.
    #[error("unavailable: {0}")]
    Unavailable(String),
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
            | Self::KindNotOffered { .. }
            | Self::Unavailable(_) => CallStatus::Rejected,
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
            ExecError::Failed(s) => Self::Executor(s),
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

/// The time of the core (milliseconds since the epoch): the system clock,
/// or a clock of the tests.
pub trait Clock: Send + Sync + std::fmt::Debug {
    fn now_ms(&self) -> i64;
}

/// The system clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        now_ms()
    }
}

/// The write path.
#[derive(Debug, Clone)]
pub struct Pipeline {
    pub(crate) catalog: Arc<Catalog>,
    pub(crate) store: Arc<dyn GraphStore>,
    authorizer: Arc<dyn Authorizer>,
    gate: Arc<dyn Gate>,
    impacts: Arc<dyn ImpactProvider>,
    executors: HashMap<ExecutorRef, Arc<dyn Executor>>,
    /// Who holds a permission where: checks the deciders of held calls.
    pub(crate) access: Option<Arc<dyn Access>>,
    pub(crate) clock: Arc<dyn Clock>,
    /// The least identity a decision on a held call comes from
    /// (`[approval] identity`): `Verified` (default) or `Tofu`.
    pub(crate) decision_identity: IdentityTrust,
    /// Agreements given for good (`approval.decide` with `always`, `approval.forget`).
    pub(crate) standings: Option<Arc<dyn crate::Standings>>,
}

/// Builds a [`Pipeline`]. The Authorizer has no default: it must be chosen.
#[derive(Debug)]
pub struct PipelineBuilder {
    catalog: Arc<Catalog>,
    store: Arc<dyn GraphStore>,
    authorizer: Option<Arc<dyn Authorizer>>,
    gate: Arc<dyn Gate>,
    impacts: Arc<dyn ImpactProvider>,
    executors: HashMap<ExecutorRef, Arc<dyn Executor>>,
    access: Option<Arc<dyn Access>>,
    clock: Arc<dyn Clock>,
    decision_identity: IdentityTrust,
    names: Option<Arc<dyn crate::Names>>,
    standings: Option<Arc<dyn crate::Standings>>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BuildError {
    #[error("no Authorizer chosen")]
    NoAuthorizer,
    #[error("action {action} uses executor {executor}, which is not registered")]
    MissingExecutor { action: String, executor: String },
}

impl PipelineBuilder {
    /// The catalog the pipeline will run, shared (executors that change it: received actions).
    pub fn catalog_handle(&self) -> Arc<Catalog> {
        self.catalog.clone()
    }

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

    /// The access port, which tells whether a decider holds the right a
    /// held call waits for. Without it, only `by: self` decisions pass.
    pub fn access(mut self, a: Arc<dyn Access>) -> Self {
        self.access = Some(a);
        self
    }

    /// People's display names for the reads (`space.people`, stroma-18).
    pub fn names(mut self, n: Arc<dyn crate::Names>) -> Self {
        self.names = Some(n);
        self
    }

    pub fn clock(mut self, c: Arc<dyn Clock>) -> Self {
        self.clock = c;
        self
    }

    /// The least identity a decision comes from: `Verified` (default: emojis
    /// on Stroma's page, or a vouch) or `Tofu` (the identity pinned on the
    /// person's first encrypted request, for deployments without an operator
    /// to verify everyone). A decision still comes from the person's device.
    pub fn decision_identity(mut self, t: IdentityTrust) -> Self {
        self.decision_identity = t;
        self
    }

    /// Where agreements given for good are kept ("always allow here"): without it, `always` is
    /// refused and `approval.forget` finds nothing.
    pub fn standings(mut self, s: Arc<dyn crate::Standings>) -> Self {
        self.standings = Some(s);
        self
    }

    pub fn build(self) -> Result<Pipeline, BuildError> {
        let authorizer = self.authorizer.ok_or(BuildError::NoAuthorizer)?;
        let catalog = self.catalog;
        let mut executors = self.executors;
        executors.insert(
            ExecutorRef(READS_EXECUTOR.to_owned()),
            Arc::new({
                let r = ReadExecutor::new(self.store.clone(), catalog.clone(), self.access.clone());
                match &self.names {
                    Some(n) => r.with_names(n.clone()),
                    None => r,
                }
            }),
        );
        for d in catalog.list() {
            if d.executor.0 != CORE_EXECUTOR
                && d.kind != ExecutorKind::Actions
                && !executors.contains_key(&d.executor)
            {
                return Err(BuildError::MissingExecutor {
                    action: d.name.clone(),
                    executor: d.executor.0.clone(),
                });
            }
        }
        Ok(Pipeline {
            catalog,
            store: self.store,
            authorizer,
            gate: self.gate,
            impacts: self.impacts,
            executors,
            access: self.access,
            clock: self.clock,
            decision_identity: self.decision_identity,
            standings: self.standings,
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
    /// [`OpenGate`] and no impacts. The core's own action
    /// (`approval.decide`, the decision on a held call) is added to the
    /// catalog.
    pub fn builder(
        catalog: impl Into<Arc<Catalog>>,
        store: Arc<dyn GraphStore>,
        kinds: Arc<dyn KindSource>,
    ) -> PipelineBuilder {
        let catalog: Arc<Catalog> = catalog.into();
        if let Err(e) = core_held::register(&catalog) {
            tracing::error!(error = %e, "the core's actions are not in the catalog");
        }
        if let Err(e) = reads::register(&catalog) {
            tracing::error!(error = %e, "the reads are not in the catalog");
        }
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
            access: None,
            clock: Arc::new(SystemClock),
            decision_identity: IdentityTrust::Verified,
            names: None,
            standings: None,
        }
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// The catalog, shared (it changes while Stroma runs: received actions).
    pub fn catalog_handle(&self) -> Arc<Catalog> {
        self.catalog.clone()
    }

    /// Runs one call through the whole path. Every call is journaled (a read
    /// whose manifest says `journal = false` only when it does not go through).
    pub async fn call(&self, req: CallRequest) -> Result<CallOutcome, CallFailure> {
        self.call_in(req, None, 0).await
    }

    /// A call, from a composed action (`parent`) at `depth`.
    pub(crate) async fn call_in(
        &self,
        req: CallRequest,
        parent: Option<String>,
        depth: usize,
    ) -> Result<CallOutcome, CallFailure> {
        let req = self.canonical(req).await;
        let call_id = uuid::Uuid::now_v7().to_string();
        let now = self.clock.now_ms();
        let ctx = CallCtx { parent, depth };
        match self.run(&req, &call_id, now, &ctx).await {
            Ok(outcome) => Ok(outcome),
            Err(error) => {
                let logged = self.catalog.redact(&req.action, &req.input);
                let mut e = journal::entry(&call_id, &req.action, &req.actor, &logged, now);
                e.parent_call = ctx.parent.clone();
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
        ctx: &CallCtx,
    ) -> Result<CallOutcome, CallError> {
        if ctx.depth > MAX_DEPTH {
            return Err(CallError::Refused(format!(
                "composed actions nest deeper than {MAX_DEPTH} levels"
            )));
        }
        let desc = self.admit(req).await?;
        let desc = desc.as_ref();
        let (targets, proposed) = self.authorize(desc, req).await?;
        let gate = self
            .gate
            .check(&GateRequest {
                call_id: call_id.to_owned(),
                actor: req.actor.clone(),
                action: req.action.clone(),
                input: req.input.clone(),
                targets: targets.clone(),
            })
            .await;
        let logged = self.catalog.redact(&req.action, &req.input);
        let mut entry = journal::entry(call_id, &req.action, &req.actor, &logged, now);
        entry.parent_call = ctx.parent.clone();
        let gate = self_hold(gate, proposed.as_ref(), &targets);
        match gate {
            GateDecision::Allow => {}
            GateDecision::Deny { reason } => return Err(CallError::Denied(reason)),
            GateDecision::Hold(_) if self.catalog.has_secrets(&req.action) => {
                // A held call keeps its input until it runs: secrets never wait.
                return Err(CallError::Denied(format!(
                    "{} carries secrets: it never waits for an approval (ask someone who may run it at once)",
                    req.action
                )));
            }
            GateDecision::Hold(_) if self.catalog.is_private(&req.action) => {
                // A private output goes to who calls, at once: it is never kept while waiting.
                return Err(CallError::Denied(format!(
                    "{} answers its caller only (private output): it never waits for an approval",
                    req.action
                )));
            }
            GateDecision::Hold(hold) => {
                return self.hold(req, call_id, now, entry, hold, &targets).await;
            }
        }
        if desc.executor.0 == CORE_EXECUTOR {
            return self.run_core(req, call_id, now).await;
        }
        if desc.kind == ExecutorKind::Actions {
            return self
                .run_composed(desc, req, &req.actor, call_id, entry, ctx.depth)
                .await;
        }
        let exec = self.executor_for(desc)?;
        let call = ExecCall {
            call_id: call_id.to_owned(),
            actor: req.actor.clone(),
            action: desc.name.clone(),
            input: req.input.clone(),
            now_ms: now,
            journal: desc.journal,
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
    /// The Gate is asked (without effect): a call that would be held says so,
    /// with who would be asked. Not journaled.
    pub async fn preview(&self, req: CallRequest) -> Result<Preview, CallError> {
        let req = self.canonical(req).await;
        let desc = self.admit(&req).await?;
        let desc = desc.as_ref();
        let (targets, proposed) = self.authorize(desc, &req).await?;
        let gate = self
            .gate
            .check(&GateRequest {
                call_id: format!("preview-{}", uuid::Uuid::now_v7()),
                actor: req.actor.clone(),
                action: req.action.clone(),
                input: req.input.clone(),
                targets: targets.clone(),
            })
            .await;
        let gate = match self_hold(gate, proposed.as_ref(), &targets) {
            GateDecision::Allow => None,
            GateDecision::Deny { reason } => Some(GatePreview {
                decision: "deny".into(),
                reason: Some(reason),
                approver: None,
                approvers: Vec::new(),
            }),
            GateDecision::Hold(h) => {
                let node = h.node.clone().or_else(|| main_node(&targets));
                let approvers = self
                    .approvers(&h.by, node.as_ref())
                    .await
                    .into_iter()
                    .map(|u| u.to_string())
                    .collect();
                Some(GatePreview {
                    decision: "hold".into(),
                    reason: Some(h.reason),
                    approver: Some(h.by.to_string()),
                    approvers,
                })
            }
        };
        if desc.executor.0 == CORE_EXECUTOR || desc.kind == ExecutorKind::Actions {
            return Err(CallError::InvalidInput(format!(
                "{} has no preview",
                desc.name
            )));
        }
        let exec = self.executor_for(desc)?;
        let call = ExecCall {
            call_id: format!("preview-{}", uuid::Uuid::now_v7()),
            actor: req.actor.clone(),
            action: desc.name.clone(),
            input: req.input.clone(),
            now_ms: now_ms(),
            journal: false,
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
        Ok(Preview {
            structure,
            impacts,
            gate,
        })
    }

    /// Suspends a call: the held call and its journal entry (status
    /// `held`) in one transaction.
    async fn hold(
        &self,
        req: &CallRequest,
        call_id: &str,
        now: i64,
        entry: stroma_graph::ports::store::JournalEntry,
        hold: Hold,
        targets: &[AuthzTarget],
    ) -> Result<CallOutcome, CallError> {
        let node = hold.node.clone().or_else(|| main_node(targets));
        let expires_at_ms = if hold.expires_at_ms > now {
            hold.expires_at_ms
        } else {
            now + core_held::DEFAULT_EXPIRY_MS
        };
        let held = HeldCall {
            call_id: call_id.to_owned(),
            action: req.action.clone(),
            actor: req.actor.clone(),
            input: req.input.clone(),
            node,
            by: hold.by,
            reason: hold.reason.clone(),
            state: HeldState::Pending,
            held_at_ms: now,
            expires_at_ms,
            decided_by: None,
            decided_at_ms: None,
            note: None,
            output: None,
            flow: hold.flow,
            flow_state: json!({}),
            updated_at_ms: now,
            level: hold.level,
        };
        let mut e = entry;
        e.status = CallStatus::Held;
        e.reason = Some(hold.reason.clone());
        let mut tx = self.store.begin().await?;
        tx.journal(&e).await?;
        tx.insert_held(&held).await?;
        tx.held_event(&HeldEvent {
            call_id: call_id.to_owned(),
            at_ms: now,
            event: "held".into(),
            by: Some(req.actor.user.to_string()),
            detail: Some(hold.reason.clone()),
        })
        .await?;
        tx.commit().await?;
        Ok(CallOutcome::Held {
            call_id: call_id.to_owned(),
            reason: hold.reason,
        })
    }

    /// Re-checks a held call before it runs: catalog, schema, kinds and the
    /// Authorizer, as at the time of the call (rights may have changed). The
    /// actor whose authority it runs with: the requester, or, for a call they
    /// could only propose (`ask`), the person who approved it, who must hold
    /// every right the call asks (checked like their own call).
    pub(crate) async fn recheck(
        &self,
        req: &CallRequest,
        approver: Option<&Actor>,
    ) -> Result<Actor, CallError> {
        let desc = self.admit(req).await?;
        let desc = desc.as_ref();
        let (_, proposed) = self.authorize(desc, req).await?;
        let Some((_, _, on)) = proposed else {
            return Ok(req.actor.clone());
        };
        let Some(approver) = approver else {
            return Err(CallError::Refused(
                "a proposal runs only with the authority of who approved it".into(),
            ));
        };
        let as_approver = CallRequest {
            actor: approver.clone(),
            action: req.action.clone(),
            input: req.input.clone(),
        };
        // A joint call: the proposer's rights decided every other target just now; the approver answers for the
        // target `on` only.
        match self.authorize_on(desc, &as_approver, on.as_deref()).await {
            Ok((_, None)) => Ok(approver.clone()),
            Ok((_, Some(_))) => Err(CallError::Refused(format!(
                "{} approved it but may only propose it too: it runs with the authority of someone who holds every right it asks",
                approver.user
            ))),
            Err(CallError::Refused(r)) => Err(CallError::Refused(format!(
                "{} approved it but cannot run it now: {r}",
                approver.user
            ))),
            Err(e) => Err(e),
        }
    }

    /// Runs a call with its executor (commit), journaled as done under `call_id`
    /// (as the requester's call), with the authority of `authority`.
    pub(crate) async fn execute(
        &self,
        req: &CallRequest,
        authority: &Actor,
        call_id: &str,
        at_ms: i64,
    ) -> Result<CallOutcome, CallError> {
        let desc = self.admit(req).await?;
        let logged = self.catalog.redact(&req.action, &req.input);
        let entry = journal::entry(call_id, &desc.name, &req.actor, &logged, at_ms);
        if desc.kind == ExecutorKind::Actions {
            return self
                .run_composed(&desc, req, authority, call_id, entry, 0)
                .await;
        }
        let exec = self.executor_for(&desc)?;
        let call = ExecCall {
            call_id: call_id.to_owned(),
            actor: authority.clone(),
            action: desc.name.clone(),
            input: req.input.clone(),
            now_ms: self.clock.now_ms(),
            journal: desc.journal,
        };
        let out = exec.execute(&call, ExecMode::Commit, &entry).await?;
        let mut output = out.output;
        if authority.user != req.actor.user
            && let Some(o) = output.as_object_mut()
        {
            o.insert(
                "authority".into(),
                Value::String(authority.user.to_string()),
            );
            o.insert(
                "proposed_by".into(),
                Value::String(req.actor.user.to_string()),
            );
        }
        Ok(CallOutcome::Done {
            call_id: call_id.to_owned(),
            node: out.node,
            changes: out.changes,
            output,
        })
    }

    /// The input with every node field naming a node by an alias (a former
    /// identifier given at import, D46) rewritten to its `slug~key`, so that
    /// every entry (commands, API, CLI, widgets, devices) accepts aliases and
    /// the schemas, the journal and the executors only see identifiers. A key
    /// or `slug~key` that resolves is kept as given; on a store failure the
    /// input is left as it is (the call then fails where it would have).
    async fn canonical(&self, mut req: CallRequest) -> CallRequest {
        let Some(desc) = self.catalog.get(&req.action) else {
            return req;
        };
        // A former name (action.enable) is journaled and checked as the action it is now.
        req.action = desc.name.clone();
        let mut tx = None;
        for t in &desc.targets {
            let Some(text) = req.input.get(&t.field).and_then(Value::as_str) else {
                continue;
            };
            if stroma_graph::ids::Alias::parse(text).is_err() {
                continue;
            }
            if tx.is_none() {
                match self.store.begin().await {
                    Ok(t) => tx = Some(t),
                    Err(_) => return req,
                }
            }
            let Some(t2) = tx.as_mut() else {
                return req;
            };
            if let Ok(r) = NodeRef::parse(text)
                && matches!(t2.resolve(&r).await, Ok(Some(_)))
            {
                continue;
            }
            if let Ok(Some(found)) =
                stroma_graph::ports::store::resolve_text(t2.as_mut(), text).await
            {
                req.input[t.field.as_str()] = Value::String(found.canonical.to_string());
            }
        }
        if let Some(tx) = tx {
            let _ = tx.rollback().await;
        }
        req
    }

    /// Catalog and input schema.
    async fn admit(&self, req: &CallRequest) -> Result<Arc<ActionDescriptor>, CallError> {
        let desc = self
            .catalog
            .get(&req.action)
            .ok_or_else(|| CallError::UnknownAction(req.action.clone()))?;
        if let Some(why) = self.catalog.unavailable(&desc.name) {
            return Err(CallError::Unavailable(format!("{}: {why}", desc.name)));
        }
        self.catalog
            .validate(&desc.name, &req.input)
            .map_err(CallError::InvalidInput)?;
        Ok(desc)
    }

    /// Whether `actor` may ask `action` with this input as far as the model
    /// says (targets resolved, kinds offered, the Authorizer: permitted, or
    /// only proposed), without the schema, the Gates nor anything run: what a
    /// list of the actions one may ask somewhere (MCP `tools/list`) shows.
    /// `None`: no such action.
    pub async fn authorized(&self, actor: &Actor, action: &str, input: &Value) -> Option<bool> {
        let desc = self.catalog.get(action)?;
        let Ok(targets) = self.resolve_targets(desc.as_ref(), input).await else {
            return Some(false);
        };
        if let (Some(allowed), Some(main)) =
            (&desc.kinds, targets.first().and_then(|t| t.kind.as_ref()))
            && !allowed.contains(main)
        {
            return Some(false);
        }
        let request = AuthzRequest {
            actor: actor.clone(),
            action: desc.name.clone(),
            targets,
            input: input.clone(),
        };
        Some(self.authorizer.may_offer(&request).await)
    }

    /// Targets resolved, kinds, Authorizer; with why the actor may only
    /// propose the call (`AuthzDecision::Propose`), if so.
    async fn authorize(
        &self,
        desc: &ActionDescriptor,
        req: &CallRequest,
    ) -> Result<(Vec<AuthzTarget>, Option<Proposal>), CallError> {
        self.authorize_on(desc, req, None).await
    }

    /// [`Self::authorize`], over the target `on` alone when given (the approver's side of a joint call).
    async fn authorize_on(
        &self,
        desc: &ActionDescriptor,
        req: &CallRequest,
        on: Option<&str>,
    ) -> Result<(Vec<AuthzTarget>, Option<Proposal>), CallError> {
        let mut targets = self.resolve_targets(desc, &req.input).await?;
        if let Some(on) = on {
            targets.retain(|t| t.role == on);
        }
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
            AuthzDecision::Permit => Ok((targets, None)),
            AuthzDecision::Propose { reason, by, on } => Ok((targets, Some((reason, by, on)))),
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

/// Where a call stands among composed actions.
#[derive(Debug, Clone, Default)]
pub(crate) struct CallCtx {
    /// The composed action's call this one is a step of.
    pub parent: Option<String>,
    pub depth: usize,
}

/// The node a decision is about: the target in the role `node`, else the
/// first target naming one.
pub(crate) fn main_node(targets: &[AuthzTarget]) -> Option<NodeKey> {
    targets
        .iter()
        .find(|t| t.role == "node" && t.node.is_some())
        .or_else(|| targets.iter().find(|t| t.node.is_some()))
        .and_then(|t| t.node.clone())
}
