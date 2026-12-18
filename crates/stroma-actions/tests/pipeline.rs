// SPDX-License-Identifier: AGPL-3.0-or-later
//! The single write path, on the in-memory store.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_actions::pipeline::BuildError;
use stroma_actions::{
    Authorizer, AuthzDecision, AuthzRequest, CallError, CallOutcome, CallRequest, Catalog, Gate,
    GateDecision, GateRequest, Hold, PermitAll, Pipeline,
};
use stroma_graph::actions::{BUILTIN_ACTIONS, SpaceAction};
use stroma_graph::mem::MemStore;
use stroma_graph::ports::held::Approver;
use stroma_graph::ports::kinds::StaticKinds;
use stroma_graph::ports::store::CallStatus;
use stroma_graph::{Actor, ChangeEvent, NodeKey, UserId};

fn kinds() -> Arc<StaticKinds> {
    Arc::new(StaticKinds::from_yaml(include_str!("../../../kinds/organyzm.yaml")).unwrap())
}

fn alice() -> Actor {
    Actor::person(UserId::parse("@alice:acme.example").unwrap())
}

fn bob() -> Actor {
    Actor::person(UserId::parse("@bob:other.example").unwrap())
}

fn pipeline(store: &MemStore) -> Pipeline {
    Pipeline::builder(
        Catalog::builtin().unwrap(),
        Arc::new(store.clone()),
        kinds(),
    )
    .authorizer(Arc::new(PermitAll))
    .build()
    .unwrap()
}

async fn create(p: &Pipeline, name: &str, kind: &str, parent: Option<&NodeKey>) -> NodeKey {
    let mut input = json!({"name": name, "kind": kind});
    if let Some(k) = parent {
        input["parent"] = json!(k.as_str());
    }
    match p
        .call(CallRequest {
            actor: alice(),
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

#[test]
fn catalog_has_every_builtin_action_with_a_schema() {
    let c = Catalog::builtin().unwrap();
    let names: Vec<String> = c.list().map(|d| d.name.clone()).collect();
    let mut expected = BUILTIN_ACTIONS.to_vec();
    expected.sort_unstable();
    assert_eq!(names, expected);
    for d in c.list() {
        assert!(d.mutates, "{}", d.name);
        assert!(!d.summary.is_empty(), "{}", d.name);
        assert!(!d.targets.is_empty(), "{}", d.name);
    }
    let mv = c.get("space.move").unwrap();
    let roles: Vec<(&str, &str)> = mv
        .targets
        .iter()
        .map(|t| (t.role.as_str(), t.permission.as_str()))
        .collect();
    assert_eq!(
        roles,
        vec![("node", "manage"), ("from", "manage"), ("to", "contribute")]
    );
}

#[test]
fn schemas_and_typed_inputs_agree() {
    let c = Catalog::builtin().unwrap();
    let k = "k3x9a2";
    let id = "dupont~k3x9a2";
    let valid: Vec<(&str, Value)> = vec![
        (
            "space.create",
            json!({"name": "Acme", "kind": "organization"}),
        ),
        (
            "space.create",
            json!({"name": "Dupont", "kind": "project", "parent": id, "slug": "dupont"}),
        ),
        ("space.rename", json!({"node": k, "name": "New"})),
        (
            "space.rename",
            json!({"node": id, "name": "New", "keep_slug": true}),
        ),
        ("space.add_parent", json!({"node": k, "parent": id})),
        ("space.remove_parent", json!({"node": k, "parent": id})),
        ("space.move", json!({"node": k, "to": id})),
        ("space.move", json!({"node": k, "from": k, "to": null})),
        ("space.archive", json!({"node": id})),
        ("space.restore", json!({"node": k})),
        ("space.set_kind", json!({"node": k, "kind": "deliverable"})),
        ("space.hydrate", json!({"node": k})),
    ];
    for (name, input) in &valid {
        assert!(
            c.validate(name, input).is_ok(),
            "{name} {input}: {:?}",
            c.validate(name, input)
        );
        assert!(
            SpaceAction::parse(name, input).unwrap().is_some(),
            "{name} {input}"
        );
    }
    let invalid: Vec<(&str, Value)> = vec![
        ("space.create", json!({"name": "Acme"})),
        ("space.create", json!({"name": "", "kind": "project"})),
        ("space.create", json!({"name": "   ", "kind": "project"})),
        ("space.create", json!({"name": "A", "kind": "Project"})),
        (
            "space.create",
            json!({"name": "A", "kind": "project", "colour": "red"}),
        ),
        (
            "space.create",
            json!({"name": "A", "kind": "project", "parent": "Dupont"}),
        ),
        ("space.rename", json!({"node": "k3x9ai", "name": "New"})),
        ("space.move", json!({"node": k})),
        ("space.move", json!({"node": k, "to": 3})),
        ("space.set_kind", json!({"node": k})),
        ("space.archive", json!({})),
    ];
    for (name, input) in &invalid {
        assert!(c.validate(name, input).is_err(), "{name} {input}");
    }
}

#[tokio::test]
async fn done_calls_change_the_graph_and_are_journaled_with_their_changes() {
    let store = MemStore::new();
    let p = pipeline(&store);
    let acme = create(&p, "Acme", "organization", None).await;
    let clients = create(&p, "Clients", "folder", Some(&acme)).await;
    let dupont = create(&p, "Dupont", "project", Some(&clients)).await;
    assert_eq!(store.nodes().len(), 3);
    let journal = store.journal_entries();
    assert_eq!(journal.len(), 3);
    assert!(
        journal
            .iter()
            .all(|e| e.status == CallStatus::Done && e.output.is_some())
    );
    let changes = store.changes();
    assert_eq!(changes.len(), 3);
    // Every change carries the id of the call that made it.
    for item in &changes {
        let call = item.change.call_id.as_deref().unwrap();
        assert!(journal.iter().any(|e| e.call_id == call));
    }
    assert!(store.closure().is_ancestor(&acme, &dupont));
}

#[tokio::test]
async fn rejected_refused_denied_and_failed_calls_are_journaled_and_change_nothing() {
    #[derive(Debug)]
    struct OnlyAlice;
    #[async_trait]
    impl Authorizer for OnlyAlice {
        async fn authorize(&self, r: &AuthzRequest) -> AuthzDecision {
            if r.actor.user.localpart() == "alice" {
                AuthzDecision::Permit
            } else {
                AuthzDecision::Refuse {
                    reason: format!("{} may not {}", r.actor.user, r.action),
                }
            }
        }
    }
    #[derive(Debug)]
    struct NoArchive;
    #[async_trait]
    impl Gate for NoArchive {
        async fn check(&self, r: &GateRequest) -> GateDecision {
            match r.action.as_str() {
                "space.archive" => GateDecision::Deny {
                    reason: "archive is closed".into(),
                },
                "space.set_kind" => GateDecision::Hold(Hold {
                    reason: "needs an owner's approval".into(),
                    by: Approver::Permission("manage".into()),
                    node: None,
                    expires_at_ms: 0,
                    flow: "test".into(),
                    level: Default::default(),
                }),
                _ => GateDecision::Allow,
            }
        }
    }
    let store = MemStore::new();
    let p = Pipeline::builder(
        Catalog::builtin().unwrap(),
        Arc::new(store.clone()),
        kinds(),
    )
    .authorizer(Arc::new(OnlyAlice))
    .gate(Arc::new(NoArchive))
    .build()
    .unwrap();
    let acme = create(&p, "Acme", "organization", None).await;
    let task = create(&p, "Task", "task", Some(&acme)).await;
    let before = store.changes().len();

    let call = |actor: Actor, action: &str, input: Value| CallRequest {
        actor,
        action: action.into(),
        input,
    };
    let err = |r: Result<CallOutcome, stroma_actions::CallFailure>| r.unwrap_err().error;

    assert!(matches!(
        err(p.call(call(alice(), "space.nope", json!({}))).await),
        CallError::UnknownAction(_)
    ));
    assert!(matches!(
        err(p
            .call(call(alice(), "space.create", json!({"name": "X"})))
            .await),
        CallError::InvalidInput(_)
    ));
    assert!(matches!(
        err(p
            .call(call(alice(), "space.archive", json!({"node": "zzzzzz"})))
            .await),
        CallError::NotFound(_)
    ));
    let refused = err(p
        .call(call(
            bob(),
            "space.rename",
            json!({"node": task.as_str(), "name": "Y"}),
        ))
        .await);
    assert_eq!(
        refused,
        CallError::Refused("@bob:other.example may not space.rename".into())
    );
    assert!(matches!(
        err(p
            .call(call(
                alice(),
                "space.archive",
                json!({"node": task.as_str()})
            ))
            .await),
        CallError::Denied(_)
    ));
    let cycle = err(p
        .call(call(
            alice(),
            "space.move",
            json!({"node": acme.as_str(), "to": task.as_str()}),
        ))
        .await);
    assert!(
        matches!(cycle, CallError::Rule(ref r) if r.code() == "cycle"),
        "{cycle:?}"
    );
    let held = p
        .call(call(
            alice(),
            "space.set_kind",
            json!({"node": task.as_str(), "kind": "project"}),
        ))
        .await
        .unwrap();
    assert!(matches!(held, CallOutcome::Held { .. }));

    assert_eq!(store.changes().len(), before, "nothing changed");
    assert_eq!(store.node(&task).unwrap().kind.as_str(), "task");
    let statuses: Vec<CallStatus> = store.journal_entries().iter().map(|e| e.status).collect();
    for s in [
        CallStatus::Rejected,
        CallStatus::Refused,
        CallStatus::Denied,
        CallStatus::Failed,
        CallStatus::Held,
    ] {
        assert!(statuses.contains(&s), "{s:?} in {statuses:?}");
    }
    let held_entry = store
        .journal_entries()
        .into_iter()
        .find(|e| e.status == CallStatus::Held)
        .unwrap();
    assert_eq!(
        held_entry.input["kind"], "project",
        "a held call keeps its input"
    );
}

#[tokio::test]
async fn preview_is_exact_and_writes_nothing() {
    let store = MemStore::new();
    let p = pipeline(&store);
    let acme = create(&p, "Acme", "organization", None).await;
    let other = create(&p, "Other", "organization", None).await;
    let dupont = create(&p, "Dupont", "project", Some(&acme)).await;
    create(&p, "Task", "task", Some(&dupont)).await;
    let changes = store.changes().len();
    let journal = store.journal_entries().len();

    let preview = p
        .preview(CallRequest {
            actor: alice(),
            action: "space.move".into(),
            input: json!({"node": dupont.as_str(), "to": other.as_str()}),
        })
        .await
        .unwrap();
    match &preview.structure.changes[..] {
        [
            ChangeEvent::NodeMoved {
                gained,
                lost,
                subtree,
                ..
            },
        ] => {
            assert_eq!(gained, &vec![other.clone()]);
            assert_eq!(lost, &vec![acme.clone()]);
            assert_eq!(*subtree, 1);
        }
        other => panic!("{other:?}"),
    }
    assert!(preview.impacts.is_empty());
    assert_eq!(store.changes().len(), changes);
    assert_eq!(store.journal_entries().len(), journal);
    assert_eq!(store.node(&dupont).unwrap().parents, vec![acme]);

    let refused = p
        .preview(CallRequest {
            actor: alice(),
            action: "space.move".into(),
            input: json!({"node": other.as_str(), "to": dupont.as_str()}),
        })
        .await;
    assert!(
        matches!(refused, Err(CallError::Rule(ref r)) if r.code() == "kind_not_allowed"),
        "{refused:?}"
    );
}

#[test]
fn an_authorizer_must_be_chosen() {
    let store = MemStore::new();
    let err = Pipeline::builder(Catalog::builtin().unwrap(), Arc::new(store), kinds())
        .build()
        .unwrap_err();
    assert_eq!(err, BuildError::NoAuthorizer);
}
