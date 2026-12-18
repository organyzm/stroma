// SPDX-License-Identifier: AGPL-3.0-or-later
//! Held calls: the core's side of approvals (stroma-06).
//!
//! When the Gate answers Hold, the pipeline records the call (`held_calls`,
//! state `pending`) with who may decide and until when. The core alone settles
//! it, and only when it finds the condition met:
//!
//! - the decider is a person, never an agent;
//! - the decision comes from their device, checked by rule R3 (stroma-requests)
//!   with an identity Stroma **verified**: `Proof::Device { identity: Verified }`
//!   (or only pinned on first use, `Tofu`, when the deployment says
//!   `[approval] identity = "tofu"`, oz-stroma-02, D42);
//! - the decider holds the permission `by` on the node (`Access::explain`), or is
//!   the person the call waits for (`by: self`);
//! - the deadline has not passed (else the call expires);
//! - a flow never decides: [`Decider::Flow`] is always refused, and the attempt is
//!   recorded.
//!
//! A decision is itself an action, `approval.decide`, through the same write path
//! (journaled like any call; device-only in `stroma/default`). A call its requester
//! could only *propose* (`approvals.<a>.ask` of the model) runs with the authority
//! of who approved it, checked again then (`authority` in its output). Once approved, the call
//! runs through [`Pipeline::resume`], at most once: `approved` → `running` (claimed
//! under the row lock) → `done` | `failed`; a `running` call left by a crash is
//! settled from the journal, never run twice.
//!
//! Flows (stroma-approval) orchestrate through the other methods: list held
//! calls, record the messages they send, keep their own state, cancel a wait,
//! expire a call whose deadline passed.

use serde_json::{Value, json};
use stroma_graph::ports::held::{
    Approver, HeldCall, HeldEvent, HeldState, Level, Solicitation, Standing,
};
use stroma_graph::ports::store::{CallStatus, StoreError};
use stroma_graph::{Actor, IdentityTrust, NodeId, NodeKey, Proof, UserId};

use crate::catalog::{Catalog, CatalogError};
use crate::descriptor::ExecutorRef;
use crate::journal;
use crate::pipeline::{CallError, CallFailure, CallOutcome, CallRequest, Pipeline};

/// The executor name of the core's own actions (run by the pipeline itself).
pub const CORE_EXECUTOR: &str = "core";
/// The decision on a held call.
pub const APPROVAL_DECIDE: &str = "approval.decide";
/// Takes back an agreement given for good (`approval.decide` with `always`).
pub const APPROVAL_FORGET: &str = "approval.forget";
/// Deadline of a held call when the Gate gives none: 7 days.
pub const DEFAULT_EXPIRY_MS: i64 = 7 * 24 * 3600 * 1000;
/// A call still `running` after this long was interrupted (the daemon stopped).
pub const STALE_RUNNING_MS: i64 = 10 * 60 * 1000;

pub const SCHEMAS: [&str; 2] = [APPROVAL_DECIDE, APPROVAL_FORGET];

/// Adds the core's actions to a catalog (once).
pub fn register(catalog: &Catalog) -> Result<(), CatalogError> {
    for name in SCHEMAS {
        if catalog.get(name).is_some() {
            continue;
        }
        catalog.register_socle(name, ExecutorRef(CORE_EXECUTOR.to_owned()))?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Approve,
    Reject,
}

impl Decision {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "approve" => Some(Self::Approve),
            "reject" => Some(Self::Reject),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Reject => "reject",
        }
    }
}

/// Who presents a decision to the core.
#[derive(Debug, Clone, PartialEq)]
pub enum Decider {
    /// A person, as the entry checked them (an encrypted request: R3).
    Person(Actor),
    /// A flow (its name): always refused.
    Flow(String),
}

/// Why the core did not do what was asked on a held call.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum HeldError {
    #[error("no held call {0}")]
    NotFound(String),
    /// The decider may not decide (agent, unchecked device, no right, a flow).
    #[error("{0}")]
    NotADecider(String),
    #[error("this call is already {0}")]
    Closed(HeldState),
    #[error("this call expired: nobody decided before its deadline")]
    Expired,
    /// A flow asked to expire a call before its deadline.
    #[error("the deadline of this call has not passed (it is {0} ms since the epoch)")]
    NotDue(i64),
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<HeldError> for CallError {
    fn from(e: HeldError) -> Self {
        match e {
            HeldError::NotFound(s) => CallError::NotFound(format!("held call {s}")),
            HeldError::Store(s) => CallError::Store(s),
            other => CallError::Denied(other.to_string()),
        }
    }
}

fn input_str<'a>(input: &'a Value, name: &str) -> Option<&'a str> {
    input.get(name).and_then(Value::as_str)
}

impl Pipeline {
    /// The core's own actions (`approval.decide`), once authorized and gated.
    pub(crate) async fn run_core(
        &self,
        req: &CallRequest,
        call_id: &str,
        now: i64,
    ) -> Result<CallOutcome, CallError> {
        if req.action == APPROVAL_FORGET {
            return self.forget(req, call_id, now).await;
        }
        if req.action != APPROVAL_DECIDE {
            return Err(CallError::Executor(format!(
                "no core action {}",
                req.action
            )));
        }
        let target = input_str(&req.input, "call")
            .ok_or_else(|| CallError::InvalidInput("call is required".into()))?;
        let decision = input_str(&req.input, "decision")
            .and_then(Decision::parse)
            .ok_or_else(|| CallError::InvalidInput("decision: approve or reject".into()))?;
        let note = input_str(&req.input, "note").map(str::to_owned);
        let always = req.input.get("always").and_then(Value::as_bool) == Some(true)
            && decision == Decision::Approve;
        if always {
            let h = self
                .held_call(target)
                .await?
                .ok_or_else(|| HeldError::NotFound(target.to_owned()))?;
            self.may_always(&h, &req.actor)
                .map_err(|r| CallError::Denied(r.to_owned()))?;
        }
        let held = self
            .decide(target, decision, Decider::Person(req.actor.clone()), note)
            .await?;
        let mut standing = None;
        if always && let (Some(st), Some(node)) = (&self.standings, &held.node) {
            let s = Standing {
                id: format!("std_{}", uuid::Uuid::now_v7().simple()),
                user: req.actor.user.clone(),
                action: held.action.clone(),
                node: node.clone(),
                call_id: call_id.to_owned(),
                at_ms: now,
            };
            standing = Some(st.add(&s).await?);
        }
        let node = self.node_id(held.node.as_ref()).await;
        let mut output = json!({
            "call": held.call_id, "action": held.action, "requester": held.actor.user.as_str(),
            "decision": decision.as_str(), "state": held.state.as_str(),
        });
        if let Some(s) = &standing {
            output["always"] = json!({ "id": s.id, "action": s.action, "node": node.as_ref().map(ToString::to_string) });
        }
        let mut changes = Vec::new();
        if decision == Decision::Approve {
            match self.resume(&held.call_id).await {
                Ok(CallOutcome::Done {
                    changes: c,
                    output: o,
                    ..
                }) => {
                    output["state"] = json!("done");
                    output["result"] = o;
                    changes = c;
                }
                Ok(CallOutcome::Held { .. }) => {}
                Err(f) => {
                    output["state"] = json!("failed");
                    output["error"] = json!(f.error.to_string());
                }
            }
        }
        let mut e = journal::entry(call_id, &req.action, &req.actor, &req.input, now);
        e.output = Some(output.clone());
        journal::record(self.store.as_ref(), &e).await?;
        Ok(CallOutcome::Done {
            call_id: call_id.to_owned(),
            node,
            changes,
            output,
        })
    }

    async fn node_id(&self, key: Option<&NodeKey>) -> Option<NodeId> {
        let key = key?;
        let mut tx = self.store.begin().await.ok()?;
        let node = tx.node(key).await.ok().flatten();
        let _ = tx.rollback().await;
        node.map(|n| n.id())
    }

    /// A decision on a held call. Every invariant is checked here, whoever
    /// calls: see the module documentation. A refused decision is recorded
    /// in the call's history (`refused`) and changes nothing.
    pub async fn decide(
        &self,
        call_id: &str,
        decision: Decision,
        decider: Decider,
        note: Option<String>,
    ) -> Result<HeldCall, HeldError> {
        let now = self.clock.now_ms();
        let actor = match decider {
            Decider::Flow(name) => {
                let reason = format!(
                    "a flow orchestrates, it never decides (flow {name} tried to {})",
                    decision.as_str()
                );
                if self.held_call(call_id).await?.is_some() {
                    self.log_held(
                        call_id,
                        "refused",
                        Some(format!("flow:{name}")),
                        Some(&reason),
                    )
                    .await?;
                }
                return Err(HeldError::NotADecider(reason));
            }
            Decider::Person(a) => a,
        };
        let held = self
            .held_call(call_id)
            .await?
            .ok_or_else(|| HeldError::NotFound(call_id.to_owned()))?;
        if held.state != HeldState::Pending {
            return already(held, &actor, decision);
        }
        if now >= held.expires_at_ms {
            let _ = self.expire(call_id).await;
            return Err(HeldError::Expired);
        }
        if let Err(reason) = self.may_decide(&held, &actor).await {
            self.log_held(
                call_id,
                "refused",
                Some(actor.user.to_string()),
                Some(&format!("{}: {reason}", decision.as_str())),
            )
            .await?;
            return Err(HeldError::NotADecider(reason));
        }
        let mut tx = self.store.begin().await?;
        let Some(mut h) = tx.held(call_id).await? else {
            tx.rollback().await?;
            return Err(HeldError::NotFound(call_id.to_owned()));
        };
        if h.state != HeldState::Pending {
            tx.rollback().await?;
            return already(h, &actor, decision);
        }
        if now >= h.expires_at_ms {
            tx.rollback().await?;
            let _ = self.expire(call_id).await;
            return Err(HeldError::Expired);
        }
        h.decided_by = Some(actor.clone());
        h.decided_at_ms = Some(now);
        h.note = note.clone();
        h.updated_at_ms = now;
        let event = match decision {
            Decision::Approve => {
                h.state = HeldState::Approved;
                "approved"
            }
            Decision::Reject => {
                h.state = HeldState::Rejected;
                let mut reason = format!("rejected by {}", actor.user);
                if let Some(n) = &note {
                    reason.push_str(&format!(": {n}"));
                }
                tx.journal(&settled_entry(&h, CallStatus::Denied, &reason))
                    .await?;
                "rejected"
            }
        };
        tx.update_held(&h).await?;
        tx.held_event(&HeldEvent {
            call_id: call_id.to_owned(),
            at_ms: now,
            event: event.into(),
            by: Some(actor.user.to_string()),
            detail: note,
        })
        .await?;
        tx.commit().await?;
        tracing::info!(call_id, decider = %actor.user, decision = decision.as_str(), "held call decided");
        Ok(h)
    }

    /// `approval.forget {id}`: the person takes back one of her agreements given for good.
    async fn forget(
        &self,
        req: &CallRequest,
        call_id: &str,
        now: i64,
    ) -> Result<CallOutcome, CallError> {
        if req.actor.is_agent() {
            return Err(CallError::Denied(
                "an agent never touches the agreements of its person".into(),
            ));
        }
        let id = input_str(&req.input, "id")
            .ok_or_else(|| CallError::InvalidInput("id is required".into()))?;
        let Some(st) = &self.standings else {
            return Err(CallError::NotFound(format!("agreement {id}")));
        };
        if !st.remove(&req.actor.user, id).await? {
            return Err(CallError::NotFound(format!("agreement {id}")));
        }
        let output = json!({ "id": id, "forgotten": true });
        let mut e = journal::entry(call_id, &req.action, &req.actor, &req.input, now);
        e.output = Some(output.clone());
        journal::record(self.store.as_ref(), &e).await?;
        Ok(CallOutcome::Done {
            call_id: call_id.to_owned(),
            node: None,
            changes: Vec::new(),
            output,
        })
    }

    /// The agreements given for good, when the deployment keeps them.
    pub fn standings(&self) -> Option<&std::sync::Arc<dyn crate::Standings>> {
        self.standings.as_ref()
    }

    /// Whether `actor` may approve `held` for good (`always`): a call of level `server` waiting for
    /// her alone (`by: self`), on a space, where the deployment keeps such agreements.
    fn may_always(&self, held: &HeldCall, actor: &Actor) -> Result<(), &'static str> {
        if self.standings.is_none() {
            return Err("this Stroma keeps no agreement given for good");
        }
        if held.level != Level::Server {
            return Err("only what does not need your device may be allowed for good");
        }
        if !matches!(&held.by, Approver::User(u) if u == &actor.user) {
            return Err("only the person a call waits for may allow it for good");
        }
        if held.node.is_none() {
            return Err("this call names no space to allow it on");
        }
        Ok(())
    }

    /// The invariants a decider must meet (`Err`: why not).
    async fn may_decide(&self, held: &HeldCall, actor: &Actor) -> Result<(), String> {
        if actor.is_agent() {
            return Err(format!(
                "{} is an agent: an agent never approves",
                actor.user
            ));
        }
        // Level server (oz-confirmations): the person's session is enough (an application without a
        // verified device, or a linked channel answering for her); never a capability's token.
        if held.level == Level::Server && actor.proof.is_server() {
            return self.decider_holds(held, actor).await;
        }
        match &actor.proof {
            Proof::Device {
                identity: IdentityTrust::Verified,
                ..
            } => {}
            Proof::Device {
                identity: IdentityTrust::Tofu,
                ..
            } if self.decision_identity == IdentityTrust::Tofu => {}
            Proof::Device { .. } => {
                return Err("a decision must come from an identity Stroma verified (emojis on its page, or a vouch), not only pinned on first use".into());
            }
            Proof::Carried { .. } => {
                return Err("a decision comes from your own device itself, never through a capability's call".into());
            }
            Proof::Server => {
                return Err("a decision must come from your own device: reply in your Impulse room or command center with Stroma (the homeserver alone cannot vouch for it)".into());
            }
        }
        self.decider_holds(held, actor).await
    }

    /// The decider is who the call waits for (`by`).
    async fn decider_holds(&self, held: &HeldCall, actor: &Actor) -> Result<(), String> {
        match &held.by {
            Approver::User(u) => {
                if &actor.user == u {
                    Ok(())
                } else {
                    Err(format!("this call waits for {u}, not {}", actor.user))
                }
            }
            Approver::Users(list) => {
                if list.contains(&actor.user) {
                    Ok(())
                } else {
                    Err(format!(
                        "this call waits for one of the owners named at installation, not {}",
                        actor.user
                    ))
                }
            }
            Approver::Permission(p) => {
                let Some(node) = &held.node else {
                    return Err("this call names no space to check the right on".into());
                };
                let Some(access) = &self.access else {
                    return Err("Stroma cannot check rights here (no access port)".into());
                };
                match access.explain(&actor.user, p, node).await {
                    Ok(ex) if ex.allowed => Ok(()),
                    Ok(ex) => Err(format!(
                        "{} does not hold {p} there ({}): only who holds it decides",
                        actor.user, ex.reason
                    )),
                    Err(e) => Err(format!("cannot check the right: {e}")),
                }
            }
        }
    }

    /// Runs an approved call, at most once (idempotent: a call already done
    /// answers its stored output; a call running elsewhere is not run again).
    pub async fn resume(&self, call_id: &str) -> Result<CallOutcome, CallFailure> {
        let fail = |error: CallError| CallFailure {
            call_id: call_id.to_owned(),
            error,
        };
        let now = self.clock.now_ms();
        let mut tx = self.store.begin().await.map_err(|e| fail(e.into()))?;
        let Some(mut h) = tx.held(call_id).await.map_err(|e| fail(e.into()))? else {
            let _ = tx.rollback().await;
            return Err(fail(CallError::NotFound(format!("held call {call_id}"))));
        };
        match h.state {
            HeldState::Done => {
                let _ = tx.rollback().await;
                return Ok(CallOutcome::Done {
                    call_id: call_id.to_owned(),
                    node: self.node_id(h.node.as_ref()).await,
                    changes: Vec::new(),
                    output: h.output.unwrap_or(Value::Null),
                });
            }
            HeldState::Approved => {}
            HeldState::Running if now - h.updated_at_ms >= STALE_RUNNING_MS => {
                // Interrupted: the journal says whether it ran.
                let status = tx.call_status(call_id).await.map_err(|e| fail(e.into()))?;
                if status == Some(CallStatus::Done) {
                    h.state = HeldState::Done;
                    h.updated_at_ms = now;
                    tx.update_held(&h).await.map_err(|e| fail(e.into()))?;
                    tx.held_event(&event(
                        call_id,
                        now,
                        "done",
                        None,
                        Some("found done after an interruption"),
                    ))
                    .await
                    .map_err(|e| fail(e.into()))?;
                    tx.commit().await.map_err(|e| fail(e.into()))?;
                    return Ok(CallOutcome::Done {
                        call_id: call_id.to_owned(),
                        node: self.node_id(h.node.as_ref()).await,
                        changes: Vec::new(),
                        output: h.output.unwrap_or(Value::Null),
                    });
                }
            }
            HeldState::Running => {
                let _ = tx.rollback().await;
                return Err(fail(CallError::Executor(
                    "this call is already running".into(),
                )));
            }
            s => {
                let _ = tx.rollback().await;
                return Err(fail(CallError::Denied(format!(
                    "this call is {s}: it runs only once approved"
                ))));
            }
        }
        h.state = HeldState::Running;
        h.updated_at_ms = now;
        tx.update_held(&h).await.map_err(|e| fail(e.into()))?;
        tx.commit().await.map_err(|e| fail(e.into()))?;

        let req = CallRequest {
            actor: h.actor.clone(),
            action: h.action.clone(),
            input: h.input.clone(),
        };
        let result = match self.recheck(&req, h.decided_by.as_ref()).await {
            Ok(authority) => self.execute(&req, &authority, call_id, h.held_at_ms).await,
            Err(e) => Err(e),
        };
        let end = self.clock.now_ms();
        let finish = async {
            let mut tx = self.store.begin().await?;
            let mut h2 = tx.held(call_id).await?.unwrap_or_else(|| h.clone());
            h2.updated_at_ms = end;
            let ev = match &result {
                Ok(CallOutcome::Done { output, .. }) => {
                    h2.state = HeldState::Done;
                    h2.output = Some(output.clone());
                    event(call_id, end, "done", None, None)
                }
                Ok(CallOutcome::Held { reason, .. }) => {
                    h2.state = HeldState::Failed;
                    h2.note = Some(reason.clone());
                    event(call_id, end, "failed", None, Some(reason))
                }
                Err(e) => {
                    h2.state = HeldState::Failed;
                    h2.note = Some(e.to_string());
                    tx.journal(&settled_entry(&h2, e.status(), &e.to_string()))
                        .await?;
                    event(call_id, end, "failed", None, Some(&e.to_string()))
                }
            };
            tx.update_held(&h2).await?;
            tx.held_event(&ev).await?;
            tx.commit().await
        };
        if let Err(e) = finish.await {
            tracing::error!(call_id, error = %e, "cannot record the end of a held call");
        }
        result.map_err(fail)
    }

    /// Ends the wait of a pending call (a flow, or the person who asked).
    pub async fn cancel(&self, call_id: &str, by: &str, why: &str) -> Result<HeldCall, HeldError> {
        let now = self.clock.now_ms();
        let mut tx = self.store.begin().await?;
        let Some(mut h) = tx.held(call_id).await? else {
            tx.rollback().await?;
            return Err(HeldError::NotFound(call_id.to_owned()));
        };
        if h.state != HeldState::Pending {
            tx.rollback().await?;
            return Err(HeldError::Closed(h.state));
        }
        h.state = HeldState::Cancelled;
        h.note = Some(format!("cancelled by {by}: {why}"));
        h.updated_at_ms = now;
        tx.journal(&settled_entry(
            &h,
            CallStatus::Denied,
            &format!("cancelled by {by}: {why}"),
        ))
        .await?;
        tx.update_held(&h).await?;
        tx.held_event(&event(call_id, now, "cancelled", Some(by), Some(why)))
            .await?;
        tx.commit().await?;
        Ok(h)
    }

    /// Expires a pending call whose deadline has passed (never before).
    pub async fn expire(&self, call_id: &str) -> Result<HeldCall, HeldError> {
        let now = self.clock.now_ms();
        let mut tx = self.store.begin().await?;
        let Some(mut h) = tx.held(call_id).await? else {
            tx.rollback().await?;
            return Err(HeldError::NotFound(call_id.to_owned()));
        };
        if h.state != HeldState::Pending {
            tx.rollback().await?;
            return Err(HeldError::Closed(h.state));
        }
        if now < h.expires_at_ms {
            tx.rollback().await?;
            return Err(HeldError::NotDue(h.expires_at_ms));
        }
        let why = "expired: nobody who holds the right decided in time".to_owned();
        h.state = HeldState::Expired;
        h.note = Some(why.clone());
        h.updated_at_ms = now;
        tx.journal(&settled_entry(&h, CallStatus::Denied, &why))
            .await?;
        tx.update_held(&h).await?;
        tx.held_event(&event(call_id, now, "expired", None, None))
            .await?;
        tx.commit().await?;
        tracing::info!(call_id, "held call expired");
        Ok(h)
    }

    /// Expires every pending call whose deadline has passed; their IDs.
    pub async fn expire_due(&self) -> Result<Vec<String>, HeldError> {
        let now = self.clock.now_ms();
        let mut out = Vec::new();
        for h in self.held_calls(&[HeldState::Pending], 0, 1000).await? {
            if now >= h.expires_at_ms && self.expire(&h.call_id).await.is_ok() {
                out.push(h.call_id);
            }
        }
        Ok(out)
    }

    /// Who may decide on a call held for `by` on `node`: the people with a role
    /// there or above who hold the permission (or the one person of `by: self`).
    pub async fn approvers(&self, by: &Approver, node: Option<&NodeKey>) -> Vec<UserId> {
        match by {
            Approver::User(u) => vec![u.clone()],
            Approver::Users(list) => list.clone(),
            Approver::Permission(p) => {
                let (Some(node), Some(access)) = (node, &self.access) else {
                    return Vec::new();
                };
                let Ok(audience) = access.audience(node).await else {
                    return Vec::new();
                };
                let mut out = Vec::new();
                for u in audience.members {
                    if access.explain(&u, p, node).await.is_ok_and(|e| e.allowed) {
                        out.push(u);
                    }
                }
                out
            }
        }
    }

    /// Held calls in one of `states`, changed at or after `since_ms`, oldest first.
    pub async fn held_calls(
        &self,
        states: &[HeldState],
        since_ms: i64,
        limit: u32,
    ) -> Result<Vec<HeldCall>, HeldError> {
        let mut tx = self.store.begin().await?;
        let out = tx.held_calls(states, since_ms, limit).await?;
        tx.rollback().await?;
        Ok(out)
    }

    pub async fn held_call(&self, call_id: &str) -> Result<Option<HeldCall>, HeldError> {
        let mut tx = self.store.begin().await?;
        let out = tx.held(call_id).await?;
        tx.rollback().await?;
        Ok(out)
    }

    pub async fn held_events(&self, call_id: &str) -> Result<Vec<HeldEvent>, HeldError> {
        let mut tx = self.store.begin().await?;
        let out = tx.held_events(call_id).await?;
        tx.rollback().await?;
        Ok(out)
    }

    /// Records a message a flow sent to ask a person (`event`: `solicited` or
    /// `reminded`); a reply to it is a decision on that call.
    pub async fn record_solicitation(
        &self,
        s: &Solicitation,
        event_name: &str,
        flow: &str,
    ) -> Result<(), HeldError> {
        let mut tx = self.store.begin().await?;
        tx.add_solicitation(s).await?;
        tx.held_event(&HeldEvent {
            call_id: s.call_id.clone(),
            at_ms: s.at_ms,
            event: event_name.to_owned(),
            by: Some(format!("flow:{flow}")),
            detail: Some(s.user.to_string()),
        })
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Replaces the flow's own state of a held call (nothing else changes).
    pub async fn set_flow_state(&self, call_id: &str, state: Value) -> Result<(), HeldError> {
        let mut tx = self.store.begin().await?;
        let Some(mut h) = tx.held(call_id).await? else {
            tx.rollback().await?;
            return Err(HeldError::NotFound(call_id.to_owned()));
        };
        h.flow_state = state;
        tx.update_held(&h).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Adds a line to the history of a held call.
    pub async fn log_held(
        &self,
        call_id: &str,
        event_name: &str,
        by: Option<String>,
        detail: Option<&str>,
    ) -> Result<(), HeldError> {
        let mut tx = self.store.begin().await?;
        tx.held_event(&HeldEvent {
            call_id: call_id.to_owned(),
            at_ms: self.clock.now_ms(),
            event: event_name.to_owned(),
            by,
            detail: detail.map(str::to_owned),
        })
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The solicitation sent as `event_id` (a reply to it names its call).
    pub async fn solicitation(&self, event_id: &str) -> Result<Option<Solicitation>, HeldError> {
        let mut tx = self.store.begin().await?;
        let out = tx.solicitation(event_id).await?;
        tx.rollback().await?;
        Ok(out)
    }

    /// The pending calls `user` was asked to decide on, newest first.
    pub async fn pending_for(&self, user: &UserId) -> Result<Vec<HeldCall>, HeldError> {
        let mut tx = self.store.begin().await?;
        let asked = tx.solicitations_of(user, 200).await?;
        let mut out: Vec<HeldCall> = Vec::new();
        for s in asked {
            if out.iter().any(|h| h.call_id == s.call_id) {
                continue;
            }
            if let Some(h) = tx.held(&s.call_id).await?
                && h.state == HeldState::Pending
            {
                out.push(h);
            }
        }
        tx.rollback().await?;
        Ok(out)
    }
}

/// The same decision again: answered as before; another one: refused.
fn already(held: HeldCall, actor: &Actor, decision: Decision) -> Result<HeldCall, HeldError> {
    let same_person = held
        .decided_by
        .as_ref()
        .is_some_and(|d| d.user == actor.user);
    let same = same_person
        && match decision {
            Decision::Approve => matches!(
                held.state,
                HeldState::Approved | HeldState::Running | HeldState::Done | HeldState::Failed
            ),
            Decision::Reject => held.state == HeldState::Rejected,
        };
    if same {
        Ok(held)
    } else {
        Err(HeldError::Closed(held.state))
    }
}

fn event(
    call_id: &str,
    at_ms: i64,
    name: &str,
    by: Option<&str>,
    detail: Option<&str>,
) -> HeldEvent {
    HeldEvent {
        call_id: call_id.to_owned(),
        at_ms,
        event: name.to_owned(),
        by: by.map(str::to_owned),
        detail: detail.map(str::to_owned),
    }
}

/// The journal entry of a held call that ended without running.
fn settled_entry(
    h: &HeldCall,
    status: CallStatus,
    reason: &str,
) -> stroma_graph::ports::store::JournalEntry {
    let mut e = journal::entry(&h.call_id, &h.action, &h.actor, &h.input, h.held_at_ms);
    e.status = status;
    e.reason = Some(reason.to_owned());
    e
}
