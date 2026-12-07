// SPDX-License-Identifier: AGPL-3.0-or-later
//! `member.vouch` (executor `requests`): a verified owner vouches for a
//! person's master key (spike Q4, case 4b). Through the write path like any
//! action: the model asks `manage` on the node, the model's `device:` list
//! (stroma/default) makes it device-only, and this executor requires the
//! voucher's identity to be `verified` (not only pinned). Stroma then checks
//! that the key is the one it sees for the person now and signs it with its
//! own user-signing key; a different key is refused.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_actions::{
    Catalog, CatalogError, ExecCall, ExecError, ExecMode, ExecOutput, Executor, ExecutorRef,
};
use stroma_graph::ports::store::{GraphStore, JournalEntry, StoreError};
use stroma_graph::{IdentityTrust, NodeRef, UserId};

use crate::store::{IdentityRecord, RequestStore};

pub const MEMBER_VOUCH: &str = "member.vouch";
/// Name of the executor in the catalog.
pub const EXECUTOR: &str = "requests";

pub const SCHEMAS: [(&str, &str); 1] = [(
    MEMBER_VOUCH,
    include_str!("../../../schemas/actions/member.vouch.json"),
)];

/// Adds the actions of stroma-requests to a catalog.
pub fn register(catalog: &mut Catalog) -> Result<(), CatalogError> {
    for (name, text) in SCHEMAS {
        let schema: Value = serde_json::from_str(text).map_err(|e| CatalogError::Schema {
            action: name.to_owned(),
            message: e.to_string(),
        })?;
        catalog.register(schema, ExecutorRef(EXECUTOR.to_owned()))?;
    }
    Ok(())
}

/// What Stroma's device does with a vouched key.
#[async_trait]
pub trait IdentityVerifier: Send + Sync + fmt::Debug {
    /// Verifies `user`'s identity if its current master key is `master_key`.
    async fn verify_master_key(&self, user: &UserId, master_key: &str) -> Result<(), String>;
}

/// The `requests` executor.
#[derive(Debug, Clone)]
pub struct RequestsExecutor {
    graph: Arc<dyn GraphStore>,
    store: Arc<dyn RequestStore>,
    verifier: Arc<dyn IdentityVerifier>,
}

impl RequestsExecutor {
    pub fn new(
        graph: Arc<dyn GraphStore>,
        store: Arc<dyn RequestStore>,
        verifier: Arc<dyn IdentityVerifier>,
    ) -> Self {
        Self {
            graph,
            store,
            verifier,
        }
    }
}

fn field<'a>(input: &'a Value, name: &str) -> Result<&'a str, ExecError> {
    input
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| ExecError::Invalid(format!("{name} is required")))
}

#[async_trait]
impl Executor for RequestsExecutor {
    async fn execute(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        if call.action != MEMBER_VOUCH {
            return Err(ExecError::Unsupported(call.action.clone()));
        }
        let r = NodeRef::parse(field(&call.input, "node")?)
            .map_err(|e| ExecError::Invalid(e.to_string()))?;
        let node = {
            let mut tx = self.graph.begin().await?;
            let node = match tx.resolve(&r).await? {
                Some(res) => tx.node(&res.key).await?,
                None => None,
            };
            tx.rollback().await?;
            node.ok_or_else(|| ExecError::NotFound(r.to_string()))?
        };
        let user = UserId::parse(field(&call.input, "user")?)
            .map_err(|e| ExecError::Invalid(e.to_string()))?;
        let key = field(&call.input, "master_key")?
            .trim_end_matches('=')
            .to_owned();
        if call.actor.proof.identity() != Some(IdentityTrust::Verified) {
            return Err(ExecError::Invalid(
                "a vouch must come from an identity Stroma verified (emojis, or a vouch)".into(),
            ));
        }
        if user == call.actor.user {
            return Err(ExecError::Invalid("one cannot vouch for oneself".into()));
        }
        let output = json!({ "node": node.id().to_string(), "user": user.as_str() });
        if mode == ExecMode::DryRun {
            return Ok(ExecOutput {
                node: Some(node.id()),
                changes: Vec::new(),
                output,
            });
        }
        self.verifier
            .verify_master_key(&user, &key)
            .await
            .map_err(ExecError::Invalid)?;
        self.store
            .set_identity(&IdentityRecord {
                user: user.clone(),
                master_key: key,
                trust: IdentityTrust::Verified,
                how: "vouch".into(),
                by: Some(call.actor.user.clone()),
            })
            .await
            .map_err(|e| ExecError::Store(StoreError::Backend(e)))?;
        let mut entry = journal.clone();
        entry.output = Some(output.clone());
        let mut tx = self.graph.begin().await?;
        tx.journal(&entry).await?;
        tx.commit().await?;
        Ok(ExecOutput {
            node: Some(node.id()),
            changes: Vec::new(),
            output,
        })
    }
}
