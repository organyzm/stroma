// SPDX-License-Identifier: AGPL-3.0-or-later
//! The runner: plays the flows of held calls, one tick at a time (the daemon
//! calls [`Runner::tick`] every few seconds).
//!
//! Each tick: changes of the graph (the `graph` triggers), the `held` steps of
//! every pending call from where its flow stopped (its position is kept in the
//! call's `flow_state`), the core's deadline (`Pipeline::expire_due`, whatever
//! the flow), approved calls not run yet (`Pipeline::resume`, idempotent: after a
//! crash between the decision and the execution) and the `settled` steps of calls
//! that just ended. Messages go through a [`Notifier`] (Stroma's device, in each
//! person's Impulse room).

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_actions::{Clock, Decider, HeldError, Pipeline};
use stroma_graph::ns::EVENT_NS;
use stroma_graph::ports::held::{Approver, HeldCall, HeldState, Solicitation};
use stroma_graph::ports::store::{ChangeFeed, FeedStart, GraphStore};
use stroma_graph::{ChangeEvent, NodeKey, UserId};

use crate::flow::{Audience, Flow, Step};
use crate::rules::Policy;

/// The outbox subscriber of the graph triggers.
pub const SUBSCRIBER: &str = "approval";
/// Calls that ended less than this long ago get their `settled` steps.
const SETTLED_WINDOW_MS: i64 = 2 * 86_400_000;
/// An approval younger than this is being run by the decision itself.
const FRESH_APPROVAL_MS: i64 = 60_000;

/// `EVENT_NS.approval.v1`: the member of Stroma's messages about a held call.
pub fn approval_key() -> String {
    format!("{EVENT_NS}.approval.v1")
}

/// Sends messages to people.
#[async_trait]
pub trait Notifier: Send + Sync + fmt::Debug {
    /// Sends `content` (an `m.room.message`) to `user`; returns the room and the
    /// event ID.
    async fn send_to(&self, user: &UserId, content: Value) -> Result<(String, String), String>;
}

/// What one tick did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub sent: usize,
    pub expired: usize,
    pub cancelled: usize,
    pub resumed: usize,
    pub settled: usize,
    /// Decisions a flow tried, refused by the core.
    pub refused: usize,
    pub errors: usize,
}

#[derive(Debug, Clone)]
pub struct Runner {
    pipeline: Arc<Pipeline>,
    graph: Arc<dyn GraphStore>,
    feed: Option<Arc<dyn ChangeFeed>>,
    policy: Arc<Policy>,
    notifier: Arc<dyn Notifier>,
    /// Which accounts are agents: never asked to decide.
    agents: Arc<dyn stroma_actions::Agents>,
    clock: Arc<dyn Clock>,
    subscribed: Arc<std::sync::atomic::AtomicBool>,
    /// How messages name spaces and people (stroma-18).
    names: Arc<dyn stroma_actions::Names>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Solicit,
    Remind,
    Notify,
}

impl Runner {
    pub fn new(
        pipeline: Arc<Pipeline>,
        graph: Arc<dyn GraphStore>,
        policy: Arc<Policy>,
        notifier: Arc<dyn Notifier>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            pipeline,
            graph,
            feed: None,
            policy,
            notifier,
            agents: Arc::new(stroma_actions::NoAgents),
            clock,
            subscribed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            names: Arc::new(stroma_actions::NoNames),
        }
    }

    /// Names spaces and people in the messages (their names, not their IDs).
    pub fn with_names(mut self, names: Arc<dyn stroma_actions::Names>) -> Self {
        self.names = names;
        self
    }

    /// Reacts to changes of the graph (the flows' `graph` triggers).
    pub fn with_feed(mut self, feed: Arc<dyn ChangeFeed>) -> Self {
        self.feed = Some(feed);
        self
    }

    pub fn with_agents(mut self, agents: Arc<dyn stroma_actions::Agents>) -> Self {
        self.agents = agents;
        self
    }

    /// One pass over every held call.
    pub async fn tick(&self) -> Report {
        let mut rep = Report::default();
        self.graph_changes(&mut rep).await;
        match self
            .pipeline
            .held_calls(&[HeldState::Pending], 0, 500)
            .await
        {
            Ok(list) => {
                for h in list {
                    self.advance(&h, &mut rep).await;
                }
            }
            Err(e) => {
                rep.errors += 1;
                tracing::warn!(error = %e, "approval: cannot list held calls");
            }
        }
        match self.pipeline.expire_due().await {
            Ok(ids) => rep.expired += ids.len(),
            Err(e) => tracing::warn!(error = %e, "approval: expiry"),
        }
        let now = self.clock.now_ms();
        if let Ok(list) = self
            .pipeline
            .held_calls(&[HeldState::Approved, HeldState::Running], 0, 100)
            .await
        {
            for h in list {
                let due = match h.state {
                    HeldState::Approved => {
                        now - h.decided_at_ms.unwrap_or(h.updated_at_ms) >= FRESH_APPROVAL_MS
                    }
                    _ => now - h.updated_at_ms >= stroma_actions::held::STALE_RUNNING_MS,
                };
                if due {
                    match self.pipeline.resume(&h.call_id).await {
                        Ok(_) => rep.resumed += 1,
                        Err(f) => {
                            tracing::warn!(call = %h.call_id, error = %f.error, "approval: resume")
                        }
                    }
                }
            }
        }
        let ended = [
            HeldState::Done,
            HeldState::Failed,
            HeldState::Rejected,
            HeldState::Expired,
            HeldState::Cancelled,
        ];
        if let Ok(list) = self
            .pipeline
            .held_calls(&ended, now - SETTLED_WINDOW_MS, 500)
            .await
        {
            for h in list {
                if h.flow_state.get("settled").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                self.settle(&h, &mut rep).await;
            }
        }
        rep
    }

    /// The `held` steps of a pending call, from where its flow stopped.
    async fn advance(&self, h: &HeldCall, rep: &mut Report) {
        let flow = self.policy.flow(Some(&h.flow)).clone();
        let rule = self.policy.rules.find(&h.action).cloned();
        let params = self.policy.params(&flow, rule.as_ref());
        let mut st = if h.flow_state.is_object() {
            h.flow_state.clone()
        } else {
            json!({})
        };
        let start = st.get("step").and_then(Value::as_u64).unwrap_or(0) as usize;
        let mut step = start;
        let mut since = st
            .get("since")
            .and_then(Value::as_i64)
            .unwrap_or(h.held_at_ms);
        let mut changed = false;
        while let Some(s) = flow.held.get(step) {
            let now = self.clock.now_ms();
            let go_on = match s {
                Step::Solicit(a) => {
                    self.send_step(h, &flow, *a, Kind::Solicit, &mut st, rep, &mut changed)
                        .await
                }
                Step::Remind(a) => {
                    self.send_step(h, &flow, *a, Kind::Remind, &mut st, rep, &mut changed)
                        .await
                }
                Step::Notify(a) => {
                    self.send_step(h, &flow, *a, Kind::Notify, &mut st, rep, &mut changed)
                        .await
                }
                Step::Wait(w) if w == "deadline" => now >= h.expires_at_ms,
                Step::Wait(w) => match flow.delay_ms(w, &params) {
                    Ok(d) => now - since >= d,
                    Err(e) => {
                        tracing::warn!(flow = %flow.name, error = %e, "approval: bad delay");
                        false
                    }
                },
                Step::Expire => match self.pipeline.expire(&h.call_id).await {
                    Ok(_) => {
                        rep.expired += 1;
                        true
                    }
                    Err(HeldError::Closed(_)) => true,
                    Err(_) => false,
                },
                Step::Cancel(why) => {
                    match self
                        .pipeline
                        .cancel(&h.call_id, &format!("flow:{}", flow.name), why)
                        .await
                    {
                        Ok(_) => rep.cancelled += 1,
                        Err(e) => tracing::debug!(error = %e, "approval: cancel"),
                    }
                    true
                }
                Step::Decide(d) => {
                    let r = self
                        .pipeline
                        .decide(&h.call_id, *d, Decider::Flow(flow.name.clone()), None)
                        .await;
                    if let Err(e) = r {
                        rep.refused += 1;
                        tracing::warn!(call = %h.call_id, flow = %flow.name, error = %e,
                            "approval: a flow tried to decide; refused by the core");
                    }
                    true
                }
            };
            if !go_on {
                break;
            }
            step += 1;
            since = now;
            st["sent"] = json!([]);
            changed = true;
            if matches!(s, Step::Expire | Step::Cancel(_)) {
                break;
            }
        }
        if changed || step != start {
            st["step"] = json!(step);
            st["since"] = json!(since);
            if let Err(e) = self.pipeline.set_flow_state(&h.call_id, st).await {
                rep.errors += 1;
                tracing::warn!(call = %h.call_id, error = %e, "approval: flow state");
            }
        }
    }

    /// Sends one step's messages to those not reached yet; `true` once all are.
    #[allow(clippy::too_many_arguments)]
    async fn send_step(
        &self,
        h: &HeldCall,
        flow: &Flow,
        audience: Audience,
        kind: Kind,
        st: &mut Value,
        rep: &mut Report,
        changed: &mut bool,
    ) -> bool {
        let people = self.audience(h, audience).await;
        if people.is_empty() && audience == Audience::Approvers && kind == Kind::Solicit {
            let _ = self
                .pipeline
                .log_held(
                    &h.call_id,
                    "flow",
                    Some(format!("flow:{}", flow.name)),
                    Some(&format!("nobody holds {} there yet: nobody asked", h.by)),
                )
                .await;
        }
        let mut sent: Vec<String> = st
            .get("sent")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let mut all = true;
        for u in people {
            if sent.contains(&u.to_string()) {
                continue;
            }
            let content = self.message(h, kind, audience, &u).await;
            match self.notifier.send_to(&u, content).await {
                Ok((room_id, event_id)) => {
                    rep.sent += 1;
                    sent.push(u.to_string());
                    *changed = true;
                    if audience == Audience::Approvers && kind != Kind::Notify {
                        let s = Solicitation {
                            event_id,
                            call_id: h.call_id.clone(),
                            user: u.clone(),
                            room_id,
                            at_ms: self.clock.now_ms(),
                        };
                        let ev = if kind == Kind::Remind {
                            "reminded"
                        } else {
                            "solicited"
                        };
                        if let Err(e) = self.pipeline.record_solicitation(&s, ev, &flow.name).await
                        {
                            tracing::warn!(error = %e, "approval: solicitation not recorded");
                        }
                    }
                }
                Err(e) => {
                    all = false;
                    rep.errors += 1;
                    tracing::warn!(call = %h.call_id, user = %u, error = %e, "approval: cannot send");
                }
            }
        }
        st["sent"] = json!(sent);
        all
    }

    async fn audience(&self, h: &HeldCall, a: Audience) -> Vec<UserId> {
        let people = match a {
            Audience::Requester => vec![h.actor.user.clone()],
            Audience::Approvers => self.pipeline.approvers(&h.by, h.node.as_ref()).await,
        };
        let mut out = Vec::with_capacity(people.len());
        for u in people {
            if a == Audience::Requester || !self.agents.is_agent(&u).await {
                out.push(u);
            }
        }
        out
    }

    async fn node_label(&self, key: Option<&NodeKey>) -> (String, String) {
        let Some(key) = key else {
            return ("-".into(), String::new());
        };
        let Ok(mut tx) = self.graph.begin().await else {
            return (key.to_string(), String::new());
        };
        let node = tx.node(key).await.ok().flatten();
        let _ = tx.rollback().await;
        match node {
            Some(n) => (n.id().to_string(), n.name),
            None => (key.to_string(), String::new()),
        }
    }

    async fn message(&self, h: &HeldCall, kind: Kind, audience: Audience, _to: &UserId) -> Value {
        let (id, name) = self.node_label(h.node.as_ref()).await;
        // Plain words (stroma-18): the action's label, the space's name, the input told in
        // words; never raw JSON nor the call's ID (both stay in the event's metadata).
        let place = if name.is_empty() {
            id.clone()
        } else {
            name.clone()
        };
        let names = &*self.names;
        let label = stroma_actions::say::label_of(self.pipeline.catalog(), &h.action);
        let input = match self.pipeline.catalog().get(&h.action) {
            Some(d) => {
                let told = stroma_actions::say::told(&d, &h.input, names).await;
                stroma_actions::say::line(&d, &told)
            }
            None => String::new(),
        };
        let what = match (input.is_empty(), h.node.is_some()) {
            (true, true) => format!("{label} in {place}"),
            (true, false) => label.clone(),
            (false, true) => format!("{label} in {place} ({input})"),
            (false, false) => format!("{label} ({input})"),
        };
        let requester = stroma_actions::person_name(names, &h.actor.user).await;
        let own = matches!(&h.by, Approver::User(u) if u == &h.actor.user) && !h.actor.is_agent();
        let setup = h.action == SETUP_ACTION;
        let body = match (kind, audience) {
            // The setup of the organisation (stroma-17): plain sentences, the recap of the questionnaire.
            (Kind::Solicit | Kind::Remind, Audience::Approvers) if setup => {
                setup_ask(h, kind == Kind::Remind)
            }
            _ if setup => setup_outcome(h),
            // A device-only action asked from a session the homeserver alone vouches for (a widget, the API):
            // the person confirms it from their own verified device.
            (Kind::Solicit | Kind::Remind, Audience::Approvers) if own => format!(
                "🔐 Confirm from this device: {what}. You asked for it from a widget or the API, which your homeserver alone vouches for. Answer the poll, or reply approve or reject, from a device of yours that Stroma verified. Without an answer it expires on {}.",
                utc(h.expires_at_ms),
            ),
            (Kind::Solicit | Kind::Remind, Audience::Approvers) => format!(
                "{} {} asks: {what}. Answer the poll, or reply approve or reject to this message, from a device of yours that Stroma verified. Without a decision it expires on {}.",
                if kind == Kind::Remind {
                    "⏰ Reminder:"
                } else {
                    "🔔"
                },
                match &h.actor.agent {
                    // An agent acting for the person (a delegation): the person decides for their agent.
                    Some(agent) => format!(
                        "Your agent {}, for {requester},",
                        stroma_actions::person_name(names, agent).await
                    ),
                    None => requester.clone(),
                },
                utc(h.expires_at_ms),
            ),
            _ => self.outcome_text(h, &what).await,
        };
        let mut content = json!({ "msgtype": "m.notice", "body": body });
        content[approval_key()] = json!({
            "v": 1,
            "kind": match kind { Kind::Solicit => "solicit", Kind::Remind => "remind", Kind::Notify => "notify" },
            "call_id": h.call_id, "action": h.action, "requester": h.actor.user.as_str(), "node": id,
            "by": h.by.to_string(), "state": h.state.as_str(), "expires_at_ms": h.expires_at_ms,
        });
        if let Some(agent) = &h.actor.agent {
            content[approval_key()]["agent"] = json!(agent.as_str());
        }
        if setup {
            let name = h.input.get("name").and_then(Value::as_str).unwrap_or("?");
            content[approval_key()]["question"] =
                json!(format!("Set up the organisation \"{name}\"?"));
        }
        content
    }

    async fn outcome_text(&self, h: &HeldCall, what: &str) -> String {
        let by = match &h.decided_by {
            Some(a) => stroma_actions::person_name(&*self.names, &a.user).await,
            None => "someone".into(),
        };
        let note = h.note.clone().map(|n| format!(": {n}")).unwrap_or_default();
        match h.state {
            HeldState::Done => format!("✅ {what}: approved by {by}, done."),
            HeldState::Failed => format!("⚠ {what}: approved by {by}, but it failed{note}."),
            HeldState::Rejected => format!("⛔ {what}: rejected by {by}{note}."),
            HeldState::Expired => {
                format!("⌛ {what}: expired, nobody who may decide did so in time.")
            }
            HeldState::Cancelled => format!(
                "🚫 {what}: {}.",
                h.note.clone().unwrap_or_else(|| "cancelled".into())
            ),
            s => format!("{what}: {s}."),
        }
    }

    /// The `settled` steps, once.
    async fn settle(&self, h: &HeldCall, rep: &mut Report) {
        let flow = self.policy.flow(Some(&h.flow)).clone();
        let mut st = if h.flow_state.is_object() {
            h.flow_state.clone()
        } else {
            json!({})
        };
        st["sent"] = st.get("settled_sent").cloned().unwrap_or_else(|| json!([]));
        let mut all = true;
        let mut changed = false;
        for s in &flow.settled {
            if let Step::Notify(a) = s {
                all &= self
                    .send_step(h, &flow, *a, Kind::Notify, &mut st, rep, &mut changed)
                    .await;
            }
        }
        st["settled_sent"] = st["sent"].clone();
        st["settled"] = json!(all);
        if all {
            rep.settled += 1;
        }
        if let Err(e) = self.pipeline.set_flow_state(&h.call_id, st).await {
            tracing::warn!(call = %h.call_id, error = %e, "approval: flow state");
        }
    }

    /// The `graph` triggers: for each change, the pending calls on that node
    /// (an archive: also the nodes below) whose flow listens to it.
    async fn graph_changes(&self, rep: &mut Report) {
        let Some(feed) = &self.feed else { return };
        if !self.subscribed.load(std::sync::atomic::Ordering::SeqCst) {
            if let Err(e) = feed.subscribe(SUBSCRIBER, FeedStart::Now).await {
                tracing::warn!(error = %e, "approval: cannot subscribe to the changes");
                return;
            }
            self.subscribed
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let Ok(items) = feed.poll(SUBSCRIBER, 200).await else {
            return;
        };
        let Some(last) = items.last().map(|i| i.seq) else {
            return;
        };
        let pending = self
            .pipeline
            .held_calls(&[HeldState::Pending], 0, 500)
            .await
            .unwrap_or_default();
        if !pending.is_empty() {
            for item in &items {
                let ev = &item.change.event;
                let mut keys: Vec<&NodeKey> = vec![ev.key()];
                if let ChangeEvent::NodeArchived { subtree, .. } = ev {
                    keys.extend(subtree.iter());
                }
                for h in &pending {
                    let Some(node) = &h.node else { continue };
                    if !keys.contains(&node) {
                        continue;
                    }
                    let flow = self.policy.flow(Some(&h.flow)).clone();
                    let Some(g) = &flow.graph else { continue };
                    if !g.changes.iter().any(|c| c == ev.type_name()) {
                        continue;
                    }
                    let Ok(Some(cur)) = self.pipeline.held_call(&h.call_id).await else {
                        continue;
                    };
                    if cur.state != HeldState::Pending {
                        continue;
                    }
                    let mut st = json!({});
                    let mut changed = false;
                    for s in &g.steps {
                        match s {
                            Step::Cancel(why) => {
                                if self
                                    .pipeline
                                    .cancel(&h.call_id, &format!("flow:{}", flow.name), why)
                                    .await
                                    .is_ok()
                                {
                                    rep.cancelled += 1;
                                }
                            }
                            Step::Notify(a) | Step::Solicit(a) => {
                                let kind = if matches!(s, Step::Solicit(_)) {
                                    Kind::Solicit
                                } else {
                                    Kind::Notify
                                };
                                let latest = self
                                    .pipeline
                                    .held_call(&h.call_id)
                                    .await
                                    .ok()
                                    .flatten()
                                    .unwrap_or_else(|| cur.clone());
                                st["sent"] = json!([]);
                                self.send_step(
                                    &latest,
                                    &flow,
                                    *a,
                                    kind,
                                    &mut st,
                                    rep,
                                    &mut changed,
                                )
                                .await;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        let _ = feed.ack(SUBSCRIBER, last).await;
    }
}

/// The action that sets the organisation up (stroma-17).
pub const SETUP_ACTION: &str = "instance.setup";

fn setup_name(h: &HeldCall) -> String {
    h.input
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("?")
        .to_owned()
}

/// Asking the owners to approve the setup, in plain sentences.
fn setup_ask(h: &HeldCall, remind: bool) -> String {
    let name = setup_name(h);
    let kinds = match h.input.get("kinds").and_then(Value::as_str).unwrap_or("?") {
        "model" => "the kinds of spaces of its authorization model".to_owned(),
        k => format!("the kinds of spaces \"{k}\""),
    };
    let others = h
        .input
        .get("owners")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|s| !s.is_empty())
        .map(|s| format!(" The other owners, {s}, will be owners too."))
        .unwrap_or_default();
    format!(
        "{}{} proposes to set up the organisation \"{name}\", with {kinds}.{others} \
         Then Stroma starts its daily work (checking the rooms every night, reminders of approvals, news here). \
         Approve or reject with the poll below, or reply approve or reject to this message, from a device of yours that \
         Stroma verified. One owner is enough. Without an answer the proposal ends on {}.",
        if remind { "⏰ Reminder: " } else { "🌱 " },
        h.actor.user,
        utc(h.expires_at_ms)
    )
}

/// What became of the setup, for the owners and the one who proposed it.
fn setup_outcome(h: &HeldCall) -> String {
    let name = setup_name(h);
    let by = h
        .decided_by
        .as_ref()
        .map(|a| a.user.to_string())
        .unwrap_or_else(|| "?".into());
    match h.state {
        HeldState::Done => format!(
            "✅ Approved by {by}: the organisation \"{name}\" is set up. Your command center is ready: write !help there to see what you can do."
        ),
        HeldState::Failed => format!(
            "⚠ Approved by {by}, but the setup of \"{name}\" stopped: {}. Write !setup in your command center to try again.",
            h.note.clone().unwrap_or_else(|| "an error".into())
        ),
        HeldState::Rejected => format!(
            "⛔ Rejected by {by}: \"{name}\" is not set up. Write !setup in your command center to answer the questionnaire again."
        ),
        HeldState::Expired => format!(
            "⌛ Nobody approved the setup of \"{name}\" in time. Write !setup in your command center to start again."
        ),
        HeldState::Cancelled => format!(
            "🚫 The setup of \"{name}\" was cancelled: {}.",
            h.note.clone().unwrap_or_else(|| "cancelled".into())
        ),
        s => format!("The setup of \"{name}\": {s}."),
    }
}

/// `YYYY-MM-DD HH:MM UTC` (no time-zone database in the core).
pub fn utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Days to civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        (rem % 3600) / 60
    )
}

#[cfg(test)]
mod tests {
    use super::utc;

    #[test]
    fn utc_dates() {
        assert_eq!(utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc(1_796_083_200_000), "2026-12-01 00:00 UTC");
        assert_eq!(
            utc(951_782_400_000 + 3_600_000 * 13 + 60_000 * 7),
            "2000-02-29 13:07 UTC"
        );
    }
}
