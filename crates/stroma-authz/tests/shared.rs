// SPDX-License-Identifier: AGPL-3.0-or-later
//! An action shared by its parents (oz-stroma-12, Organyzm's RACI): a kind of
//! `from_parents` lets the roles of `scope: here` of each parent hold on the
//! node and on such nodes below it; `link:` is the permission asked on it to
//! give it a parent; a joint call (`approvals.<a>.on`, `ask: "*"`) puts a
//! space one does not work in among its parents once someone of that space
//! accepts; `share_below` keeps a person's own space unshared and lets her
//! share the spaces below it. Over memory.

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use common::{Stores, user};
use serde_json::{Value, json};
use stroma_actions::{CallError, CallOutcome, CallRequest, Catalog, ExecutorRef, Pipeline};
use stroma_authz::executor::{AuthzExecutor, EXECUTOR};
use stroma_authz::tuple::{node_object, user_object};
use stroma_authz::{Authz, Model, Write, WriteCtx};
use stroma_graph::actions::{ExecCtx, SpaceAction, execute};
use stroma_graph::ports::kinds::StaticKinds;
use stroma_graph::{Actor, IdentityTrust, KindSet, NodeKey};

const ALICE: &str = "@alice:acme.example";
const ANNE: &str = "@anne:acme.example";
const MARC: &str = "@marc:acme.example";
const CARLA: &str = "@carla:acme.example";
const LEA: &str = "@lea:other.example";
const PAUL: &str = "@paul:acme.example";

fn kinds() -> KindSet {
    KindSet::from_yaml(
        "name: raci\nversion: 1\nkinds:\n  org: {room: space, hydrate: on_demand, root: true, children: [\"*\"]}\n  team: {room: space, hydrate: on_demand, children: [\"*\"]}\n  act: {room: room, hydrate: on_demand, children: [act], from_parents: true, link: contribute}\n  me: {room: room, hydrate: on_demand, root: true, children: [act, team], share: false, share_below: true}\n",
    )
    .unwrap()
}

fn model() -> Model {
    Model::from_yaml(
        "name: test/raci\nextends: stroma/default\nroles:\n  member: {scope: here}\n  guest: {scope: here}\napprovals:\n  space.add_parent: {by: contribute, ask: \"*\", on: parent}\n",
    )
    .unwrap()
}

async fn act(s: &mut Stores, actor: &str, name: &str, input: Value) -> NodeKey {
    let action = SpaceAction::parse(name, &input).unwrap().unwrap();
    let kinds = kinds();
    let actor = Actor::person(user(actor));
    let mut tx = s.graph.begin().await.unwrap();
    let mut ctx = ExecCtx {
        actor: &actor,
        call_id: Some("test"),
        now_ms: 0,
        kinds: &kinds,
        keys: &mut s.keys,
    };
    let done = execute(tx.as_mut(), &mut ctx, &action).await.unwrap();
    tx.commit().await.unwrap();
    done.node.key
}

async fn node(
    s: &mut Stores,
    who: &str,
    name: &str,
    kind: &str,
    parent: Option<&NodeKey>,
) -> NodeKey {
    let mut input = json!({ "name": name, "kind": kind });
    if let Some(p) = parent {
        input["parent"] = json!(p.to_string());
    }
    act(s, who, "space.create", input).await
}

async fn grant(s: &Stores, node: &NodeKey, who: &str, role: &str) {
    s.authz
        .write(
            &Write::Grant {
                node: node.clone(),
                user: user(who),
                role: role.into(),
            },
            &WriteCtx::default(),
        )
        .await
        .unwrap();
}

fn setup(s: &Stores) -> (Arc<Authz>, Pipeline) {
    let a = Arc::new(
        Authz::new(
            model(),
            s.graph.clone(),
            s.feed.clone(),
            s.authz.clone(),
            None,
            None,
        )
        .with_kinds(Arc::new(StaticKinds::new(kinds()))),
    );
    let mut catalog = Catalog::builtin().unwrap();
    stroma_authz::executor::register(&mut catalog).unwrap();
    let p = Pipeline::builder(
        catalog,
        s.graph.clone(),
        Arc::new(StaticKinds::new(kinds())),
    )
    .authorizer(a.clone())
    .access(a.clone())
    .executor(
        ExecutorRef(EXECUTOR.into()),
        Arc::new(AuthzExecutor::new(a.clone())),
    )
    .build()
    .unwrap();
    (a, p)
}

async fn can(a: &Authz, who: &str, permission: &str, n: &NodeKey) -> bool {
    a.engine
        .explain(&user(who), permission, n)
        .await
        .unwrap()
        .allowed
}

#[tokio::test]
async fn an_action_is_shared_by_its_parents_and_by_theirs() {
    let mut s = common::mem();
    let (a, _p) = setup(&s);
    let acme = node(&mut s, ALICE, "Campagne", "org", None).await;
    let coord = node(&mut s, ALICE, "Coordination", "team", Some(&acme)).await;
    let com = node(&mut s, ALICE, "Communication", "team", Some(&acme)).await;
    let achats = node(&mut s, ALICE, "Achats", "team", Some(&acme)).await;
    let jardin = node(&mut s, ALICE, "Jardin", "team", Some(&acme)).await;
    let lea = node(&mut s, LEA, "My space", "me", None).await;
    a.catch_up_owners().await.unwrap();
    for (n, who) in [
        (&coord, ANNE),
        (&com, MARC),
        (&achats, CARLA),
        (&jardin, PAUL),
    ] {
        grant(&s, n, who, "member").await;
    }
    // 500 tracts: A Coordination, R Communication; the mock-up (A tracts, R Lea's own space), the printing (A tracts,
    // R Achats).
    let tracts = node(&mut s, ANNE, "500 tracts", "act", Some(&coord)).await;
    act(
        &mut s,
        ANNE,
        "space.add_parent",
        json!({"node": tracts.to_string(), "parent": com.to_string()}),
    )
    .await;
    let maquette = node(&mut s, MARC, "Maquette", "act", Some(&tracts)).await;
    act(
        &mut s,
        MARC,
        "space.add_parent",
        json!({"node": maquette.to_string(), "parent": lea.to_string()}),
    )
    .await;
    let impression = node(&mut s, MARC, "Impression", "act", Some(&tracts)).await;
    act(
        &mut s,
        MARC,
        "space.add_parent",
        json!({"node": impression.to_string(), "parent": achats.to_string()}),
    )
    .await;

    for (who, n, allowed) in [
        (ANNE, &tracts, true),
        (ANNE, &maquette, true),
        (ANNE, &impression, true),
        (MARC, &tracts, true),
        (MARC, &impression, true),
        (CARLA, &impression, true),
        (CARLA, &tracts, false),
        (CARLA, &maquette, false),
        (LEA, &maquette, true),
        (LEA, &tracts, false),
        (LEA, &impression, false),
        (PAUL, &tracts, false),
        (PAUL, &maquette, false),
        (PAUL, &impression, false),
    ] {
        assert_eq!(can(&a, who, "contribute", n).await, allowed, "{who} on {n}");
    }
    // Being in a RACI gives no role in the spaces: Lea is a member of nothing, Carla stays out of Coordination.
    assert!(!can(&a, LEA, "view", &coord).await && !can(&a, CARLA, "view", &coord).await);
    let ex = a
        .engine
        .explain(&user(CARLA), "contribute", &impression)
        .await
        .unwrap();
    assert!(
        ex.reason.contains("shared with Impression by its parents"),
        "{}",
        ex.reason
    );
    // What each one sees of the tree.
    let all = vec![
        acme.clone(),
        coord.clone(),
        com.clone(),
        tracts.clone(),
        maquette.clone(),
        impression.clone(),
    ];
    let seen = |v: BTreeSet<NodeKey>| v;
    assert_eq!(
        seen(a.engine.visible(&user(PAUL), &all).await.unwrap()),
        BTreeSet::new()
    );
    assert_eq!(
        seen(a.engine.visible(&user(CARLA), &all).await.unwrap()),
        BTreeSet::from([impression.clone()])
    );
    assert_eq!(
        seen(a.engine.visible(&user(ANNE), &all).await.unwrap()),
        BTreeSet::from([
            coord.clone(),
            tracts.clone(),
            maquette.clone(),
            impression.clone()
        ])
    );
    // The room of the tracts: its people, Carla not among them.
    let aud = a.engine.audience(&tracts).await.unwrap();
    assert!(aud.members.contains(&user(ANNE)) && aud.members.contains(&user(MARC)));
    assert!(!aud.members.contains(&user(CARLA)) && !aud.members.contains(&user(PAUL)));
    // OpenFGA's tuples: shared_by each parent.
    let tuples = a
        .engine
        .tuples_of(&BTreeSet::from([maquette.clone()]))
        .await
        .unwrap();
    let shared: BTreeSet<String> = tuples
        .iter()
        .filter(|t| t.relation == "shared_by")
        .map(|t| t.subject.clone())
        .collect();
    assert_eq!(
        shared,
        BTreeSet::from([format!("node:{tracts}"), format!("node:{lea}")])
    );
    // A person's own space is never shared; what is below it may be.
    assert!(a.engine.unshared(&lea).await.unwrap().is_some());
    assert!(a.engine.unshared(&maquette).await.unwrap().is_none());
    let sub = node(&mut s, LEA, "Garden plans", "team", Some(&lea)).await;
    assert!(a.engine.unshared(&sub).await.unwrap().is_none());
}

async fn call(
    p: &Pipeline,
    who: &str,
    action: &str,
    input: Value,
) -> Result<CallOutcome, CallError> {
    p.call(CallRequest {
        actor: Actor::person(user(who)),
        action: action.into(),
        input,
    })
    .await
    .map_err(|f| f.error)
}

#[tokio::test]
async fn putting_a_space_in_a_raci_waits_for_that_space() {
    let mut s = common::mem();
    let (a, p) = setup(&s);
    let acme = node(&mut s, ALICE, "Campagne", "org", None).await;
    let coord = node(&mut s, ALICE, "Coordination", "team", Some(&acme)).await;
    let com = node(&mut s, ALICE, "Communication", "team", Some(&acme)).await;
    let bureau = node(&mut s, ALICE, "Bureau", "team", Some(&acme)).await;
    a.catch_up_owners().await.unwrap();
    grant(&s, &coord, ANNE, "member").await;
    grant(&s, &bureau, ANNE, "member").await;
    grant(&s, &com, MARC, "member").await;
    let tracts = node(&mut s, ANNE, "500 tracts", "act", Some(&coord)).await;
    let add = |parent: &NodeKey| json!({"node": tracts.to_string(), "parent": parent.to_string()});
    // Anne works in Bureau: added at once (she contributes on the action through Coordination: link).
    assert!(matches!(
        call(&p, ANNE, "space.add_parent", add(&bureau)).await,
        Ok(CallOutcome::Done { .. })
    ));
    // Communication: she does not work there; held for its people, nothing changed yet.
    let held = match call(&p, ANNE, "space.add_parent", add(&com)).await.unwrap() {
        CallOutcome::Held { call_id, reason } => {
            assert!(reason.contains("on its parent"), "{reason}");
            call_id
        }
        other => panic!("expected held: {other:?}"),
    };
    assert!(!can(&a, MARC, "contribute", &tracts).await);
    // Paul, who works on no parent of the action, proposes nothing: link asks contribute on the action.
    let e = call(&p, PAUL, "space.add_parent", add(&com))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, CallError::Refused(r) if r.contains("contribute")),
        "{e:?}"
    );
    let decide = |who: &'static str| CallRequest {
        actor: Actor::person(user(who)).from_device("D", IdentityTrust::Verified),
        action: "approval.decide".into(),
        input: json!({"call": held, "decision": "approve"}),
    };
    // Paul does not accept for Communication; Anne neither (her own proposal, she holds nothing there).
    assert!(p.call(decide(PAUL)).await.is_err());
    assert!(p.call(decide(ANNE)).await.is_err());
    // Marc, of Communication, accepts: it runs with his authority on the parent (he holds nothing on the action).
    let out = match p.call(decide(MARC)).await.unwrap() {
        CallOutcome::Done { output, .. } => output,
        other => panic!("{other:?}"),
    };
    assert_eq!(out["state"], "done", "{out}");
    assert_eq!(out["result"]["authority"], MARC, "{out}");
    assert_eq!(out["result"]["proposed_by"], ANNE, "{out}");
    assert!(can(&a, MARC, "contribute", &tracts).await);
    // The model refuses an ask that is neither a permission nor anyone.
    assert!(
        Model::from_yaml("name: x\nextends: stroma/default\napprovals:\n  space.add_parent: {by: contribute, ask: nobody, on: parent}\n")
            .is_err()
    );
}

/// The same answers from OpenFGA (CI: `STROMA_TEST_OPENFGA_URL`): the compiled model's `shared_by` and the tuples
/// written for the nodes of a kind `from_parents`.
#[tokio::test]
async fn openfga_answers_the_same_for_a_shared_action() {
    let Some(fga) = common::fga().await else {
        return;
    };
    let mut s = common::mem();
    let a = Arc::new(
        Authz::new(
            model(),
            s.graph.clone(),
            s.feed.clone(),
            s.authz.clone(),
            Some(fga.clone()),
            None,
        )
        .with_kinds(Arc::new(StaticKinds::new(kinds()))),
    );
    let acme = node(&mut s, ALICE, "Campagne", "org", None).await;
    let coord = node(&mut s, ALICE, "Coordination", "team", Some(&acme)).await;
    let com = node(&mut s, ALICE, "Communication", "team", Some(&acme)).await;
    let achats = node(&mut s, ALICE, "Achats", "team", Some(&acme)).await;
    let lea = node(&mut s, LEA, "My space", "me", None).await;
    a.start().await.unwrap();
    for (n, who) in [(&coord, ANNE), (&com, MARC), (&achats, CARLA)] {
        grant(&s, n, who, "member").await;
    }
    let tracts = node(&mut s, ANNE, "500 tracts", "act", Some(&coord)).await;
    act(
        &mut s,
        ANNE,
        "space.add_parent",
        json!({"node": tracts.to_string(), "parent": com.to_string()}),
    )
    .await;
    let maquette = node(&mut s, MARC, "Maquette", "act", Some(&tracts)).await;
    act(
        &mut s,
        MARC,
        "space.add_parent",
        json!({"node": maquette.to_string(), "parent": lea.to_string()}),
    )
    .await;
    let impression = node(&mut s, MARC, "Impression", "act", Some(&tracts)).await;
    act(
        &mut s,
        MARC,
        "space.add_parent",
        json!({"node": impression.to_string(), "parent": achats.to_string()}),
    )
    .await;
    a.catch_up_owners().await.unwrap();
    while a.tuples_once(500).await.unwrap() > 0 {}
    for (who, n, allowed) in [
        (ANNE, &maquette, true),
        (MARC, &tracts, true),
        (CARLA, &impression, true),
        (CARLA, &tracts, false),
        (LEA, &maquette, true),
        (LEA, &tracts, false),
        (PAUL, &impression, false),
    ] {
        let got = fga
            .check(&user_object(&user(who)), "contribute", &node_object(n))
            .await
            .unwrap();
        assert_eq!(got, allowed, "openfga: {who} on {n}");
        assert_eq!(
            can(&a, who, "contribute", n).await,
            allowed,
            "postgres facts: {who} on {n}"
        );
    }
    assert_eq!(a.compare(false).await.unwrap().differences(), 0);
}
