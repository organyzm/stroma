// SPDX-License-Identifier: AGPL-3.0-or-later
//! stroma-authz end to end: the model tests (`models/default.tests.yaml`)
//! over memory, over Postgres (CI) and in OpenFGA (CI); the write path with
//! the invariants; tuples, rebuild and comparison; rooms from roles.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use common::{Stores, act, act_in, create, user};
use serde::Deserialize;
use serde_json::{Value, json};
use stroma_actions::{
    Authorizer, AuthzDecision, AuthzRequest, AuthzTarget, CallOutcome, CallRequest, Catalog,
    ExecutorRef, Pipeline,
};
use stroma_authz::executor::{AuthzExecutor, EXECUTOR};
use stroma_authz::rooms::Rooms;
use stroma_authz::tuple::{node_object, user_object};
use stroma_authz::{Authz, Model, Visibility, Write, WriteCtx};
use stroma_graph::ports::kinds::StaticKinds;
use stroma_graph::{Actor, NodeKey, RoomId, RoomOrigin};
use stroma_matrix::MatrixApi;
use stroma_matrix::testing::FakeMatrix;

#[derive(Debug, Deserialize)]
struct RoleLine {
    node: String,
    user: String,
    role: String,
}

#[derive(Debug, Deserialize)]
struct Check {
    user: String,
    permission: String,
    node: String,
    allowed: bool,
}

#[derive(Debug, Deserialize)]
struct ModelTests {
    model: String,
    /// The model itself, when it is not `stroma/default`.
    #[serde(default)]
    model_yaml: Option<String>,
    tree: BTreeMap<String, Option<String>>,
    #[serde(default)]
    second_parents: BTreeMap<String, String>,
    roles: Vec<RoleLine>,
    #[serde(default)]
    visibility: BTreeMap<String, Visibility>,
    checks: Vec<Check>,
    /// The kind of each node, when the model has its kinds (`kinds:` of `model_yaml`).
    #[serde(default)]
    kinds: BTreeMap<String, String>,
    /// Then: people removed (`member.remove`, through the write path) and what holds after.
    #[serde(default)]
    then: Option<Then>,
}

#[derive(Debug, Deserialize)]
struct Removal {
    node: String,
    user: String,
    by: String,
}

#[derive(Debug, Deserialize)]
struct Then {
    remove: Vec<Removal>,
    checks: Vec<Check>,
}

const TESTS: &str = include_str!("../../../models/default.tests.yaml");
/// A model whose member and guest hold on their node only (`scope: here`).
const SCOPED_TESTS: &str = include_str!("../../../models/scoped.tests.yaml");
/// Barriers (`inherit: false`, stroma-19): a person's own space and private spaces under an organisation.
const BARRIER_TESTS: &str = include_str!("../../../models/barrier.tests.yaml");

/// Builds the tree of the test file; returns the keys by name.
/// Creates a node of the test tree, of its kind (`kinds:`, else `n`).
async fn create_node(
    s: &mut Stores,
    t: &ModelTests,
    kinds: &stroma_graph::KindSet,
    name: &str,
    parent: Option<&NodeKey>,
) -> NodeKey {
    let kind = t.kinds.get(name).cloned().unwrap_or_else(|| "n".to_owned());
    assert!(
        kinds
            .get(&stroma_graph::KindName::parse(&kind).unwrap())
            .is_some(),
        "no kind {kind} for {name} (kinds:)"
    );
    let mut input = json!({ "name": name, "kind": kind });
    if let Some(p) = parent {
        input["parent"] = json!(p.to_string());
    }
    act_in(s, kinds, "@builder:acme.example", "space.create", input).await
}

async fn build(
    s: &mut Stores,
    t: &ModelTests,
    kinds: &stroma_graph::KindSet,
) -> BTreeMap<String, NodeKey> {
    let mut keys: BTreeMap<String, NodeKey> = BTreeMap::new();
    let mut left: Vec<(&String, &Option<String>)> = t.tree.iter().collect();
    while !left.is_empty() {
        let before = left.len();
        let mut next = Vec::new();
        for (name, parent) in left {
            match parent {
                None => {
                    let k = create_node(s, t, kinds, name, None).await;
                    keys.insert(name.clone(), k);
                }
                Some(p) => match keys.get(p).cloned() {
                    Some(pk) => {
                        let k = create_node(s, t, kinds, name, Some(&pk)).await;
                        keys.insert(name.clone(), k);
                    }
                    None => next.push((name, parent)),
                },
            }
        }
        assert!(next.len() < before, "tree with unknown parents");
        left = next;
    }
    for (child, parent) in &t.second_parents {
        act_in(
            s,
            kinds,
            "@builder:acme.example",
            "space.add_parent",
            json!({ "node": keys[child].to_string(), "parent": keys[parent].to_string() }),
        )
        .await;
    }
    for r in &t.roles {
        s.authz
            .write(
                &Write::Grant {
                    node: keys[&r.node].clone(),
                    user: user(&r.user),
                    role: r.role.clone(),
                },
                &WriteCtx::default(),
            )
            .await
            .unwrap();
    }
    for (n, v) in &t.visibility {
        s.authz
            .write(
                &Write::SetVisibility {
                    node: keys[n].clone(),
                    visibility: *v,
                },
                &WriteCtx::default(),
            )
            .await
            .unwrap();
    }
    keys
}

fn authz(
    s: &Stores,
    fga: Option<stroma_authz::Fga>,
    matrix: Option<Arc<dyn MatrixApi>>,
) -> Arc<Authz> {
    authz_with(s, Model::default_model(), fga, matrix)
}

fn authz_with(
    s: &Stores,
    model: Model,
    fga: Option<stroma_authz::Fga>,
    matrix: Option<Arc<dyn MatrixApi>>,
) -> Arc<Authz> {
    Arc::new(Authz::new(
        model,
        s.graph.clone(),
        s.feed.clone(),
        s.authz.clone(),
        fga,
        matrix,
    ))
}

/// The model tests over the facts of `s` (and OpenFGA when given).
async fn model_tests(s: Stores, fga: Option<stroma_authz::Fga>) {
    model_tests_of(s, fga, TESTS).await;
}

async fn model_tests_of(mut s: Stores, fga: Option<stroma_authz::Fga>, text: &str) {
    let t: ModelTests = serde_yaml_ng::from_str(text).unwrap();
    let model = match &t.model_yaml {
        Some(y) => Model::from_yaml(y).unwrap(),
        None => Model::default_model(),
    };
    assert_eq!(t.model, model.name);
    let kinds = model.kinds.clone().unwrap_or_else(common::kinds);
    let keys = build(&mut s, &t, &kinds).await;
    let a = authz_with(&s, model, fga.clone(), None);
    a.start().await.unwrap();
    checks(&a, fga.as_ref(), &keys, &t.checks).await;
    if let Some(then) = &t.then {
        // Through the write path, as the people would.
        let p = pipeline_in(&a, &s, kinds.clone());
        for r in &then.remove {
            let out = call(
                &p,
                &r.by,
                "member.remove",
                json!({ "node": keys[&r.node].to_string(), "user": r.user }),
            )
            .await
            .unwrap_or_else(|e| panic!("member.remove {r:?}: {e}"));
            assert_eq!(out["changed"], true, "{out}");
        }
        checks(&a, fga.as_ref(), &keys, &then.checks).await;
    }
    let Some(fga) = fga else {
        return;
    };
    // Rebuild and comparison: nothing differs.
    let r = a.compare(false).await.unwrap();
    assert_eq!(r.differences(), 0, "{r:?}");
    assert!(r.expected > 0);
    if !keys.contains_key("dupont") || !keys.contains_key("ops") {
        return;
    }
    // A move written by difference, then compared again.
    act(
        &mut s,
        "@builder:acme.example",
        "space.move",
        json!({ "node": keys["dupont"].to_string(), "to": keys["ops"].to_string() }),
    )
    .await;
    while a.tuples_once(500).await.unwrap() > 0 {}
    let r = a.compare(false).await.unwrap();
    assert_eq!(r.differences(), 0, "{r:?}");
    assert!(
        !a.allowed(&user("@bob:acme.example"), "contribute", &keys["maquettes"])
            .await
            .unwrap()
    );
    assert!(
        a.allowed(&user("@bob:acme.example"), "view", &keys["maquettes"])
            .await
            .unwrap(),
        "ops is internal"
    );
    // A tuple removed by hand is found and put back.
    fga.write(
        &[],
        &[stroma_authz::tuple::Tuple::new(
            node_object(&keys["maquettes"]),
            "ancestor",
            node_object(&keys["acme"]),
        )],
        |_, _| async { Ok(()) },
    )
    .await
    .unwrap();
    let r = a.compare(true).await.unwrap();
    assert_eq!(r.missing, 1, "{r:?}");
    assert_eq!(a.compare(false).await.unwrap().differences(), 0);
}

#[tokio::test]
async fn model_tests_in_memory() {
    model_tests(common::mem(), None).await;
}

#[tokio::test]
async fn model_tests_on_postgres_and_openfga() {
    let Some(s) = common::pg().await else {
        return;
    };
    model_tests(s, common::fga().await).await;
}

#[tokio::test]
async fn model_tests_in_memory_and_openfga() {
    let Some(fga) = common::fga().await else {
        return;
    };
    model_tests(common::mem(), Some(fga)).await;
}

#[tokio::test]
async fn scoped_model_tests_in_memory() {
    model_tests_of(common::mem(), None, SCOPED_TESTS).await;
}

#[tokio::test]
async fn barrier_model_tests_in_memory() {
    model_tests_of(common::mem(), None, BARRIER_TESTS).await;
}

#[tokio::test]
async fn barrier_model_tests_on_postgres_and_openfga() {
    let Some(s) = common::pg().await else {
        return;
    };
    model_tests_of(s, common::fga().await, BARRIER_TESTS).await;
}

#[tokio::test]
async fn scoped_model_tests_on_postgres_and_openfga() {
    let Some(s) = common::pg().await else {
        return;
    };
    model_tests_of(s, common::fga().await, SCOPED_TESTS).await;
}

/// The checks of a test file: over Postgres facts, then (with OpenFGA) in OpenFGA once the tuples are written.
async fn checks(
    a: &Authz,
    fga: Option<&stroma_authz::Fga>,
    keys: &BTreeMap<String, NodeKey>,
    checks: &[Check],
) {
    for c in checks {
        let ex = a
            .engine
            .explain(&user(&c.user), &c.permission, &keys[&c.node])
            .await
            .unwrap();
        assert_eq!(
            ex.allowed, c.allowed,
            "postgres facts: {c:?}: {}",
            ex.reason
        );
    }
    let Some(fga) = fga else {
        return;
    };
    while a.tuples_once(500).await.unwrap() > 0 {}
    assert!(!a.lagging().await.unwrap());
    for c in checks {
        let got = fga
            .check(
                &user_object(&user(&c.user)),
                &c.permission,
                &node_object(&keys[&c.node]),
            )
            .await
            .unwrap();
        assert_eq!(got, c.allowed, "openfga: {c:?}");
        assert_eq!(
            a.allowed(&user(&c.user), &c.permission, &keys[&c.node])
                .await
                .unwrap(),
            c.allowed
        );
    }
}

fn pipeline(a: &Arc<Authz>, s: &Stores) -> Pipeline {
    pipeline_in(a, s, common::kinds())
}

fn pipeline_in(a: &Arc<Authz>, s: &Stores, kinds: stroma_graph::KindSet) -> Pipeline {
    let catalog = Catalog::builtin().unwrap();
    stroma_authz::executor::register(&catalog).unwrap();
    Pipeline::builder(catalog, s.graph.clone(), Arc::new(StaticKinds::new(kinds)))
        .authorizer(a.clone())
        .executor(
            ExecutorRef(EXECUTOR.into()),
            Arc::new(AuthzExecutor::new(a.clone())),
        )
        .impacts(a.clone())
        .build()
        .unwrap()
}

async fn call(p: &Pipeline, who: &str, action: &str, input: Value) -> Result<Value, String> {
    match p
        .call(CallRequest {
            actor: Actor::person(user(who)),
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

const ALICE: &str = "@alice:acme.example";
const BOB: &str = "@bob:acme.example";
const CARLA: &str = "@carla:acme.example";
const DAN: &str = "@dan:acme.example";

async fn write_path_and_invariants(s: Stores) {
    // Members may give roles in this model (stroma/default keeps it to owners):
    // the invariant "only a role one holds" is what stops them.
    let model = Model::from_yaml(
        "name: test/members-grant\nextends: stroma/default\npermissions:\n  grant: [member]\n",
    )
    .unwrap();
    let a = authz_with(&s, model, None, None);
    let p = pipeline(&a, &s);
    let id = |v: Value| v["node"].as_str().unwrap().to_owned();
    // Alice creates a root: she owns it.
    let acme = id(call(
        &p,
        ALICE,
        "space.create",
        json!({"name": "Acme", "kind": "n"}),
    )
    .await
    .unwrap());
    let web = id(call(
        &p,
        ALICE,
        "space.create",
        json!({"name": "Web", "kind": "n", "parent": acme}),
    )
    .await
    .unwrap());
    let clients = id(call(
        &p,
        ALICE,
        "space.create",
        json!({"name": "Clients", "kind": "n", "parent": web}),
    )
    .await
    .unwrap());
    let dupont = id(call(
        &p,
        ALICE,
        "space.create",
        json!({"name": "Dupont", "kind": "n", "parent": clients}),
    )
    .await
    .unwrap());
    // Bob member of the team, Carla guest.
    call(
        &p,
        ALICE,
        "role.grant",
        json!({"node": web, "user": BOB, "role": "member"}),
    )
    .await
    .unwrap();
    call(
        &p,
        ALICE,
        "role.grant",
        json!({"node": web, "user": CARLA, "role": "guest"}),
    )
    .await
    .unwrap();
    // Bob contributes three levels below Web; Carla is refused, with the reason.
    call(
        &p,
        BOB,
        "space.create",
        json!({"name": "Maquettes", "kind": "n", "parent": dupont}),
    )
    .await
    .unwrap();
    let e = call(
        &p,
        CARLA,
        "space.create",
        json!({"name": "X", "kind": "n", "parent": dupont}),
    )
    .await
    .unwrap_err();
    assert!(
        e.contains("guest on Web") && e.contains("needs member or owner"),
        "{e}"
    );
    let e = call(
        &p,
        DAN,
        "space.create",
        json!({"name": "X", "kind": "n", "parent": dupont}),
    )
    .await
    .unwrap_err();
    assert!(e.contains("no role"), "{e}");
    // Nobody grants a role they do not hold.
    let e = call(
        &p,
        BOB,
        "role.grant",
        json!({"node": clients, "user": DAN, "role": "owner"}),
    )
    .await
    .unwrap_err();
    assert!(e.contains("nobody grants a role they do not hold"), "{e}");
    call(
        &p,
        BOB,
        "role.grant",
        json!({"node": clients, "user": DAN, "role": "guest"}),
    )
    .await
    .unwrap();
    let e = call(
        &p,
        CARLA,
        "role.grant",
        json!({"node": clients, "user": DAN, "role": "guest"}),
    )
    .await
    .unwrap_err();
    assert!(e.contains("refused"), "{e}");
    // Anyone leaves their own role; Bob may not remove Carla's (manage).
    call(
        &p,
        DAN,
        "role.revoke",
        json!({"node": clients, "user": DAN}),
    )
    .await
    .unwrap();
    let e = call(&p, BOB, "role.revoke", json!({"node": web, "user": CARLA}))
        .await
        .unwrap_err();
    assert!(e.contains("refused"), "{e}");
    // The only owner of a root cannot be removed, not even by herself.
    let e = call(
        &p,
        ALICE,
        "role.revoke",
        json!({"node": acme, "user": ALICE}),
    )
    .await
    .unwrap_err();
    assert!(e.contains("last owner"), "{e}");
    let e = call(
        &p,
        ALICE,
        "role.grant",
        json!({"node": acme, "user": ALICE, "role": "member"}),
    )
    .await
    .unwrap_err();
    assert!(e.contains("last owner"), "{e}");
    call(
        &p,
        ALICE,
        "role.grant",
        json!({"node": acme, "user": CARLA, "role": "owner"}),
    )
    .await
    .unwrap();
    call(
        &p,
        ALICE,
        "role.revoke",
        json!({"node": acme, "user": ALICE}),
    )
    .await
    .unwrap();
    // An agent never approves.
    let d = a
        .authorize(&AuthzRequest {
            actor: Actor::agent(user("@eve:acme.example")),
            action: "flow.approve".into(),
            targets: vec![AuthzTarget {
                role: "node".into(),
                permission: "approve".into(),
                node: Some(NodeKey::parse(acme.rsplit('~').next().unwrap()).unwrap()),
                kind: None,
            }],
            input: json!({}),
        })
        .await;
    assert!(
        matches!(d, AuthzDecision::Refuse { ref reason } if reason.contains("agent never approves")),
        "{d:?}"
    );
    // A moved node at the top level gets its mover as owner.
    call(
        &p,
        CARLA,
        "space.move",
        json!({"node": clients, "to": null}),
    )
    .await
    .unwrap();
    let ck = NodeKey::parse(clients.rsplit('~').next().unwrap()).unwrap();
    a.catch_up_owners().await.unwrap();
    assert!(
        a.engine
            .explain(&user(CARLA), "manage", &ck)
            .await
            .unwrap()
            .allowed
    );
    // Preview of a move under Web: Bob gains the role he has there.
    let pv = p
        .preview(CallRequest {
            actor: Actor::person(user(CARLA)),
            action: "space.move".into(),
            input: json!({"node": dupont, "to": web}),
        })
        .await
        .unwrap();
    let kinds: BTreeSet<String> = pv.impacts.iter().map(|i| i.kind.clone()).collect();
    assert!(kinds.contains("access.gained"), "{:?}", pv.impacts);
    assert!(
        pv.impacts
            .iter()
            .any(|i| i.subjects.contains(&BOB.to_owned())),
        "{:?}",
        pv.impacts
    );
    // Visibility: internal opens Web to the members of Acme.
    call(
        &p,
        CARLA,
        "space.set_visibility",
        json!({"node": acme, "visibility": "internal"}),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn the_write_path_holds_the_invariants_in_memory() {
    write_path_and_invariants(common::mem()).await;
}

#[tokio::test]
async fn the_write_path_holds_the_invariants_on_postgres() {
    if let Some(s) = common::pg().await {
        write_path_and_invariants(s).await;
    }
}

async fn room_for(s: &Stores, m: &FakeMatrix, key: &NodeKey) -> RoomId {
    let room = m
        .create_room(
            &json!({"room_version": "12", "creation_content": {"type": "m.space"},
            "power_level_content_override": {"users": {}}}),
        )
        .await
        .unwrap();
    let mut tx = s.graph.begin().await.unwrap();
    stroma_graph::actions::attach_room(tx.as_mut(), key, room.clone(), RoomOrigin::Created, 0)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    room
}

#[tokio::test]
async fn rooms_follow_roles_for_the_people_concerned_only() {
    let mut s = common::mem();
    let fake = FakeMatrix::new("@stroma:acme.example");
    let matrix: Arc<dyn MatrixApi> = Arc::new(fake.clone());
    let a = authz(&s, None, Some(matrix.clone()));
    let rooms = Rooms::new(a.clone(), matrix);
    rooms.run_once(100).await.unwrap();
    let acme = create(&mut s, ALICE, "Acme", None).await;
    let web = create(&mut s, ALICE, "Web", Some(&acme)).await;
    let dupont = create(&mut s, ALICE, "Dupont", Some(&web)).await;
    let ops = create(&mut s, ALICE, "Ops", Some(&acme)).await;
    let web_room = room_for(&s, &fake, &web).await;
    let dupont_room = room_for(&s, &fake, &dupont).await;
    let ops_room = room_for(&s, &fake, &ops).await;
    a.catch_up_owners().await.unwrap();
    // Bob receives member on Web: invited in the rooms below, not elsewhere.
    s.authz
        .write(
            &Write::Grant {
                node: web.clone(),
                user: user(BOB),
                role: "member".into(),
            },
            &WriteCtx::default(),
        )
        .await
        .unwrap();
    rooms.run_once(100).await.unwrap();
    assert_eq!(
        fake.membership(web_room.as_str(), BOB).as_deref(),
        Some("invite")
    );
    assert_eq!(
        fake.membership(dupont_room.as_str(), BOB).as_deref(),
        Some("invite")
    );
    assert_eq!(fake.membership(ops_room.as_str(), BOB), None);
    // Alice made Acme: its owner, invited everywhere below.
    assert_eq!(
        fake.membership(ops_room.as_str(), ALICE).as_deref(),
        Some("invite")
    );
    fake.set_membership(dupont_room.as_str(), BOB, "join");
    // Dupont moves under Ops, where Bob has no role: removed, same room.
    act(
        &mut s,
        ALICE,
        "space.move",
        json!({"node": dupont.to_string(), "to": ops.to_string()}),
    )
    .await;
    rooms.run_once(100).await.unwrap();
    assert_eq!(
        fake.membership(dupont_room.as_str(), BOB).as_deref(),
        Some("leave")
    );
    let mut tx = s.graph.begin().await.unwrap();
    assert_eq!(
        tx.node(&dupont).await.unwrap().unwrap().hydration.room_id(),
        Some(&dupont_room)
    );
    tx.rollback().await.unwrap();
    // Role removed: removed from the rooms; Dan, never given a role, never invited.
    s.authz
        .write(
            &Write::Revoke {
                node: web.clone(),
                user: user(BOB),
            },
            &WriteCtx::default(),
        )
        .await
        .unwrap();
    rooms.run_once(100).await.unwrap();
    assert_eq!(
        fake.membership(web_room.as_str(), BOB).as_deref(),
        Some("leave")
    );
    for r in [&web_room, &dupont_room, &ops_room] {
        assert_eq!(fake.membership(r.as_str(), DAN), None);
    }
    // An owner moderates (level 50); a member does not.
    s.authz
        .write(
            &Write::Grant {
                node: ops.clone(),
                user: user(CARLA),
                role: "owner".into(),
            },
            &WriteCtx::default(),
        )
        .await
        .unwrap();
    rooms.run_once(100).await.unwrap();
    let pl = fake
        .state_of(ops_room.as_str(), "m.room.power_levels", "")
        .unwrap();
    assert_eq!(pl["users"][CARLA], 50, "{pl}");
    assert_eq!(
        fake.membership(ops_room.as_str(), CARLA).as_deref(),
        Some("invite")
    );
}

#[tokio::test]
async fn federated_people_get_roles_and_invitations_like_local_ones() {
    // Designed for, not tested end to end (decision 9): nothing assumes a server.
    let mut s = common::mem();
    let fake = FakeMatrix::new("@stroma:acme.example");
    let matrix: Arc<dyn MatrixApi> = Arc::new(fake.clone());
    let a = authz(&s, None, Some(matrix.clone()));
    let rooms = Rooms::new(a.clone(), matrix);
    rooms.run_once(100).await.unwrap();
    let acme = create(&mut s, ALICE, "Acme", None).await;
    let room = room_for(&s, &fake, &acme).await;
    let zoe = "@zoe:partner.example:8448";
    s.authz
        .write(
            &Write::Grant {
                node: acme.clone(),
                user: user(zoe),
                role: "guest".into(),
            },
            &WriteCtx::default(),
        )
        .await
        .unwrap();
    rooms.run_once(100).await.unwrap();
    assert_eq!(
        fake.membership(room.as_str(), zoe).as_deref(),
        Some("invite")
    );
    assert!(
        a.engine
            .explain(&user(zoe), "view", &acme)
            .await
            .unwrap()
            .allowed
    );
    assert!(user_object(&user(zoe)).starts_with("user:%40zoe%3Apartner.example%3A8448"));
}
