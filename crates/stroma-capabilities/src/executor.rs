// SPDX-License-Identifier: AGPL-3.0-or-later
//! The HTTP executor: runs a capability's action by calling its endpoint.
//!
//! `POST <url>/actions/<action>`, JSON body
//! `{ v, call_id, action, capability, instance, node {id, key, name, kind}, actor {user, kind},
//!    input, settings, account, api {url, token, expires_in} | null, at_ms }`, headers
//! `Stroma-Signature` (see [`crate::sign`]), `Stroma-Call-Id` and `Idempotency-Key` (the call ID,
//! the same on every retry and after an approval). The account's secrets are opened only to be put in
//! this body; `api.token` is a bounded token (the person, the manifest's `calls`, a few minutes) to call
//! the graph back. Answer: 2xx `{ "output": … }` (done), 4xx `{ "error": … }` (failed, not retried),
//! 5xx or no answer: retried with the same call ID, then failed. A preview (dry run) calls nothing.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_actions::{ExecCall, ExecError, ExecMode, ExecOutput, Executor};
use stroma_api::Sessions;
use stroma_graph::ports::store::{CallStatus, GraphStore, JournalEntry, StoreError};
use stroma_graph::{Node, NodeId, NodeRef};

use crate::manifest::AccountKind;
use crate::registry::{Registry, Service};
use crate::resolve;
use crate::seal::Sealer;
use crate::sign::{CALL_ID_HEADER, IDEMPOTENCY_HEADER, SIGNATURE_HEADER};
use crate::store::{CapStore, SealedAccount};

/// How a capability reaches the API to call the graph back.
#[derive(Debug, Clone)]
pub struct Callback {
    pub sessions: Sessions,
    /// e.g. `http://stroma:8009/_stroma/v0`.
    pub api_url: String,
    pub ttl: Duration,
}

/// Attempts on a 5xx answer or no answer.
const ATTEMPTS: u32 = 3;

#[derive(Debug, Clone)]
pub struct HttpExecutor {
    registry: Arc<Registry>,
    store: Arc<dyn CapStore>,
    graph: Arc<dyn GraphStore>,
    sealer: Option<Arc<Sealer>>,
    callback: Option<Callback>,
    client: reqwest::Client,
    timeout: Duration,
}

/// The node an action names (field `node`).
pub(crate) async fn node_of(graph: &dyn GraphStore, input: &Value) -> Result<Node, ExecError> {
    let s = input
        .get("node")
        .and_then(Value::as_str)
        .ok_or_else(|| ExecError::Invalid("node is required".into()))?;
    let r = NodeRef::parse(s).map_err(|e| ExecError::Invalid(e.to_string()))?;
    let mut tx = graph.begin().await?;
    let found = match tx.resolve(&r).await? {
        Some(res) => tx.node(&res.key).await?,
        None => None,
    };
    tx.rollback().await?;
    found.ok_or_else(|| ExecError::NotFound(s.to_owned()))
}

/// Opens a sealed account into its JSON object of fields.
pub(crate) fn open(sealer: Option<&Sealer>, a: &SealedAccount) -> Result<Value, ExecError> {
    let sealer = sealer.ok_or_else(|| {
        ExecError::Failed("no secrets key configured ([capabilities] secrets_key_file)".into())
    })?;
    let plain = sealer
        .open(
            &SealedAccount::aad(&a.scope, &a.capability, &a.instance),
            &a.sealed,
        )
        .map_err(|e| ExecError::Failed(e.to_string()))?;
    serde_json::from_slice(&plain)
        .map_err(|_| ExecError::Failed("a sealed account does not decode".into()))
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

impl HttpExecutor {
    pub fn new(
        registry: Arc<Registry>,
        store: Arc<dyn CapStore>,
        graph: Arc<dyn GraphStore>,
        sealer: Option<Arc<Sealer>>,
        callback: Option<Callback>,
    ) -> Self {
        Self {
            registry,
            store,
            graph,
            sealer,
            callback,
            client: crate::http_client(),
            timeout: Duration::from_secs(30),
        }
    }

    /// The account the call uses, opened (`Null` without account), and the person's own
    /// settings when it is her account that serves (`user_or_space`).
    async fn account(
        &self,
        s: &Service,
        call: &ExecCall,
        node: &Node,
        instance: &str,
    ) -> Result<(Value, Vec<String>, Option<Option<Value>>), ExecError> {
        let cap = &s.manifest.name;
        if s.manifest.account == AccountKind::UserOrSpace
            && call.input.get("instance").and_then(Value::as_str).is_none()
        {
            // Hers first (an instance named in the call wins: it is the space's).
            if let Some(a) = self.store.user_account(&call.actor.user, cap).await? {
                let fields = a.fields.clone();
                return Ok((open(self.sealer.as_deref(), &a)?, fields, Some(a.settings)));
            }
        }
        let sealed = match s.manifest.account {
            AccountKind::None => return Ok((Value::Null, Vec::new(), None)),
            AccountKind::Space | AccountKind::UserOrSpace => self
                .store
                .space_account(&node.key, cap, instance)
                .await?
                .ok_or_else(|| {
                    ExecError::Failed(format!(
                        "no account of {cap} (instance {instance}) on this space or above: set it with account.set"
                    ))
                })?,
            AccountKind::User => self.store.user_account(&call.actor.user, cap).await?.ok_or_else(|| {
                ExecError::Failed(format!(
                    "{} has not connected an account of {cap}: POST /_stroma/v0/accounts/{cap}/connect",
                    call.actor.user
                ))
            })?,
        };
        let fields = sealed.fields.clone();
        Ok((open(self.sealer.as_deref(), &sealed)?, fields, None))
    }

    async fn post(
        &self,
        s: &Service,
        call_id: &str,
        path: &str,
        body: &[u8],
    ) -> Result<Value, ExecError> {
        let url = format!("{}/{path}", s.url);
        let mut last = String::new();
        for attempt in 0..ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(500 * u64::from(attempt))).await;
            }
            let sig = s.signer.sign(unix_now(), body);
            let res = self
                .client
                .post(&url)
                .timeout(self.timeout)
                .header("content-type", "application/json")
                .header(SIGNATURE_HEADER, sig)
                .header(CALL_ID_HEADER, call_id)
                .header(IDEMPOTENCY_HEADER, call_id)
                .body(body.to_vec())
                .send()
                .await;
            match res {
                Ok(r) => {
                    let status = r.status();
                    let text = r.text().await.unwrap_or_default();
                    let json: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                    if status.is_success() {
                        return Ok(json.get("output").cloned().unwrap_or(json));
                    }
                    let why = json
                        .get("error")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| text.chars().take(200).collect());
                    if status.is_client_error() {
                        return Err(ExecError::Failed(format!(
                            "{} answered {}: {why}",
                            s.manifest.name,
                            status.as_u16()
                        )));
                    }
                    last = format!("{} answered {}: {why}", s.manifest.name, status.as_u16());
                }
                Err(e) => last = format!("{} unreachable: {e}", s.manifest.name),
            }
            tracing::warn!(call_id, capability = %s.manifest.name, attempt, error = %last, "capability call failed");
        }
        Err(ExecError::Failed(last))
    }
}

#[async_trait]
impl Executor for HttpExecutor {
    async fn execute(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let (s, decl) = self
            .registry
            .of_action(&call.action)
            .ok_or_else(|| ExecError::Unsupported(call.action.clone()))?;
        let (s, decl) = (&s, &decl);
        let cap = s.manifest.name.clone();
        let node = node_of(self.graph.as_ref(), &call.input).await?;
        let node_id = NodeId::new(node.slug.clone(), node.key.clone());
        let installs = self.store.installs_above(&node.key, Some(&cap)).await?;
        let wanted = call.input.get("instance").and_then(Value::as_str);
        let install = resolve::choose(&installs, &cap, wanted)
            .map_err(|e| ExecError::Failed(e.to_string()))?;
        let instance = install.instance.clone();
        if mode == ExecMode::DryRun {
            return Ok(ExecOutput {
                node: Some(node_id),
                changes: Vec::new(),
                output: json!({
                    "capability": cap, "instance": instance, "installed_on": install.node.as_str(),
                    "would_call": format!("{}/actions/{}", s.url, decl.name),
                }),
            });
        }
        let (account, _, own) = self.account(s, call, &node, &instance).await?;
        // Whose account the call carries: the person's own (with her settings) or the space's.
        let account_of = match (&own, s.manifest.account) {
            (_, AccountKind::None) => Value::Null,
            (Some(_), _) | (None, AccountKind::User) => json!("user"),
            (None, _) => json!("space"),
        };
        let settings = match own {
            Some(Some(mine)) => mine,
            Some(None) => json!({}),
            None => install.settings.clone(),
        };
        // The other spaces the input names (fields of type node), as the node above.
        let mut targets = serde_json::Map::new();
        for f in &decl.node_fields {
            if let Some(text) = call.input.get(f).and_then(Value::as_str) {
                let n = node_of(self.graph.as_ref(), &json!({ "node": text })).await?;
                targets.insert(
                    f.clone(),
                    json!({ "id": NodeId::new(n.slug.clone(), n.key.clone()).to_string(),
                            "key": n.key.as_str(), "name": n.name, "kind": n.kind.to_string() }),
                );
            }
        }
        let api = match &self.callback {
            Some(cb) if !s.manifest.calls.is_empty() => {
                // The person's rights, those actions only; her device proof carried when she sent
                // this call from her device (D123), never an agent's.
                let token = cb.sessions.issue_for_call(
                    &call.actor,
                    &call.call_id,
                    cb.ttl,
                    s.manifest.calls.clone(),
                );
                json!({ "url": cb.api_url, "token": token, "expires_in": cb.ttl.as_secs(), "calls": s.manifest.calls })
            }
            _ => Value::Null,
        };
        let mut actor =
            json!({ "user": call.actor.user.as_str(), "kind": call.actor.kind.as_str() });
        if let Some(agent) = &call.actor.agent {
            // An agent acting for the person (a delegation): the capability may name both (a commit's author and by).
            actor["agent"] = json!(agent.as_str());
        }
        let body = json!({
            "v": 1,
            "call_id": call.call_id,
            "action": call.action,
            "capability": cap,
            "instance": instance,
            "node": { "id": node_id.to_string(), "key": node.key.as_str(), "name": node.name, "kind": node.kind.to_string() },
            "targets": targets,
            "actor": actor,
            "input": call.input,
            "settings": settings,
            "account": account,
            "account_of": account_of,
            "api": api,
            "at_ms": call.now_ms,
        });
        let bytes = serde_json::to_vec(&body).map_err(|e| ExecError::Failed(e.to_string()))?;
        drop(body);
        let output = self
            .post(
                s,
                &call.call_id,
                &format!("actions/{}", call.action),
                &bytes,
            )
            .await?;
        // The effect happened at the capability: journal it as done (the call ID is its
        // idempotency key there, so a retry after a crash does not do it twice).
        let mut entry = journal.clone();
        entry.status = CallStatus::Done;
        // A private output goes to the caller only: the journal says that it was given.
        entry.output = Some(if decl.private_output {
            json!({ "private": true })
        } else {
            output.clone()
        });
        let mut last = StoreError::Retry("not attempted".into());
        for _ in 0..3 {
            let mut tx = self.graph.begin().await?;
            tx.journal(&entry).await?;
            match tx.commit().await {
                Ok(()) => {
                    return Ok(ExecOutput {
                        node: Some(node_id),
                        changes: Vec::new(),
                        output,
                    });
                }
                Err(StoreError::Retry(w)) => last = StoreError::Retry(w),
                Err(e) => return Err(e.into()),
            }
        }
        Err(last.into())
    }
}
