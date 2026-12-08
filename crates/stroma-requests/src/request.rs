// SPDX-License-Identifier: AGPL-3.0-or-later
//! A request: one message in a person's encrypted command room, from received
//! to answered.
//!
//! received (`request_log`, once per request ID: a replay gets the same answer
//! and runs nothing) → rule R3 ([`crate::trust`]) → refused (with the reason) |
//! the call, through `Pipeline::call` with an actor checked from the device →
//! done | held | failed (refused by the model, denied, invalid…) → the answer,
//! encrypted in the command room, and a line in the room of the space
//! concerned (who, which action, the outcome, the call ID: never the input).
//!
//! A request is either a text command, as in a direct message with @stroma
//! (`!new project Homepage under "Website"`, the `!` optional, names of spaces
//! accepted where a node is expected), or a structured message: an
//! `m.room.message` whose content holds `EVENT_NS.request.v1`
//! (`{ id, action, input }`, the ID making it idempotent) or `EVENT_NS.vouch.v1`
//! (`{ node, user_id, master_key }`), with a text body for other clients.
//!
//! A decision on a held call (stroma-06) is a request too, the action
//! `approval.decide`: a reply `approve` / `reject` (`yes`, `oui`, `no`, `non`…) to
//! the message where Stroma asked for it, the same words followed by the call
//! ID, a bare word when exactly one call waits for this person, or a
//! structured `EVENT_NS.approval.v1` `{ call_id, decision, note? }`. Never a
//! reaction (reactions are not encrypted). The core checks the rest: a person,
//! from a verified identity, holding the right.

use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::{Value, json};
use stroma_actions::{APPROVAL_DECIDE, CallError, CallOutcome, CallRequest, Pipeline};
use stroma_graph::ns::EVENT_NS;
use stroma_graph::{Actor, IdentityTrust, Node, NodeKey, NodeRef, RoomId, UserId};
use stroma_matrix::dm_commands::{self, Command, Reply};
use stroma_matrix::{MatrixCtx, describe_failure};

use crate::store::{Begin, Finished, IdentityRecord, Received, RequestStore};
use crate::trust::{self, Evidence, IdentityMode, Verdict};
use crate::vouch::MEMBER_VOUCH;

/// `EVENT_NS.request.v1`: the member of a structured request.
pub fn request_key() -> String {
    format!("{EVENT_NS}.request.v1")
}

/// `EVENT_NS.vouch.v1`: the member of an attestation.
pub fn vouch_key() -> String {
    format!("{EVENT_NS}.vouch.v1")
}

/// `EVENT_NS.response.v1`: the member of Stroma's structured answer.
pub fn response_key() -> String {
    format!("{EVENT_NS}.response.v1")
}

/// `EVENT_NS.call.v1`: the member of a journal line in a space's room.
pub fn call_key() -> String {
    format!("{EVENT_NS}.call.v1")
}

/// `EVENT_NS.approval.v1`: the member of a decision, and of Stroma's messages
/// asking for one.
pub fn approval_key() -> String {
    format!("{EVENT_NS}.approval.v1")
}

/// Words that approve or reject (English and French).
const APPROVE_WORDS: [&str; 11] = [
    "approve",
    "approved",
    "yes",
    "y",
    "ok",
    "accept",
    "oui",
    "approuve",
    "approuver",
    "valide",
    "accepte",
];
const REJECT_WORDS: [&str; 8] = [
    "reject", "no", "n", "refuse", "decline", "non", "rejette", "refuser",
];

/// A decision as written: which call (if said), approve or reject, a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenDecision {
    pub call: Option<String>,
    /// The event it replies to, if any.
    pub reply_to: Option<String>,
    pub decision: &'static str,
    pub note: Option<String>,
}

/// Reads a decision from a message content: the structured member, or a text
/// that starts with an approve or reject word. `None`: not a decision.
pub fn parse_decision(content: &Value) -> Option<WrittenDecision> {
    let reply_to = content
        .pointer("/m.relates_to/m.in_reply_to/event_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let Some(a) = content.get(approval_key()) {
        let decision = match a.get("decision").and_then(Value::as_str) {
            Some("approve") => "approve",
            Some("reject") => "reject",
            _ => return None,
        };
        return Some(WrittenDecision {
            call: a.get("call_id").and_then(Value::as_str).map(str::to_owned),
            reply_to,
            decision,
            note: a.get("note").and_then(Value::as_str).map(str::to_owned),
        });
    }
    if content.get("msgtype").and_then(Value::as_str) != Some("m.text") {
        return None;
    }
    let body = strip_reply_fallback(
        content
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim(),
    );
    let body = body.trim_start_matches('!');
    let mut words = body.split_whitespace();
    let first = words
        .next()?
        .trim_end_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    let decision = if APPROVE_WORDS.contains(&first.as_str()) {
        "approve"
    } else if REJECT_WORDS.contains(&first.as_str()) {
        "reject"
    } else {
        return None;
    };
    let rest: Vec<&str> = words.collect();
    let (call, note_words) = match rest.first() {
        Some(w) if looks_like_call_id(w) => (Some((*w).to_owned()), &rest[1..]),
        _ => (None, &rest[..]),
    };
    let note = (!note_words.is_empty()).then(|| note_words.join(" "));
    Some(WrittenDecision {
        call,
        reply_to,
        decision,
        note,
    })
}

/// A call ID: a UUID (v7) as Stroma writes them.
fn looks_like_call_id(w: &str) -> bool {
    w.len() == 36
        && w.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        && w.chars().filter(|c| *c == '-').count() == 4
}

/// A decrypted message, as the device client hands it over.
#[derive(Debug, Clone, PartialEq)]
pub struct Incoming {
    pub room_id: String,
    pub event_id: String,
    pub sender: UserId,
    /// The `m.room.message` content.
    pub content: Value,
}

/// What the message asks.
#[derive(Debug, Clone, PartialEq)]
pub enum Parsed {
    /// Not for Stroma (a reaction, an empty or non-text message).
    Ignore,
    /// Read only, answered without a call (`help`, `tree`, `secure`).
    Read(Command),
    /// An action call.
    Call {
        request_id: Option<String>,
        action: String,
        input: Value,
    },
    /// Not understood: the reason.
    Bad(String),
}

/// Parses a message content (structured first, then text).
pub fn parse(content: &Value, catalog: &stroma_actions::Catalog) -> Parsed {
    if let Some(r) = content.get(request_key()) {
        let action = r.get("action").and_then(Value::as_str);
        let input = r.get("input").cloned().unwrap_or_else(|| json!({}));
        let id = r.get("id").and_then(Value::as_str).map(str::to_owned);
        return match action {
            // A message stays in the room's history: secrets go through the API.
            Some(a) if input.is_object() && catalog.redact(a, &input) != input => {
                Parsed::Bad(format!(
                    "{a}: secrets are never sent in a message (they would stay in the room); set them through the API"
                ))
            }
            Some(a) if input.is_object() => Parsed::Call {
                request_id: id,
                action: a.to_owned(),
                input,
            },
            _ => Parsed::Bad(format!(
                "{} needs an action and an input object",
                request_key()
            )),
        };
    }
    if let Some(v) = content.get(vouch_key()) {
        let get = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        return match (get("node"), get("user_id"), get("master_key")) {
            (Some(node), Some(user), Some(key)) => Parsed::Call {
                request_id: get("id"),
                action: MEMBER_VOUCH.into(),
                input: json!({ "node": node, "user": user, "master_key": key }),
            },
            _ => Parsed::Bad(format!(
                "{} needs node, user_id and master_key",
                vouch_key()
            )),
        };
    }
    let msgtype = content.get("msgtype").and_then(Value::as_str).unwrap_or("");
    if msgtype != "m.text" {
        return Parsed::Ignore;
    }
    let body = content
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    // A reply quotes the message it answers ("> …" lines, then a blank line).
    let body = strip_reply_fallback(body);
    if body.is_empty() {
        return Parsed::Ignore;
    }
    let text = if body.starts_with('!') {
        body.to_owned()
    } else {
        format!("!{body}")
    };
    match dm_commands::parse(&text, catalog) {
        None => Parsed::Ignore,
        Some(Command::Call { action, input }) => Parsed::Call {
            request_id: None,
            action,
            input,
        },
        Some(Command::Bad(why)) => Parsed::Bad(why),
        Some(Command::Adopt { .. }) => {
            Parsed::Bad("!adopt is a command of your direct message with @stroma".into())
        }
        Some(cmd) => Parsed::Read(cmd),
    }
}

fn strip_reply_fallback(body: &str) -> &str {
    if !body.starts_with("> ") {
        return body;
    }
    match body.find("\n\n") {
        Some(i) => body[i + 2..].trim(),
        None => body,
    }
}

/// Stroma's answer: what to send in the command room.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub reply: Reply,
    /// `{ request_id, status, code?, reason?, call_id?, output?, replay? }`
    pub response: Value,
}

/// Above this size (bytes of text), an answer is cut: an encrypted event must stay
/// under the homeserver's 64 KiB (a whole `tree` of a large organisation would not).
pub const ANSWER_MAX_BYTES: usize = 24_000;

impl Answer {
    /// The content of the notice (text, HTML and the structured response),
    /// cut to [`ANSWER_MAX_BYTES`] (the HTML dropped then).
    pub fn content(&self) -> Value {
        // Cut from the whole text (not from the notice, which may be cut already).
        let mut c = self.reply.content();
        let body = self.reply.body.clone();
        if body.len() > ANSWER_MAX_BYTES {
            let mut cut = ANSWER_MAX_BYTES;
            while !body.is_char_boundary(cut) {
                cut -= 1;
            }
            let short = format!(
                "{}\n… (cut: {} bytes in all; ask for a part, e.g. tree <space>)",
                &body[..cut],
                body.len()
            );
            c = json!({ "msgtype": c.get("msgtype").cloned().unwrap_or_else(|| json!("m.notice")), "body": short });
        }
        c[response_key()] = self.response.clone();
        c
    }
}

/// Handles requests: rule R3, then the write path.
#[derive(Debug, Clone)]
pub struct Processor {
    pub ctx: MatrixCtx,
    pub pipeline: Arc<Pipeline>,
    pub store: Arc<dyn RequestStore>,
    pub mode: IdentityMode,
    /// Which accounts are agents (stroma-mcp's directory in the daemon):
    /// their calls carry `ActorKind::Agent`, for their own rights only (an
    /// agent acts for a person through MCP, under a delegation).
    pub agents: Arc<dyn stroma_actions::Agents>,
}

/// The node fields an action may name, in the order they are looked at for
/// the journal line.
const NODE_FIELDS: [&str; 4] = ["node", "parent", "to", "from"];

impl Processor {
    /// Handles one decrypted message of a command room. `None`: nothing to
    /// answer (not the owner of the room, not a request).
    pub async fn handle(&self, msg: &Incoming, ev: &Evidence) -> Option<Answer> {
        match self.store.room_owner(&msg.room_id).await {
            Ok(Some(owner)) if owner == msg.sender => {}
            Ok(_) => return None,
            Err(e) => {
                tracing::error!(room = %msg.room_id, error = %e, "request store");
                return None;
            }
        }
        let parsed = match parse_decision(&msg.content) {
            Some(d) => self.decision_call(&msg.sender, d).await,
            None => parse(&msg.content, self.pipeline.catalog()),
        };
        let (request_id, action, input) = match parsed {
            Parsed::Ignore => return None,
            Parsed::Bad(why) => return Some(simple(&msg.event_id, "bad", &why)),
            Parsed::Read(Command::Help) => {
                let mut a = simple(&msg.event_id, "read", "");
                a.reply = dm_commands::help(self.pipeline.catalog());
                return Some(a);
            }
            Parsed::Read(Command::Secure) => {
                return Some(simple(
                    &msg.event_id,
                    "read",
                    "This is your encrypted command room: requests sent here are checked from your device.",
                ));
            }
            Parsed::Read(cmd) => return Some(self.read(msg, ev, cmd).await),
            Parsed::Call {
                request_id,
                action,
                input,
            } => (
                request_id.unwrap_or_else(|| msg.event_id.clone()),
                action,
                input,
            ),
        };
        let received = Received {
            user: msg.sender.clone(),
            request_id: request_id.clone(),
            event_id: msg.event_id.clone(),
            room_id: msg.room_id.clone(),
            device: ev.sender_device.clone(),
            action: Some(action.clone()),
        };
        match self.store.begin(&received).await {
            Ok(Begin::New) => {}
            Ok(Begin::Seen(done)) => return Some(replayed(&request_id, done)),
            Err(e) => {
                tracing::error!(error = %e, "request store");
                return Some(simple(
                    &request_id,
                    "failed",
                    "Stroma could not record this request; try again later",
                ));
            }
        }
        let answer = self.run(msg, ev, &request_id, &action, input).await;
        let f = Finished {
            status: answer.response["status"]
                .as_str()
                .unwrap_or("failed")
                .to_owned(),
            code: answer.response["code"].as_str().map(str::to_owned),
            reason: answer.response["reason"].as_str().map(str::to_owned),
            call_id: answer.response["call_id"].as_str().map(str::to_owned),
            reply: answer.content(),
        };
        if let Err(e) = self.store.finish(&msg.sender, &request_id, &f).await {
            tracing::error!(error = %e, "request store");
        }
        tracing::info!(
            user = %msg.sender, request = %request_id, action = %action,
            device = ev.sender_device.as_deref().unwrap_or(""),
            status = %f.status, code = f.code.as_deref().unwrap_or(""),
            call_id = f.call_id.as_deref().unwrap_or(""), "request"
        );
        Some(answer)
    }

    /// R3, then the actor checked from the device.
    async fn check(&self, msg: &Incoming, ev: &Evidence) -> Result<Actor, trust::Refusal> {
        let pinned = match self.store.identity(&msg.sender).await {
            Ok(r) => r.map(|r| r.master_key),
            Err(e) => {
                return Err(trust::Refusal {
                    code: "store".into(),
                    reason: format!("Stroma could not read its identities: {e}"),
                });
            }
        };
        match trust::decide(self.mode, ev, pinned.as_deref()) {
            Verdict::Refuse(r) => Err(r),
            Verdict::Accept {
                device,
                identity,
                master_key,
                pin,
            } => {
                if pin && identity == IdentityTrust::Tofu {
                    let rec = IdentityRecord {
                        user: msg.sender.clone(),
                        master_key,
                        trust: IdentityTrust::Tofu,
                        how: "first_use".into(),
                        by: None,
                    };
                    if let Err(e) = self.store.set_identity(&rec).await {
                        tracing::error!(error = %e, "cannot pin an identity");
                    }
                }
                let actor = if self.agents.is_agent(&msg.sender).await {
                    Actor::agent(msg.sender.clone())
                } else {
                    Actor::person(msg.sender.clone())
                };
                Ok(actor.from_device(device, identity))
            }
        }
    }

    /// The call a written decision makes: `approval.decide` on the call it
    /// names, replies to, or the only one waiting for this person.
    async fn decision_call(&self, user: &UserId, d: WrittenDecision) -> Parsed {
        let call = if let Some(c) = d.call.clone() {
            Some(c)
        } else if let Some(ev) = &d.reply_to {
            match self.pipeline.solicitation(ev).await {
                Ok(Some(s)) => Some(s.call_id),
                Ok(None) => None,
                Err(e) => {
                    return Parsed::Bad(format!(
                        "Stroma cannot read its requests for approval: {e}"
                    ));
                }
            }
        } else {
            None
        };
        let call = match call {
            Some(c) => c,
            None => match self.pipeline.pending_for(user).await {
                Ok(list) => match list.as_slice() {
                    [one] => one.call_id.clone(),
                    [] if d.reply_to.is_some() => {
                        return Parsed::Bad(
                            "this message is not a request for your approval".into(),
                        );
                    }
                    [] => return Parsed::Ignore,
                    _ => {
                        return Parsed::Bad(
                            "several calls wait for your approval: reply to the message of the one you decide on".into(),
                        );
                    }
                },
                Err(e) => return Parsed::Bad(format!("Stroma cannot read its held calls: {e}")),
            },
        };
        let mut input = json!({ "call": call, "decision": d.decision });
        if let Some(n) = d.note {
            input["note"] = json!(n);
        }
        Parsed::Call {
            request_id: None,
            action: APPROVAL_DECIDE.to_owned(),
            input,
        }
    }

    async fn read(&self, msg: &Incoming, ev: &Evidence, cmd: Command) -> Answer {
        let actor = match self.check(msg, ev).await {
            Ok(a) => a,
            Err(r) => return refused(&msg.event_id, &r),
        };
        let reply = match dm_commands::run(&self.ctx, &self.pipeline, &actor, cmd).await {
            Ok(r) => r,
            Err(e) => Reply::text(format!("⛔ {e}")),
        };
        Answer {
            reply,
            response: json!({ "request_id": msg.event_id, "status": "read" }),
        }
    }

    async fn run(
        &self,
        msg: &Incoming,
        ev: &Evidence,
        request_id: &str,
        action: &str,
        mut input: Value,
    ) -> Answer {
        let actor = match self.check(msg, ev).await {
            Ok(a) => a,
            Err(r) => {
                let answer = refused(request_id, &r);
                let node = self.concerned(&msg.sender, &input, None).await;
                self.journal_line(
                    node,
                    &msg.sender,
                    ev,
                    action,
                    "refused",
                    None,
                    Some(&r.code),
                )
                .await;
                return answer;
            }
        };
        if let Err(why) = self.resolve_names(&msg.sender, action, &mut input).await {
            return Answer {
                reply: Reply::text(format!("⛔ {action}: {why}")),
                response: json!({ "request_id": request_id, "status": "refused", "code": "names", "reason": why }),
            };
        }
        let req = CallRequest {
            actor: actor.clone(),
            action: action.to_owned(),
            input: input.clone(),
        };
        let (answer, node, status, call_id, code) = match self.pipeline.call(req).await {
            Ok(CallOutcome::Done {
                call_id,
                node,
                changes,
                output,
            }) => {
                let id = node.as_ref().map(ToString::to_string).unwrap_or_default();
                let (text, code) = if action == APPROVAL_DECIDE {
                    let held = output["call"].as_str().unwrap_or("?");
                    let what = format!(
                        "{} of {} on {id}",
                        output["action"].as_str().unwrap_or("?"),
                        output["requester"].as_str().unwrap_or("?")
                    );
                    match (output["decision"].as_str(), output["state"].as_str()) {
                        (Some("approve"), Some("done")) => (
                            format!("✅ approved: {what}, done — call {held}, decision {call_id}"),
                            Some("approved"),
                        ),
                        (Some("approve"), st) => (
                            format!(
                                "⚠ approved: {what}, but it did not run ({}{}) — call {held}",
                                st.unwrap_or("?"),
                                output["error"]
                                    .as_str()
                                    .map(|e| format!(": {e}"))
                                    .unwrap_or_default()
                            ),
                            Some("approved"),
                        ),
                        _ => (
                            format!("⛔ rejected: {what} — call {held}, decision {call_id}"),
                            Some("rejected"),
                        ),
                    }
                } else {
                    (
                        format!(
                            "✅ {action} {id}: {} change(s) — call {call_id}, {}",
                            changes.len(),
                            device_label(&actor)
                        ),
                        None,
                    )
                };
                // A private output is given through the API only, never in a room.
                let output = if self.pipeline.catalog().is_private(action) {
                    json!({ "private": true })
                } else {
                    output
                };
                let a = Answer {
                    reply: Reply::text(text),
                    response: json!({ "request_id": request_id, "status": "done", "call_id": call_id,
                                      "node": id, "output": output }),
                };
                let key = node.map(|n| n.key);
                (a, key, "done", Some(call_id), code)
            }
            Ok(CallOutcome::Held { call_id, reason }) => (
                Answer {
                    reply: Reply::text(format!("⏸ {action} held ({reason}) — call {call_id}")),
                    response: json!({ "request_id": request_id, "status": "held", "call_id": call_id,
                                      "reason": reason }),
                },
                None,
                "held",
                Some(call_id),
                None,
            ),
            Err(f) => {
                let code = match &f.error {
                    CallError::Refused(_) => "refused_by_model",
                    CallError::Denied(_) => "denied",
                    CallError::UnknownAction(_) | CallError::InvalidInput(_) => "invalid",
                    CallError::NotFound(_) => "not_found",
                    CallError::KindNotOffered { .. } => "kind",
                    CallError::Rule(_) => "rule",
                    CallError::Store(_) | CallError::Executor(_) => "error",
                };
                let reason = describe_failure(&f);
                (
                    Answer {
                        reply: Reply::text(format!("⛔ {action}: {reason} — call {}", f.call_id)),
                        response: json!({ "request_id": request_id, "status": "failed", "code": code,
                                          "reason": reason, "call_id": f.call_id }),
                    },
                    None,
                    "failed",
                    Some(f.call_id),
                    Some(code),
                )
            }
        };
        let node = self.concerned(&msg.sender, &input, node).await;
        self.journal_line(
            node,
            &msg.sender,
            ev,
            action,
            status,
            call_id.as_deref(),
            code,
        )
        .await;
        answer
    }

    /// Names of spaces where a node is expected (`under "Website"`): the one
    /// node of that name the person may see; IDs and keys are left as they are.
    /// Only the fields the action's schema names as targets (a capability's `to`
    /// may be an e-mail address); for an action outside the catalog, the usual ones.
    async fn resolve_names(
        &self,
        user: &UserId,
        action: &str,
        input: &mut Value,
    ) -> Result<(), String> {
        let mut all: Option<Vec<Node>> = None;
        let fields: Vec<String> = match self.pipeline.catalog().get(action) {
            Some(d) => d.targets.iter().map(|t| t.field.clone()).collect(),
            None => NODE_FIELDS.iter().map(|f| (*f).to_owned()).collect(),
        };
        for field in fields.iter().map(String::as_str) {
            let Some(v) = input.get(field).and_then(Value::as_str).map(str::to_owned) else {
                continue;
            };
            if let Ok(r) = NodeRef::parse(&v) {
                let mut tx = self.ctx.store.begin().await.map_err(|e| e.to_string())?;
                let found = tx.resolve(&r).await.map_err(|e| e.to_string())?;
                tx.rollback().await.map_err(|e| e.to_string())?;
                if found.is_some() {
                    continue;
                }
            }
            if all.is_none() {
                all = Some(self.visible_nodes(user).await?);
            }
            let wanted = v.trim().to_lowercase();
            let matches: Vec<&Node> = all
                .iter()
                .flatten()
                .filter(|n| n.name.trim().to_lowercase() == wanted && !n.archived)
                .collect();
            match matches.as_slice() {
                [one] => input[field] = json!(one.id().to_string()),
                [] => return Err(format!("no space named \"{v}\" that you can see")),
                many => {
                    let ids: Vec<String> = many.iter().map(|n| n.id().to_string()).collect();
                    return Err(format!(
                        "several spaces are named \"{v}\": {}; use one of these IDs",
                        ids.join(", ")
                    ));
                }
            }
        }
        Ok(())
    }

    async fn visible_nodes(&self, user: &UserId) -> Result<Vec<Node>, String> {
        let mut tx = self.ctx.store.begin().await.map_err(|e| e.to_string())?;
        let roots = tx.roots().await.map_err(|e| e.to_string())?;
        let mut all = Vec::new();
        for r in &roots {
            all.extend(tx.nodes_below(&r.key).await.map_err(|e| e.to_string())?);
        }
        tx.rollback().await.map_err(|e| e.to_string())?;
        all.extend(roots);
        let keys: Vec<NodeKey> = all.iter().map(|n| n.key.clone()).collect();
        let seen = self
            .ctx
            .access
            .visible(user, &keys)
            .await
            .map_err(|e| e.to_string())?;
        let mut uniq = BTreeSet::new();
        all.retain(|n| seen.contains(&n.key) && uniq.insert(n.key.clone()));
        Ok(all)
    }

    /// The node a call concerns: the first node it names that exists (the
    /// parent of a creation, the node moved…), else the one it produced.
    async fn concerned(
        &self,
        _user: &UserId,
        input: &Value,
        produced: Option<NodeKey>,
    ) -> Option<NodeKey> {
        let Ok(mut tx) = self.ctx.store.begin().await else {
            return produced;
        };
        let mut out = None;
        for field in NODE_FIELDS {
            let Some(r) = input
                .get(field)
                .and_then(Value::as_str)
                .and_then(|s| NodeRef::parse(s).ok())
            else {
                continue;
            };
            if let Ok(Some(res)) = tx.resolve(&r).await {
                out = Some(res.key);
                break;
            }
        }
        let _ = tx.rollback().await;
        out.or(produced)
    }

    /// The room of `node` or of its nearest ancestor that has one (following
    /// the carriers), and whether it is encrypted (by its kind).
    async fn journal_room(&self, node: NodeKey) -> Option<(RoomId, bool)> {
        let kinds = self.ctx.kinds.kind_set();
        let mut tx = self.ctx.store.begin().await.ok()?;
        let mut key = node;
        let mut found = None;
        for _ in 0..64 {
            let Ok(Some(n)) = tx.node(&key).await else {
                break;
            };
            if let Some(room) = n.hydration.room_id() {
                let encrypted = kinds.get(&n.kind).is_some_and(|k| k.encrypted());
                found = Some((room.clone(), encrypted));
                break;
            }
            match n.parents.first() {
                Some(p) => key = p.clone(),
                None => break,
            }
        }
        let _ = tx.rollback().await;
        found
    }

    /// A line in the room of the space concerned: who, what, the outcome and
    /// the call, never the input. Rooms of encrypted kinds get none (@stroma
    /// has no device there, D4): the request log and the call journal keep it.
    #[allow(clippy::too_many_arguments)]
    async fn journal_line(
        &self,
        node: Option<NodeKey>,
        user: &UserId,
        ev: &Evidence,
        action: &str,
        status: &str,
        call_id: Option<&str>,
        code: Option<&str>,
    ) {
        let Some(node) = node else { return };
        let Some((room, encrypted)) = self.journal_room(node).await else {
            return;
        };
        if encrypted {
            return;
        }
        let device = ev.sender_device.as_deref().unwrap_or("?");
        let icon = match status {
            "done" => "✅",
            "held" => "⏸",
            _ => "⛔",
        };
        let mut body = format!("📒 {icon} {action} by {user} — {status}");
        if let Some(c) = code {
            body.push_str(&format!(" ({c})"));
        }
        body.push_str(&format!(" · device {device}"));
        if let Some(c) = call_id {
            body.push_str(&format!(" · call {c}"));
        }
        let html = dm_commands::escape(&body);
        let mut content = json!({
            "msgtype": "m.notice", "body": body,
            "format": "org.matrix.custom.html", "formatted_body": html,
        });
        content[call_key()] = json!({ "v": 1, "action": action, "user": user.as_str(), "device": device,
                                      "status": status, "code": code, "call_id": call_id, "via": "device" });
        if let Err(e) = self
            .ctx
            .matrix
            .send(&room, "m.room.message", &content)
            .await
        {
            tracing::warn!(room = %room, error = %e, "cannot write the journal line");
        }
    }
}

/// How the answer names the device a request came from: an identity pinned on
/// first use is not a verified one (oz-stroma-00 H2: "identity pinned", never
/// "verified device", in `tofu` mode).
pub fn device_label(actor: &Actor) -> &'static str {
    match actor.proof.identity() {
        Some(IdentityTrust::Verified) => "from your verified device",
        Some(IdentityTrust::Tofu) => "from your device (identity pinned on first use)",
        None => "from your session",
    }
}

fn simple(request_id: &str, status: &str, text: &str) -> Answer {
    Answer {
        reply: Reply::text(text),
        response: json!({ "request_id": request_id, "status": status, "reason": text }),
    }
}

fn refused(request_id: &str, r: &trust::Refusal) -> Answer {
    Answer {
        reply: Reply::text(format!("⛔ refused ({}): {}", r.code, r.reason)),
        response: json!({ "request_id": request_id, "status": "refused", "code": r.code,
                          "reason": r.reason }),
    }
}

fn replayed(request_id: &str, done: Option<Finished>) -> Answer {
    match done {
        Some(f) => {
            let mut response = f.reply.get(response_key()).cloned().unwrap_or_else(
                || json!({ "request_id": request_id, "status": f.status, "call_id": f.call_id }),
            );
            response["replay"] = json!(true);
            let body = f.reply["body"].as_str().unwrap_or("").to_owned();
            Answer {
                reply: Reply::text(format!("↩ already handled: {body}")),
                response,
            }
        }
        None => Answer {
            reply: Reply::text("↩ already received: this request is not run twice"),
            response: json!({ "request_id": request_id, "status": "received", "replay": true }),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_answers_are_cut_to_fit_an_event() {
        let a = Answer {
            reply: Reply::text("x".repeat(100_000)),
            response: json!({ "request_id": "$r", "status": "read" }),
        };
        let c = a.content();
        let body = c["body"].as_str().unwrap();
        assert!(body.len() < ANSWER_MAX_BYTES + 200 && body.contains("cut: 100000 bytes"));
        assert!(c.get("formatted_body").is_none());
        assert_eq!(c[response_key()]["status"], "read");
        let small = Answer {
            reply: Reply::text("ok"),
            response: json!({}),
        };
        assert_eq!(small.content()["body"], "ok");
    }

    #[test]
    fn decisions_are_replies_words_or_structured() {
        let reply = json!({ "msgtype": "m.text", "body": "> <@stroma_device:x> Approval asked…\n\noui",
            "m.relates_to": { "m.in_reply_to": { "event_id": "$ask" } } });
        let d = parse_decision(&reply).unwrap();
        assert_eq!(
            (d.decision, d.reply_to.as_deref(), d.call),
            ("approve", Some("$ask"), None)
        );
        let id = "01938a6e-1c2b-7d3e-8f40-123456789abc";
        let d = parse_decision(
            &json!({ "msgtype": "m.text", "body": format!("reject {id} not this week") }),
        )
        .unwrap();
        assert_eq!(d.decision, "reject");
        assert_eq!(d.call.as_deref(), Some(id));
        assert_eq!(d.note.as_deref(), Some("not this week"));
        let d = parse_decision(&json!({ "msgtype": "m.text", "body": "Yes!" })).unwrap();
        assert_eq!((d.decision, d.call), ("approve", None));
        let s = json!({ "msgtype": "m.text", "body": "approve",
            approval_key(): { "call_id": id, "decision": "approve" } });
        assert_eq!(parse_decision(&s).unwrap().call.as_deref(), Some(id));
        // Not decisions: commands, other words, reactions, notices.
        for c in [
            json!({ "msgtype": "m.text", "body": "create project Homepage" }),
            json!({ "msgtype": "m.text", "body": "yesterday" }),
            json!({ "msgtype": "m.notice", "body": "yes" }),
            json!({ "m.relates_to": { "rel_type": "m.annotation", "key": "👍" } }),
        ] {
            assert!(parse_decision(&c).is_none(), "{c}");
        }
    }
}
