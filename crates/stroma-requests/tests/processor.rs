// SPDX-License-Identifier: AGPL-3.0-or-later
//! The request path in memory: rule R3 in front of the single write path,
//! names, idempotence, the device proof in the journal.

use std::sync::Arc;

use serde_json::{Value, json};
use stroma_actions::{Catalog, OpenAccess, PermitAll, Pipeline};
use stroma_graph::mem::MemStore;
use stroma_graph::ports::kinds::StaticKinds;
use stroma_graph::{IdentityTrust, Proof, UserId};
use stroma_matrix::MatrixCtx;
use stroma_matrix::state::MemMatrixState;
use stroma_matrix::testing::FakeMatrix;
use stroma_requests::request::{request_key, response_key};
use stroma_requests::store::RequestStore;
use stroma_requests::{Evidence, IdentityMode, Incoming, Link, MemRequestStore, Processor};

const ROOM: &str = "!cmd:acme.example";

fn alice() -> UserId {
    UserId::parse("@alice:acme.example").unwrap()
}

fn verified() -> Evidence {
    Evidence {
        encrypted: true,
        link: Some(Link::Authentic),
        forwarded: false,
        sender_device: Some("ALICEDEV".into()),
        device_known: true,
        device_signed_by_owner: true,
        device_trusted: true,
        master_key: Some("mk".into()),
        identity_verified: true,
        verification_violation: false,
    }
}

async fn setup() -> (Processor, MemStore, MemRequestStore) {
    let store = MemStore::new();
    let kinds =
        Arc::new(StaticKinds::from_yaml(include_str!("../../../kinds/organyzm.yaml")).unwrap());
    let pipeline = Arc::new(
        Pipeline::builder(
            Catalog::builtin().unwrap(),
            Arc::new(store.clone()),
            kinds.clone(),
        )
        .authorizer(Arc::new(PermitAll))
        .build()
        .unwrap(),
    );
    let ctx = MatrixCtx {
        store: Arc::new(store.clone()),
        matrix: Arc::new(FakeMatrix::new("@stroma:acme.example")),
        kinds,
        state: Arc::new(MemMatrixState::default()),
        access: Arc::new(OpenAccess),
        public_url: None,
        widgets: Arc::new(stroma_actions::NoWidgets),
    };
    let requests = MemRequestStore::default();
    requests.set_room(ROOM, &alice(), true).await.unwrap();
    let p = Processor {
        ctx,
        pipeline,
        store: Arc::new(requests.clone()),
        mode: IdentityMode::Verified,
        agents: Arc::new(stroma_actions::NoAgents),
        forms: Arc::new(stroma_requests::Forms::new()),
        links: stroma_requests::SecretLinks::new(Some("https://stroma.acme.example".into())),
        packages: None,
        names: Arc::new(stroma_actions::NoNames),
    };
    (p, store, requests)
}

fn text(event: &str, body: &str) -> Incoming {
    Incoming {
        room_id: ROOM.into(),
        event_id: event.into(),
        sender: alice(),
        content: json!({ "msgtype": "m.text", "body": body }),
        files: Vec::new(),
    }
}

/// stroma-16: a command without its fields opens a form in a thread; the
/// answer, the recap's poll, then the call. Impulse takes no command.
#[tokio::test]
async fn a_form_asks_in_a_thread_and_the_poll_confirms() {
    let (p, store, requests) = setup().await;
    let out = p
        .handle_all(&text("$cmd", "create organization"), &verified())
        .await;
    let bodies: Vec<String> = out
        .iter()
        .map(|o| o.content["body"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert!(
        bodies.iter().any(|b| b.starts_with("❓ name")),
        "{bodies:?}"
    );
    assert!(
        out.iter()
            .all(|o| o.content["m.relates_to"]["event_id"] == "$cmd"),
        "every message of the form is in the thread of the command"
    );
    let mut answer = text("$a1", "Thread Org");
    answer.content["m.relates_to"] = json!({"rel_type": "m.thread", "event_id": "$cmd"});
    // Unchecked by R3: refused, nothing taken.
    let refused = p.handle_all(&answer, &Evidence::default()).await;
    assert!(
        refused[0].content["body"]
            .as_str()
            .unwrap()
            .contains("refused"),
        "{refused:?}"
    );
    let out = p.handle_all(&answer, &verified()).await;
    let poll = out
        .iter()
        .find(|o| o.event_type == stroma_requests::form::POLL_START)
        .expect("the recap's poll");
    assert!(
        out[0].content["body"]
            .as_str()
            .unwrap()
            .contains("name = Thread Org"),
        "{out:?}"
    );
    let confirm = poll.content[stroma_requests::form::POLL_START]["answers"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let vote = Incoming {
        room_id: ROOM.into(),
        event_id: "$vote".into(),
        sender: alice(),
        content: json!({ stroma_requests::form::POLL_RESPONSE: {"answers": [confirm]},
                         "m.relates_to": {"rel_type": "m.reference", "event_id": "$poll"} }),
        files: Vec::new(),
    };
    let out = p.handle_all(&vote, &verified()).await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].content[response_key()]["status"], "done", "{out:?}");
    assert_eq!(out[0].content["m.relates_to"]["event_id"], "$cmd");
    assert!(store.nodes().iter().any(|n| n.name == "Thread Org"));
    // Impulse: a command is not run there.
    requests
        .set_impulse("!impulse:acme.example", &alice())
        .await
        .unwrap();
    let mut cmd = text("$i", "create organization Nope");
    cmd.room_id = "!impulse:acme.example".into();
    let out = p.handle_all(&cmd, &verified()).await;
    assert!(
        out[0].content["body"].as_str().unwrap().contains("Impulse"),
        "{out:?}"
    );
    assert!(!store.nodes().iter().any(|n| n.name == "Nope"));
}

fn response(a: &stroma_requests::Answer) -> Value {
    a.content()[response_key()].clone()
}

#[tokio::test]
async fn a_verified_request_runs_as_a_device_checked_actor() {
    let (p, store, _) = setup().await;
    let a = p
        .handle(&text("$1", "create organization Acme"), &verified())
        .await
        .unwrap();
    assert_eq!(response(&a)["status"], "done", "{a:?}");
    // A space named where a node is expected; the "!" is optional.
    let a = p
        .handle(
            &text("$2", r#"!create project Homepage under "acme""#),
            &verified(),
        )
        .await
        .unwrap();
    assert_eq!(response(&a)["status"], "done", "{a:?}");
    let names: Vec<String> = store.nodes().iter().map(|n| n.name.clone()).collect();
    assert!(names.contains(&"Homepage".to_owned()));
    let done: Vec<_> = store
        .journal_entries()
        .into_iter()
        .filter(|e| e.action == "space.create")
        .collect();
    assert_eq!(done.len(), 2);
    for e in done {
        assert_eq!(
            e.actor.proof,
            Proof::Device {
                device: "ALICEDEV".into(),
                identity: IdentityTrust::Verified
            }
        );
    }
}

#[tokio::test]
async fn refused_by_r3_never_reaches_the_write_path() {
    let (p, store, requests) = setup().await;
    for (event, f) in [
        (
            "$u",
            (|e: &mut Evidence| {
                e.identity_verified = false;
                e.device_trusted = false;
            }) as fn(&mut Evidence),
        ),
        ("$s", |e: &mut Evidence| {
            e.device_signed_by_owner = false;
            e.device_trusted = false;
        }),
        ("$i", |e: &mut Evidence| e.link = Some(Link::InsecureSource)),
        ("$c", |e: &mut Evidence| {
            e.verification_violation = true;
            e.identity_verified = false;
        }),
        ("$p", |e: &mut Evidence| e.encrypted = false),
    ] {
        let mut ev = verified();
        f(&mut ev);
        let a = p
            .handle(&text(event, "create organization Nope"), &ev)
            .await
            .unwrap();
        assert_eq!(response(&a)["status"], "refused", "{event}: {a:?}");
        assert!(a.reply.body.contains("refused"));
    }
    assert!(store.nodes().is_empty());
    assert!(store.journal_entries().is_empty());
    let codes: Vec<String> = requests
        .log()
        .into_iter()
        .filter_map(|(_, f)| f.and_then(|f| f.code))
        .collect();
    for c in [
        "identity_unverified",
        "device_unsigned",
        "key_imported",
        "identity_changed",
        "not_encrypted",
    ] {
        assert!(codes.contains(&c.to_owned()), "{c} in {codes:?}");
    }
}

#[tokio::test]
async fn the_same_request_id_runs_once() {
    let (p, store, _) = setup().await;
    let msg = |event: &str| {
        let mut content = json!({ "msgtype": "m.text", "body": "space.create Acme" });
        content[request_key()] = json!({ "id": "r-1", "action": "space.create",
                                          "input": { "name": "Acme", "kind": "organization" } });
        Incoming {
            room_id: ROOM.into(),
            event_id: event.into(),
            sender: alice(),
            content,
            files: Vec::new(),
        }
    };
    let first = p.handle(&msg("$a"), &verified()).await.unwrap();
    let again = p.handle(&msg("$b"), &verified()).await.unwrap();
    assert_eq!(response(&first)["status"], "done");
    assert_eq!(response(&again)["replay"], true);
    assert_eq!(response(&again)["call_id"], response(&first)["call_id"]);
    assert_eq!(store.nodes().len(), 1);
    // The same event delivered twice (a replayed sync) is one request too.
    let t1 = p
        .handle(&text("$t", "create organization Beta"), &verified())
        .await
        .unwrap();
    let t2 = p
        .handle(&text("$t", "create organization Beta"), &verified())
        .await
        .unwrap();
    assert_eq!(response(&t1)["status"], "done");
    assert_eq!(response(&t2)["replay"], true);
    assert_eq!(store.nodes().len(), 2);
}

#[tokio::test]
async fn only_the_owner_of_a_command_room_is_heard() {
    let (p, store, _) = setup().await;
    let mut m = text("$x", "create organization Acme");
    m.sender = UserId::parse("@mallory:evil.example").unwrap();
    assert!(p.handle(&m, &verified()).await.is_none());
    let mut m = text("$y", "create organization Acme");
    m.room_id = "!other:acme.example".into();
    assert!(p.handle(&m, &verified()).await.is_none());
    assert!(p.handle(&text("$z", "   "), &verified()).await.is_none());
    assert!(store.nodes().is_empty());
}

#[tokio::test]
async fn unknown_names_are_explained() {
    let (p, _, _) = setup().await;
    let a = p
        .handle(
            &text("$n", r#"create project X under "Nowhere""#),
            &verified(),
        )
        .await
        .unwrap();
    assert_eq!(response(&a)["code"], "names");
    assert!(a.reply.body.contains("no space named"), "{a:?}");
}
