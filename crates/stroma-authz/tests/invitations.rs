// SPDX-License-Identifier: AGPL-3.0-or-later
//! Invitations by e-mail and spaces never shared (oz-stroma-02b), over memory.

mod common;

use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use common::{Stores, create, user};
use serde_json::{Value, json};
use stroma_actions::{CallOutcome, CallRequest, Catalog, ExecutorRef, Pipeline};
use stroma_authz::executor::{AuthzExecutor, EXECUTOR};
use stroma_authz::invitations::{
    self, InvitationsExecutor, InviteSettings, Mailer, MemInvitations,
};
use stroma_authz::{Authz, Model};
use stroma_graph::ports::kinds::StaticKinds;
use stroma_graph::{Actor, KindSet, Node};

const ALICE: &str = "@alice:acme.example";
const BOB: &str = "@bob:other.example";
const DAN: &str = "@dan:acme.example";

#[derive(Debug, Default)]
struct FakeMailer(Mutex<Vec<(String, String)>>);

#[async_trait]
impl Mailer for FakeMailer {
    async fn send(
        &self,
        _inviter: &Actor,
        _node: &Node,
        to: &str,
        _subject: &str,
        text: &str,
    ) -> Result<Value, String> {
        self.0
            .lock()
            .unwrap()
            .push((to.to_owned(), text.to_owned()));
        Ok(json!({ "status": "done" }))
    }
}

impl FakeMailer {
    fn token_to(&self, to: &str) -> String {
        let sent = self.0.lock().unwrap();
        let (_, text) = sent.iter().rev().find(|(t, _)| t == to).expect("a mail");
        let at = text.find("/invite/").unwrap() + "/invite/".len();
        text[at..].split_whitespace().next().unwrap().to_owned()
    }
}

fn kinds(shared: bool) -> KindSet {
    KindSet::from_yaml(&format!(
        "name: any\nversion: 1\nkinds:\n  n: {{room: space, hydrate: on_demand, root: true, children: [\"*\"], share: {shared}}}\n"
    ))
    .unwrap()
}

fn setup(s: &Stores, shared: bool) -> (Arc<Authz>, Pipeline, Arc<FakeMailer>) {
    let a = Arc::new(
        Authz::new(
            Model::default_model(),
            s.graph.clone(),
            s.feed.clone(),
            s.authz.clone(),
            None,
            None,
        )
        .with_kinds(Arc::new(StaticKinds::new(kinds(shared)))),
    );
    let mailer = Arc::new(FakeMailer::default());
    let slot: Arc<OnceLock<Arc<dyn Mailer>>> = Arc::new(OnceLock::new());
    let _ = slot.set(mailer.clone());
    let mut catalog = Catalog::builtin().unwrap();
    stroma_authz::executor::register(&mut catalog).unwrap();
    invitations::register(&mut catalog).unwrap();
    let p = Pipeline::builder(
        catalog,
        s.graph.clone(),
        Arc::new(StaticKinds::new(common::kinds())),
    )
    .authorizer(a.clone())
    .executor(
        ExecutorRef(EXECUTOR.into()),
        Arc::new(AuthzExecutor::new(a.clone())),
    )
    .executor(
        ExecutorRef(invitations::EXECUTOR.into()),
        Arc::new(InvitationsExecutor::new(
            a.clone(),
            Arc::new(MemInvitations::default()),
            Some(InviteSettings {
                link: "https://app.example/invite/{token}".into(),
                ttl_ms: 86_400_000,
            }),
            slot,
        )),
    )
    .build()
    .unwrap();
    (a, p, mailer)
}

async fn call_as(p: &Pipeline, actor: Actor, action: &str, input: Value) -> Result<Value, String> {
    match p
        .call(CallRequest {
            actor,
            action: action.into(),
            input,
        })
        .await
    {
        Ok(CallOutcome::Done { output, .. }) => Ok(output),
        Ok(other) => Err(format!("{other:?}")),
        Err(f) => Err(f.to_string()),
    }
}

async fn call(p: &Pipeline, who: &str, action: &str, input: Value) -> Result<Value, String> {
    call_as(p, Actor::person(user(who)), action, input).await
}

#[tokio::test]
async fn an_invitation_by_email_from_invite_to_accept() {
    let mut s = common::mem();
    let (a, p, mail) = setup(&s, true);
    let acme = create(&mut s, ALICE, "Acme", None).await;
    a.catch_up_owners().await.unwrap();
    let node = acme.as_str();

    let out = call(
        &p,
        ALICE,
        "member.invite",
        json!({"node": node, "email": "Dan@Acme.example", "role": "member"}),
    )
    .await
    .unwrap();
    assert_eq!(out["state"], "pending");
    assert_eq!(out["email"], "d***@acme.example");
    assert_eq!(out["delivery"]["sent"], true);
    let first = mail.token_to("dan@acme.example");
    // The same address again: a new link, the former one stops working.
    let again = call(
        &p,
        ALICE,
        "member.invite",
        json!({"node": node, "email": "dan@acme.example", "role": "member"}),
    )
    .await
    .unwrap();
    assert_eq!(again["again"], true);
    assert_eq!(again["invitation"], out["invitation"]);
    let token = mail.token_to("dan@acme.example");
    assert_ne!(first, token);
    // Nobody invites without grant, nor to a role they do not hold.
    let e = call(
        &p,
        BOB,
        "member.invite",
        json!({"node": node, "email": "x@y.example", "role": "guest"}),
    )
    .await
    .unwrap_err();
    assert!(e.contains("refused"), "{e}");

    let bad = call(
        &p,
        DAN,
        "member.accept",
        json!({"token": first, "email": "dan@acme.example"}),
    )
    .await
    .unwrap_err();
    assert!(bad.contains("newer one"), "{bad}");
    let other = call(
        &p,
        DAN,
        "member.accept",
        json!({"token": token, "email": "carla@acme.example"}),
    )
    .await
    .unwrap_err();
    assert!(other.contains("another address"), "{other}");
    let agent = call_as(
        &p,
        Actor::agent(user("@eve:acme.example")),
        "member.accept",
        json!({"token": token, "email": "dan@acme.example"}),
    )
    .await
    .unwrap_err();
    assert!(agent.contains("agent"), "{agent}");
    let done = call(
        &p,
        DAN,
        "member.accept",
        json!({"token": token, "email": "DAN@acme.example"}),
    )
    .await
    .unwrap();
    assert_eq!(done["state"], "accepted");
    assert_eq!(done["changed"], true);
    assert_eq!(
        a.engine
            .role_of(&user(DAN), &acme)
            .await
            .unwrap()
            .as_deref(),
        Some("member")
    );
    let twice = call(
        &p,
        DAN,
        "member.accept",
        json!({"token": token, "email": "dan@acme.example"}),
    )
    .await
    .unwrap_err();
    assert!(twice.contains("accepted already"), "{twice}");

    // Withdrawn: its link stops working.
    let c = call(
        &p,
        ALICE,
        "member.invite",
        json!({"node": node, "email": "carla@acme.example", "role": "guest"}),
    )
    .await
    .unwrap();
    let ct = mail.token_to("carla@acme.example");
    call(
        &p,
        ALICE,
        "member.invite_revoke",
        json!({"node": node, "invitation": c["invitation"]}),
    )
    .await
    .unwrap();
    let gone = call(
        &p,
        DAN,
        "member.accept",
        json!({"token": ct, "email": "carla@acme.example"}),
    )
    .await
    .unwrap_err();
    assert!(gone.contains("withdrawn"), "{gone}");
}

#[tokio::test]
async fn a_space_never_shared() {
    let mut s = common::mem();
    let (a, p, _) = setup(&s, false);
    let mine = create(&mut s, ALICE, "Mine", None).await;
    let below = create(&mut s, ALICE, "Notes", Some(&mine)).await;
    a.catch_up_owners().await.unwrap();
    for (action, input) in [
        (
            "role.grant",
            json!({"node": mine.as_str(), "user": BOB, "role": "guest"}),
        ),
        (
            "role.grant",
            json!({"node": below.as_str(), "user": BOB, "role": "guest"}),
        ),
        (
            "space.set_visibility",
            json!({"node": mine.as_str(), "visibility": "internal"}),
        ),
        (
            "member.invite",
            json!({"node": mine.as_str(), "email": "bob@other.example", "role": "guest"}),
        ),
    ] {
        let e = call(&p, ALICE, action, input).await.unwrap_err();
        assert!(e.contains("share: false"), "{action}: {e}");
    }
    // Private it stays: setting it private again is allowed.
    call(
        &p,
        ALICE,
        "space.set_visibility",
        json!({"node": mine.as_str(), "visibility": "private"}),
    )
    .await
    .unwrap();
}
