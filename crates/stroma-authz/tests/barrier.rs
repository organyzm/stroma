// SPDX-License-Identifier: AGPL-3.0-or-later
//! Barriers (`inherit: false` of a kind, stroma-19), through the write path: a
//! person's own space under an organisation (`one_per_person`, its creator
//! owns it), a private space between a few people below it. The owner of the
//! organisation neither sees, nor manages, nor archives, nor takes a role there
//! (the refusal says "barrier"); a barrier keeps an owner like a root; leaving
//! the organisation (`member.remove`) goes through the barriers; moving a node
//! out of a barrier gives it the rights of its new place. Over memory and
//! Postgres.

mod common;

use std::sync::Arc;

use common::{Stores, user};
use serde_json::{Value, json};
use stroma_actions::{Access, CallOutcome, CallRequest, Catalog, ExecutorRef, Pipeline};
use stroma_authz::executor::{AuthzExecutor, EXECUTOR};
use stroma_authz::{Authz, Model, Write, WriteCtx};
use stroma_graph::ports::kinds::StaticKinds;
use stroma_graph::{Actor, KindSet, NodeKey};

const ALICE: &str = "@alice:acme.example";
const BOB: &str = "@bob:partner.example";
const CARLA: &str = "@carla:acme.example";
const DAN: &str = "@dan:acme.example";

fn kinds() -> KindSet {
    KindSet::from_yaml(
        "name: barrier\nversion: 1\nkinds:\n  org: {room: space, hydrate: on_demand, root: true, children: [\"*\"]}\n  team: {room: space, hydrate: on_demand, children: [\"*\"]}\n  personal: {room: space, hydrate: on_demand, children: [private, team], inherit: false, one_per_person: true, share: false, share_below: true}\n  private: {room: space, hydrate: on_demand, children: [team], inherit: false}\n",
    )
    .unwrap()
}

fn setup(s: &Stores) -> (Arc<Authz>, Pipeline) {
    let a = Arc::new(
        Authz::new(
            Model::default_model(),
            s.graph.clone(),
            s.feed.clone(),
            s.authz.clone(),
            None,
            None,
        )
        .with_kinds(Arc::new(StaticKinds::new(kinds()))),
    );
    let catalog = Catalog::builtin().unwrap();
    stroma_authz::executor::register(&catalog).unwrap();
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

fn key(v: &Value) -> NodeKey {
    let id = v["node"].as_str().unwrap();
    NodeKey::parse(id.rsplit('~').next().unwrap()).unwrap()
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

async fn can(a: &Authz, who: &str, permission: &str, n: &NodeKey) -> bool {
    // As the API does before a decision: the owner of a new root or barrier first.
    a.catch_up_owners().await.unwrap();
    a.engine
        .explain(&user(who), permission, n)
        .await
        .unwrap()
        .allowed
}

async fn barriers(s: Stores) {
    let (a, p) = setup(&s);
    // Carla creates Acme (she owns it); Alice and Dan are members.
    let acme = key(&call(
        &p,
        CARLA,
        "space.create",
        json!({"name": "Acme", "kind": "org"}),
    )
    .await
    .unwrap());
    let web = key(&call(
        &p,
        CARLA,
        "space.create",
        json!({"name": "Web", "kind": "team", "parent": acme.to_string()}),
    )
    .await
    .unwrap());
    grant(&s, &acme, ALICE, "member").await;
    grant(&s, &acme, DAN, "member").await;

    // Permitted: Alice creates her own space under Acme and owns it (one_per_person, a barrier keeps an owner).
    let mine = key(&call(
        &p,
        ALICE,
        "space.create",
        json!({"name": "Alice's space", "kind": "personal", "parent": acme.to_string()}),
    )
    .await
    .unwrap());
    assert!(can(&a, ALICE, "manage", &mine).await);
    // Alice is its owner.
    assert_eq!(
        a.engine
            .role_of(&user(ALICE), &mine)
            .await
            .unwrap()
            .as_deref(),
        Some("owner")
    );
    // One per person under a parent: a second one is refused, Dan gets his own.
    let e = call(
        &p,
        ALICE,
        "space.create",
        json!({"name": "Another", "kind": "personal", "parent": acme.to_string()}),
    )
    .await
    .unwrap_err();
    assert!(e.contains("one per person"), "{e}");
    let dans = key(&call(
        &p,
        DAN,
        "space.create",
        json!({"name": "Dan's space", "kind": "personal", "parent": acme.to_string()}),
    )
    .await
    .unwrap());
    assert!(!can(&a, ALICE, "view", &dans).await);

    // Refused: Carla, owner of Acme, opens, archives, renames Alice's space or takes a role there: "barrier".
    for (action, input) in [
        ("space.archive", json!({"node": mine.to_string()})),
        (
            "space.rename",
            json!({"node": mine.to_string(), "name": "Mine"}),
        ),
        (
            "role.grant",
            json!({"node": mine.to_string(), "user": CARLA, "role": "owner"}),
        ),
        (
            "space.create",
            json!({"name": "Spy", "kind": "team", "parent": mine.to_string()}),
        ),
        (
            "space.move",
            json!({"node": mine.to_string(), "to": web.to_string()}),
        ),
    ] {
        let e = call(&p, CARLA, action, input).await.unwrap_err();
        assert!(e.contains("barrier"), "{action}: {e}");
    }
    let ex = a
        .engine
        .explain(&user(CARLA), "manage", &mine)
        .await
        .unwrap();
    assert!(
        !ex.allowed && ex.reason.contains("owner on Acme") && ex.reason.contains("inherit: false"),
        "{}",
        ex.reason
    );
    // Nor does she see it in the tree, nor belong in its room.
    let seen = a
        .visible(&user(CARLA), &[acme.clone(), web.clone(), mine.clone()])
        .await
        .unwrap();
    assert!(seen.contains(&web) && !seen.contains(&mine));
    let audience = a.audience(&mine).await.unwrap();
    assert!(audience.members.contains(&user(ALICE)));
    assert!(!audience.members.contains(&user(CARLA)));
    assert!(!audience.moderators.contains(&user(CARLA)));

    // Permitted: a private space between Alice and Bob, below her space; Bob works there and sees nothing else.
    let duo = key(&call(
        &p,
        ALICE,
        "space.create",
        json!({"name": "Duo", "kind": "private", "parent": mine.to_string()}),
    )
    .await
    .unwrap());
    call(
        &p,
        ALICE,
        "role.grant",
        json!({"node": duo.to_string(), "user": BOB, "role": "member"}),
    )
    .await
    .unwrap();
    assert!(can(&a, BOB, "contribute", &duo).await);
    assert!(!can(&a, BOB, "view", &mine).await);
    assert!(!can(&a, BOB, "view", &acme).await);
    // share: false of her space still holds on it (nobody else is given a role on it).
    let e = call(
        &p,
        ALICE,
        "role.grant",
        json!({"node": mine.to_string(), "user": BOB, "role": "guest"}),
    )
    .await
    .unwrap_err();
    assert!(e.contains("share: false"), "{e}");

    // A barrier keeps an owner: Alice cannot leave her own space as its last owner.
    let e = call(
        &p,
        ALICE,
        "role.revoke",
        json!({"node": mine.to_string(), "user": ALICE}),
    )
    .await
    .unwrap_err();
    assert!(e.contains("last owner"), "{e}");

    // Moving a node out of the barrier gives it the rights of its new place.
    let notes = key(&call(
        &p,
        ALICE,
        "space.create",
        json!({"name": "Notes", "kind": "team", "parent": mine.to_string()}),
    )
    .await
    .unwrap());
    assert!(!can(&a, CARLA, "view", &notes).await);
    call(
        &p,
        ALICE,
        "space.move",
        json!({"node": notes.to_string(), "to": web.to_string()}),
    )
    .await
    .unwrap_or_else(|e| panic!("{e}"));
    assert!(can(&a, CARLA, "manage", &notes).await);

    // Alice leaves Acme: every role of hers there and below, through the barriers.
    let out = call(
        &p,
        CARLA,
        "member.remove",
        json!({"node": acme.to_string(), "user": ALICE}),
    )
    .await
    .unwrap();
    assert_eq!(out["changed"], true, "{out}");
    assert_eq!(out["removed"].as_array().unwrap().len(), 3, "{out}");
    // Her space has no owner left (it stays, nobody's); Duo neither.
    let orphaned = out["orphaned"].as_array().unwrap();
    assert_eq!(orphaned.len(), 2, "{out}");
    for n in [&acme, &mine, &duo, &notes] {
        assert!(!can(&a, ALICE, "view", n).await);
    }
    assert!(!can(&a, CARLA, "view", &mine).await, "nobody gains it");
    assert!(can(&a, BOB, "contribute", &duo).await);
    // The last owner of the organisation itself stays.
    let e = call(
        &p,
        CARLA,
        "member.remove",
        json!({"node": acme.to_string(), "user": CARLA}),
    )
    .await
    .unwrap_err();
    assert!(e.contains("last owner"), "{e}");
}

#[tokio::test]
async fn barriers_in_memory() {
    barriers(common::mem()).await;
}

#[tokio::test]
async fn barriers_on_postgres() {
    let Some(s) = common::pg().await else {
        return;
    };
    barriers(s).await;
}

/// A person's own space (`share: false`) lets in its own agent (`[agents] node_agent`, named after its key), and
/// nobody else: not another space's agent, not a person; below it, nothing changes.
async fn own_agent(s: Stores) {
    let (_a, p) = setup(&s);
    let a2 = Arc::new(
        Authz::new(
            Model::default_model(),
            s.graph.clone(),
            s.feed.clone(),
            s.authz.clone(),
            None,
            None,
        )
        .with_kinds(Arc::new(StaticKinds::new(kinds())))
        .with_node_agent(Some("@glia-{key}:acme.example".into())),
    );
    let catalog = Catalog::builtin().unwrap();
    stroma_authz::executor::register(&catalog).unwrap();
    let p2 = Pipeline::builder(
        catalog,
        s.graph.clone(),
        Arc::new(StaticKinds::new(kinds())),
    )
    .authorizer(a2.clone())
    .access(a2.clone())
    .executor(
        ExecutorRef(EXECUTOR.into()),
        Arc::new(AuthzExecutor::new(a2.clone())),
    )
    .build()
    .unwrap();
    let acme = key(&call(
        &p,
        CARLA,
        "space.create",
        json!({"name": "Acme", "kind": "org"}),
    )
    .await
    .unwrap());
    grant(&s, &acme, ALICE, "member").await;
    let mine = key(&call(
        &p,
        ALICE,
        "space.create",
        json!({"name": "My space", "kind": "personal", "parent": acme.to_string()}),
    )
    .await
    .unwrap());
    let web = key(&call(
        &p,
        CARLA,
        "space.create",
        json!({"name": "Web", "kind": "team", "parent": acme.to_string()}),
    )
    .await
    .unwrap());
    let own = format!("@glia-{mine}:acme.example");
    let other = format!("@glia-{web}:acme.example");
    let grant_on = |u: &str| json!({"node": mine.to_string(), "user": u, "role": "member"});
    // Without node_agent, the agent is refused like anyone (share: false).
    let e = call(&p, ALICE, "role.grant", grant_on(&own))
        .await
        .unwrap_err();
    assert!(e.contains("share: false"), "{e}");
    // Refused: another space's agent, a person, the agent on another server.
    for u in [
        other.as_str(),
        BOB,
        &format!("@glia-{mine}:partner.example"),
    ] {
        let e = call(&p2, ALICE, "role.grant", grant_on(u))
            .await
            .unwrap_err();
        assert!(e.contains("share: false"), "{u}: {e}");
    }
    // Refused: the owner of the organisation, who holds nothing behind the barrier.
    assert!(
        call(&p2, CARLA, "role.grant", grant_on(&own))
            .await
            .is_err()
    );
    // Permitted: Alice gives her space's own agent a role there; it works there, sees nothing above.
    call(&p2, ALICE, "role.grant", grant_on(&own))
        .await
        .unwrap();
    assert!(can(&a2, &own, "contribute", &mine).await);
    assert!(!can(&a2, &own, "view", &acme).await);
    assert!(
        a2.audience(&mine)
            .await
            .unwrap()
            .members
            .contains(&user(&own))
    );
}

#[tokio::test]
async fn own_agent_in_memory() {
    own_agent(common::mem()).await;
}

#[tokio::test]
async fn own_agent_on_postgres() {
    let Some(s) = common::pg().await else {
        return;
    };
    own_agent(s).await;
}
