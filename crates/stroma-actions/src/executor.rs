// SPDX-License-Identifier: AGPL-3.0-or-later
//! Executors: what runs an action once the pipeline let it through. The
//! built-in executor runs the `space.*` actions of stroma-graph in one store
//! transaction (root locks, checks, writes, outbox, journal), retried on
//! transient failures. stroma-capabilities (07) adds an HTTP executor.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_graph::actions::{ActionError, ExecCtx, KeyGen, SpaceAction, execute};
use stroma_graph::ports::kinds::KindSource;
use stroma_graph::ports::store::{CallStatus, GraphStore, JournalEntry, StoreError};
use stroma_graph::{Actor, ChangeEvent, NodeId, NodeKey, RuleViolation};

/// One call handed to an executor.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecCall {
    pub call_id: String,
    pub actor: Actor,
    pub action: String,
    pub input: Value,
    pub now_ms: i64,
    /// Journal the call when it succeeds (false: a read whose manifest says
    /// `journal = false`; an executor of actions that change something
    /// always journals).
    pub journal: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecMode {
    /// Run and commit; journal the call as done in the same transaction.
    Commit,
    /// Run and roll back: a preview.
    DryRun,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExecOutput {
    pub node: Option<NodeId>,
    pub changes: Vec<ChangeEvent>,
    pub output: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExecError {
    #[error("this executor does not run {0}")]
    Unsupported(String),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error(transparent)]
    Rule(#[from] RuleViolation),
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The executor ran and the call failed (e.g. a capability answered an
    /// error): journaled as failed.
    #[error("{0}")]
    Failed(String),
}

impl From<ActionError> for ExecError {
    fn from(e: ActionError) -> Self {
        match e {
            ActionError::NotFound(s) => Self::NotFound(s),
            ActionError::Invalid(s) => Self::Invalid(s),
            ActionError::Rule(r) => Self::Rule(r),
            ActionError::Store(s) => Self::Store(s),
        }
    }
}

#[async_trait]
pub trait Executor: Send + Sync + fmt::Debug {
    /// Runs `call`. In [`ExecMode::Commit`], writes `journal` (status done,
    /// output) in the same transaction as the call's effects.
    async fn execute(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError>;
}

/// Random keys (30 bits from a v4 UUID).
#[derive(Debug, Clone, Copy, Default)]
pub struct RandomKeys;

impl KeyGen for RandomKeys {
    fn next_key(&mut self) -> NodeKey {
        let id = uuid::Uuid::new_v4();
        let b = id.as_bytes();
        NodeKey::from_entropy(u64::from(u32::from_be_bytes([b[0], b[1], b[2], b[3]])))
    }
}

/// Runs the built-in graph actions.
#[derive(Debug, Clone)]
pub struct BuiltinExecutor {
    store: Arc<dyn GraphStore>,
    kinds: Arc<dyn KindSource>,
}

/// Attempts on transient store failures (deadlock, concurrent commit).
const ATTEMPTS: usize = 3;

impl BuiltinExecutor {
    pub fn new(store: Arc<dyn GraphStore>, kinds: Arc<dyn KindSource>) -> Self {
        Self { store, kinds }
    }
}

#[async_trait]
impl Executor for BuiltinExecutor {
    async fn execute(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let action = SpaceAction::parse(&call.action, &call.input)
            .map_err(|e| ExecError::Invalid(e.to_string()))?
            .ok_or_else(|| ExecError::Unsupported(call.action.clone()))?;
        let kinds = self.kinds.kind_set();
        let mut last = StoreError::Retry("not attempted".into());
        for _ in 0..ATTEMPTS {
            let mut tx = self.store.begin().await?;
            let mut keys = RandomKeys;
            let mut ctx = ExecCtx {
                actor: &call.actor,
                call_id: Some(&call.call_id),
                now_ms: call.now_ms,
                kinds: &kinds,
                keys: &mut keys,
            };
            let done = match execute(tx.as_mut(), &mut ctx, &action).await {
                Ok(done) => done,
                Err(ActionError::Store(StoreError::Retry(why))) => {
                    let _ = tx.rollback().await;
                    last = StoreError::Retry(why);
                    continue;
                }
                Err(e) => {
                    let _ = tx.rollback().await;
                    return Err(e.into());
                }
            };
            let output = json!({ "node": done.node.to_string(), "changes": done.changes.len() });
            let out = ExecOutput {
                node: Some(done.node),
                changes: done.changes,
                output: output.clone(),
            };
            if mode == ExecMode::DryRun {
                tx.rollback().await?;
                return Ok(out);
            }
            let mut entry = journal.clone();
            entry.status = CallStatus::Done;
            entry.output = Some(output);
            tx.journal(&entry).await?;
            match tx.commit().await {
                Ok(()) => return Ok(out),
                Err(StoreError::Retry(why)) => last = StoreError::Retry(why),
                Err(e) => return Err(e.into()),
            }
        }
        Err(last.into())
    }
}
