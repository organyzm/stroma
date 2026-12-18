// SPDX-License-Identifier: AGPL-3.0-or-later
//! Held calls (stroma-06): the core keeps a held call and settles it only
//! when its invariants hold; a flow never decides; an approved call runs once.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use async_trait::async_trait;
use serde_json::json;
use stroma_actions::{
    Access, AccessError, Audience, CallError, CallOutcome, CallRequest, Catalog, Clock, Decider,
    Decision, Explanation, Gate, GateDecision, GateRequest, HeldError, Hold, PermitAll, Pipeline,
};
use stroma_graph::mem::MemStore;
use stroma_graph::ports::held::{Approver, HeldState};
use stroma_graph::ports::kinds::StaticKinds;
use stroma_graph::ports::store::CallStatus;
use stroma_graph::{Actor, IdentityTrust, NodeKey, UserId};

const START: i64 = 1_800_000_000_000;
const DAY: i64 = 24 * 3600 * 1000;

#[derive(Debug)]
struct TestClock(AtomicI64);

impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn user(s: &str) -> UserId {
    UserId::parse(s).unwrap()
}

/// Alice holds manage everywhere; Bob, Carla and Eve have a lesser role.
#[derive(Debug)]
struct Owners;

#[async_trait]
impl Access for Owners {
    async fn visible(
        &self,
        _user: &UserId,
        nodes: &[NodeKey],
    ) -> Result<BTreeSet<NodeKey>, AccessError> {
        Ok(nodes.iter().cloned().collect())
    }
    async fn audience(&self, _node: &NodeKey) -> Result<Audience, AccessError> {
        Ok(Audience {
            members: [
                "@alice:acme.example",
                "@bob:other.example",
                "@carla:acme.example",
            ]
            .into_iter()
            .map(user)
            .collect(),
            moderators: [user("@alice:acme.example")].into_iter().collect(),
            invited: None,
        })
    }
    async fn explain(
        &self,
        u: &UserId,
        permission: &str,
        _node: &NodeKey,
    ) -> Result<Explanation, AccessError> {
        let allowed = u.localpart() == "alice" || permission != "manage";
        Ok(Explanation {
            allowed,
            reason: if allowed {
                "owner".into()
            } else {
                "member only".into()
            },
            path: Vec::new(),
        })
    }
}

/// space.archive waits for manage, unless the caller is Alice (not an agent).
#[derive(Debug)]
struct ArchiveNeedsManage;

#[async_trait]
impl Gate for ArchiveNeedsManage {
    async fn check(&self, r: &GateRequest) -> GateDecision {
        if r.action != "space.archive"
            || (r.actor.user.localpart() == "alice" && !r.actor.is_agent())
        {
            return GateDecision::Allow;
        }
        GateDecision::Hold(Hold {
            reason: "waits for manage".into(),
            by: Approver::Permission("manage".into()),
            node: None,
            expires_at_ms: START + 7 * DAY,
            flow: "test".into(),
            level: Default::default(),
        })
    }
}

fn setup() -> (MemStore, Pipeline, Arc<TestClock>) {
    let store = MemStore::new();
    let clock = Arc::new(TestClock(AtomicI64::new(START)));
    let kinds =
        Arc::new(StaticKinds::from_yaml(include_str!("../../../kinds/organyzm.yaml")).unwrap());
    let p = Pipeline::builder(Catalog::builtin().unwrap(), Arc::new(store.clone()), kinds)
        .authorizer(Arc::new(PermitAll))
        .gate(Arc::new(ArchiveNeedsManage))
        .access(Arc::new(Owners))
        .clock(clock.clone())
        .build()
        .unwrap();
    (store, p, clock)
}

fn person(s: &str) -> Actor {
    Actor::person(user(s))
}

fn verified(s: &str) -> Actor {
    person(s).from_device("DEVICE", IdentityTrust::Verified)
}

async fn create(p: &Pipeline, name: &str, parent: Option<&NodeKey>) -> NodeKey {
    let mut input =
        json!({"name": name, "kind": if parent.is_some() { "project" } else { "organization" }});
    if let Some(k) = parent {
        input["parent"] = json!(k.as_str());
    }
    match p
        .call(CallRequest {
            actor: person("@alice:acme.example"),
            action: "space.create".into(),
            input,
        })
        .await
        .unwrap()
    {
        CallOutcome::Done { node, .. } => node.unwrap().key,
        other => panic!("{other:?}"),
    }
}

async fn ask_archive(p: &Pipeline, actor: Actor, node: &NodeKey) -> String {
    match p
        .call(CallRequest {
            actor,
            action: "space.archive".into(),
            input: json!({"node": node.as_str()}),
        })
        .await
        .unwrap()
    {
        CallOutcome::Held { call_id, .. } => call_id,
        other => panic!("expected held: {other:?}"),
    }
}

fn decide_req(actor: Actor, call: &str, decision: &str) -> CallRequest {
    CallRequest {
        actor,
        action: "approval.decide".into(),
        input: json!({"call": call, "decision": decision}),
    }
}

fn archived_changes(store: &MemStore) -> usize {
    store
        .changes()
        .iter()
        .filter(|c| c.change.event.type_name() == "node.archived")
        .count()
}

#[tokio::test]
async fn only_a_verified_holder_releases_a_held_call_and_it_runs_once() {
    let (store, p, _clock) = setup();
    let acme = create(&p, "Acme", None).await;
    let dupont = create(&p, "Dupont", Some(&acme)).await;
    let call = ask_archive(&p, verified("@bob:other.example"), &dupont).await;

    let held = store.held_entries();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].state, HeldState::Pending);
    assert_eq!(held[0].node.as_ref(), Some(&dupont));
    assert_eq!(held[0].expires_at_ms, START + 7 * DAY);
    let j = store.journal_entries();
    assert_eq!(
        j.iter().find(|e| e.call_id == call).unwrap().status,
        CallStatus::Held
    );

    // A flow never decides: refused by the core, recorded.
    let e = p
        .decide(&call, Decision::Approve, Decider::Flow("test".into()), None)
        .await
        .unwrap_err();
    assert!(
        matches!(&e, HeldError::NotADecider(r) if r.contains("never decides")),
        "{e}"
    );
    // Neither an agent (even from a verified device), nor the server's word,
    // nor a pinned (tofu) identity, nor someone without the right.
    let eve = Actor::agent(user("@eve:acme.example")).from_device("E", IdentityTrust::Verified);
    let agent_alice =
        Actor::agent(user("@alice:acme.example")).from_device("A", IdentityTrust::Verified);
    let tofu = person("@alice:acme.example").from_device("T", IdentityTrust::Tofu);
    for (who, why) in [
        (eve, "agent never approves"),
        (agent_alice, "agent never approves"),
        (person("@alice:acme.example"), "own device"),
        (tofu, "verified"),
        (verified("@carla:acme.example"), "does not hold manage"),
        (verified("@bob:other.example"), "does not hold manage"),
    ] {
        let f = p
            .call(decide_req(who.clone(), &call, "approve"))
            .await
            .unwrap_err();
        assert!(
            matches!(&f.error, CallError::Denied(r) if r.contains(why)),
            "{who:?}: {:?}",
            f.error
        );
    }
    assert_eq!(store.held_entries()[0].state, HeldState::Pending);
    assert!(!store.node(&dupont).unwrap().archived);
    let refused = store
        .held_log()
        .iter()
        .filter(|e| e.event == "refused")
        .count();
    assert_eq!(refused, 7);
    assert!(
        store
            .held_log()
            .iter()
            .any(|e| e.event == "refused" && e.by.as_deref() == Some("flow:test"))
    );

    // Alice, verified, holds manage: approved, then run.
    let out = p
        .call(decide_req(
            verified("@alice:acme.example"),
            &call,
            "approve",
        ))
        .await
        .unwrap();
    let CallOutcome::Done { output, node, .. } = out else {
        panic!("{out:?}")
    };
    assert_eq!(output["state"], "done", "{output}");
    assert_eq!(node.unwrap().key, dupont);
    assert!(store.node(&dupont).unwrap().archived);
    assert_eq!(archived_changes(&store), 1);
    let h = &store.held_entries()[0];
    assert_eq!(h.state, HeldState::Done);
    assert_eq!(h.decided_by.as_ref().unwrap().user.localpart(), "alice");
    let j = store.journal_entries();
    assert_eq!(
        j.iter().find(|e| e.call_id == call).unwrap().status,
        CallStatus::Done
    );

    // Idempotent: resuming again, or the same decision again, runs nothing.
    assert!(matches!(
        p.resume(&call).await.unwrap(),
        CallOutcome::Done { .. }
    ));
    let again = p
        .call(decide_req(
            verified("@alice:acme.example"),
            &call,
            "approve",
        ))
        .await
        .unwrap();
    assert!(matches!(again, CallOutcome::Done { .. }));
    assert_eq!(archived_changes(&store), 1);
    // Another decision on a settled call is refused.
    let f = p
        .call(decide_req(verified("@alice:acme.example"), &call, "reject"))
        .await
        .unwrap_err();
    assert!(matches!(f.error, CallError::Denied(r) if r.contains("already done")));
}

#[tokio::test]
async fn with_identity_tofu_a_pinned_identity_decides_but_an_agent_still_never_does() {
    // [approval] identity = "tofu" (oz-stroma-02, D42): for deployments without an
    // operator to verify every person; the decision still comes from a device.
    let store = MemStore::new();
    let clock = Arc::new(TestClock(AtomicI64::new(START)));
    let kinds =
        Arc::new(StaticKinds::from_yaml(include_str!("../../../kinds/organyzm.yaml")).unwrap());
    let p = Pipeline::builder(Catalog::builtin().unwrap(), Arc::new(store.clone()), kinds)
        .authorizer(Arc::new(PermitAll))
        .gate(Arc::new(ArchiveNeedsManage))
        .access(Arc::new(Owners))
        .clock(clock)
        .decision_identity(IdentityTrust::Tofu)
        .build()
        .unwrap();
    let acme = create(&p, "Acme", None).await;
    let dupont = create(&p, "Dupont", Some(&acme)).await;
    let call = ask_archive(&p, verified("@bob:other.example"), &dupont).await;
    let agent = Actor::agent(user("@alice:acme.example")).from_device("A", IdentityTrust::Tofu);
    for (who, why) in [
        (agent, "agent never approves"),
        (person("@alice:acme.example"), "own device"),
        (
            person("@carla:acme.example").from_device("C", IdentityTrust::Tofu),
            "does not hold manage",
        ),
    ] {
        let f = p
            .call(decide_req(who.clone(), &call, "approve"))
            .await
            .unwrap_err();
        assert!(
            matches!(&f.error, CallError::Denied(r) if r.contains(why)),
            "{who:?}: {:?}",
            f.error
        );
    }
    let tofu = person("@alice:acme.example").from_device("T", IdentityTrust::Tofu);
    let out = p.call(decide_req(tofu, &call, "approve")).await.unwrap();
    assert!(matches!(out, CallOutcome::Done { .. }), "{out:?}");
    assert!(store.node(&dupont).unwrap().archived);
}

#[tokio::test]
async fn rejected_and_expired_calls_never_run() {
    let (store, p, clock) = setup();
    let acme = create(&p, "Acme", None).await;
    let a = create(&p, "A", Some(&acme)).await;
    let b = create(&p, "B", Some(&acme)).await;

    let first = ask_archive(&p, verified("@bob:other.example"), &a).await;
    p.call(CallRequest {
        actor: verified("@alice:acme.example"),
        action: "approval.decide".into(),
        input: json!({"call": first, "decision": "reject", "note": "not now"}),
    })
    .await
    .unwrap();
    let j = store.journal_entries();
    let e = j.iter().find(|e| e.call_id == first).unwrap();
    assert_eq!(e.status, CallStatus::Denied);
    assert!(
        e.reason
            .as_deref()
            .unwrap()
            .contains("rejected by @alice:acme.example: not now")
    );
    assert!(p.resume(&first).await.is_err());
    assert!(!store.node(&a).unwrap().archived);

    let second = ask_archive(&p, verified("@bob:other.example"), &b).await;
    assert!(matches!(p.expire(&second).await, Err(HeldError::NotDue(_))));
    clock.0.store(START + 7 * DAY, Ordering::SeqCst);
    let late = p
        .decide(
            &second,
            Decision::Approve,
            Decider::Person(verified("@alice:acme.example")),
            None,
        )
        .await;
    assert!(matches!(late, Err(HeldError::Expired)), "{late:?}");
    let h = store
        .held_entries()
        .into_iter()
        .find(|h| h.call_id == second)
        .unwrap();
    assert_eq!(h.state, HeldState::Expired);
    let j = store.journal_entries();
    assert_eq!(
        j.iter().find(|e| e.call_id == second).unwrap().status,
        CallStatus::Denied
    );
    assert!(!store.node(&b).unwrap().archived);
    assert!(matches!(
        p.cancel(&second, "flow:test", "x").await,
        Err(HeldError::Closed(HeldState::Expired))
    ));
}

#[tokio::test]
async fn a_holder_runs_at_once_and_a_preview_says_who_is_asked() {
    let (store, p, _clock) = setup();
    let acme = create(&p, "Acme", None).await;
    let c = create(&p, "C", Some(&acme)).await;
    let preview = p
        .preview(CallRequest {
            actor: verified("@bob:other.example"),
            action: "space.archive".into(),
            input: json!({"node": c.as_str()}),
        })
        .await
        .unwrap();
    let g = preview.gate.expect("held");
    assert_eq!(g.decision, "hold");
    assert_eq!(g.approver.as_deref(), Some("manage"));
    assert_eq!(g.approvers, vec!["@alice:acme.example".to_owned()]);
    let out = p
        .call(CallRequest {
            actor: person("@alice:acme.example"),
            action: "space.archive".into(),
            input: json!({"node": c.as_str()}),
        })
        .await
        .unwrap();
    assert!(matches!(out, CallOutcome::Done { .. }));
    assert!(store.held_entries().is_empty());
    // A pending call can be cancelled by its flow; it never runs.
    let d = create(&p, "D", Some(&acme)).await;
    let call = ask_archive(&p, verified("@bob:other.example"), &d).await;
    p.cancel(&call, "flow:test", "the space moved")
        .await
        .unwrap();
    assert!(p.resume(&call).await.is_err());
    assert!(!store.node(&d).unwrap().archived);
}
