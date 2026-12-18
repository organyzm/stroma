// SPDX-License-Identifier: AGPL-3.0-or-later
//! The generic rules Organyzm needs (oz-stroma-02), over memory: roles of
//! `scope: here`, kinds of `members: here`, entering a room on demand
//! (`space.join`).

mod common;

use std::sync::Arc;

use common::{Stores, create, user};
use serde_json::{Value, json};
use stroma_actions::{
    CallOutcome, CallRequest, Catalog, ExecutorRef, Gate, GateDecision, GateRequest, Hold, Pipeline,
};
use stroma_authz::executor::{AuthzExecutor, EXECUTOR};
use stroma_authz::rooms::Rooms;
use stroma_authz::{Authz, Model, Write, WriteCtx};
use stroma_graph::ports::held::Approver;
use stroma_graph::ports::kinds::StaticKinds;
use stroma_graph::{Actor, IdentityTrust, KindSet, NodeKey, RoomId, RoomOrigin};
use stroma_matrix::MatrixApi;
use stroma_matrix::testing::FakeMatrix;

const ALICE: &str = "@alice:acme.example";
const BOB: &str = "@bob:acme.example";
const CARLA: &str = "@carla:acme.example";
const DAN: &str = "@dan:acme.example";

/// The kind of the tests (`n`), whose rooms only invite the roles given there.
fn kinds_here() -> KindSet {
    KindSet::from_yaml("name: any\nversion: 1\nkinds:\n  n: {room: space, hydrate: on_demand, root: true, children: [\"*\"], members: here}\n").unwrap()
}

fn scoped() -> Model {
    Model::from_yaml(
        "name: test/scoped\nextends: stroma/default\nroles:\n  member: {scope: here}\n  guest: {scope: here}\n",
    )
    .unwrap()
}

fn authz(s: &Stores, matrix: Arc<dyn MatrixApi>, kinds: KindSet) -> Arc<Authz> {
    Arc::new(
        Authz::new(
            scoped(),
            s.graph.clone(),
            s.feed.clone(),
            s.authz.clone(),
            None,
            Some(matrix),
        )
        .with_kinds(Arc::new(StaticKinds::new(kinds))),
    )
}

fn pipeline(a: &Arc<Authz>, s: &Stores) -> Pipeline {
    let catalog = Catalog::builtin().unwrap();
    stroma_authz::executor::register(&catalog).unwrap();
    Pipeline::builder(
        catalog,
        s.graph.clone(),
        Arc::new(StaticKinds::new(common::kinds())),
    )
    .authorizer(a.clone())
    .executor(
        ExecutorRef(EXECUTOR.into()),
        Arc::new(AuthzExecutor::new(a.clone())),
    )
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

#[tokio::test]
async fn roles_of_scope_here_and_rooms_of_members_here() {
    let mut s = common::mem();
    let fake = FakeMatrix::new("@stroma:acme.example");
    let matrix: Arc<dyn MatrixApi> = Arc::new(fake.clone());
    let a = authz(&s, matrix.clone(), kinds_here());
    let rooms = Rooms::new(a.clone(), matrix);
    rooms.run_once(100).await.unwrap();
    let acme = create(&mut s, ALICE, "Acme", None).await;
    let web = create(&mut s, ALICE, "Web", Some(&acme)).await;
    let clients = create(&mut s, ALICE, "Clients", Some(&web)).await;
    let acme_room = room_for(&s, &fake, &acme).await;
    let web_room = room_for(&s, &fake, &web).await;
    let clients_room = room_for(&s, &fake, &clients).await;
    a.catch_up_owners().await.unwrap();
    grant(&s, &web, BOB, "member").await;
    grant(&s, &web, CARLA, "guest").await;
    rooms.run_once(100).await.unwrap();
    // Bob, member of Web (scope here): invited to Web only.
    assert_eq!(
        fake.membership(web_room.as_str(), BOB).as_deref(),
        Some("invite")
    );
    assert_eq!(fake.membership(clients_room.as_str(), BOB), None);
    assert_eq!(fake.membership(acme_room.as_str(), BOB), None);
    // The reason says the role holds on Web only.
    let ex = a
        .engine
        .explain(&user(BOB), "contribute", &clients)
        .await
        .unwrap();
    assert!(!ex.allowed);
    assert!(ex.reason.contains("holds there only"), "{}", ex.reason);
    // Audiences: Alice (owner of Acme, below) belongs in Web's room and moderates it,
    // but the kind invites only the roles given on Web.
    let aud = a.engine.audience(&web).await.unwrap();
    assert!(aud.members.contains(&user(ALICE)) && aud.moderators.contains(&user(ALICE)));
    assert!(!aud.to_invite().contains(&user(ALICE)));
    assert!(aud.to_invite().contains(&user(BOB)) && aud.to_invite().contains(&user(CARLA)));
    let aud = a.engine.audience(&clients).await.unwrap();
    assert!(!aud.members.contains(&user(BOB)));
    // Alice was not invited to Web's room by a role (she owns Acme, above it).
    assert_eq!(fake.membership(web_room.as_str(), ALICE), None);

    let p = pipeline(&a, &s);
    // Allowed: Alice enters Web on demand.
    let out = call(&p, ALICE, "space.join", json!({"node": web.to_string()}))
        .await
        .unwrap();
    assert_eq!(out["invited"], true, "{out}");
    assert_eq!(
        fake.membership(web_room.as_str(), ALICE).as_deref(),
        Some("invite")
    );
    // Again: nothing more to do.
    let out = call(&p, ALICE, "space.join", json!({"node": web.to_string()}))
        .await
        .unwrap();
    assert_eq!(out["invited"], false, "{out}");
    // Refused: Bob into Clients (below his role of scope here), Dan anywhere.
    let e = call(&p, BOB, "space.join", json!({"node": clients.to_string()}))
        .await
        .unwrap_err();
    assert!(e.contains("refused"), "{e}");
    let e = call(&p, DAN, "space.join", json!({"node": web.to_string()}))
        .await
        .unwrap_err();
    assert!(e.contains("refused"), "{e}");
    assert_eq!(fake.membership(clients_room.as_str(), BOB), None);
    // Alice, who entered on demand, is not removed when roles change around her.
    fake.set_membership(web_room.as_str(), ALICE, "join");
    grant(&s, &web, DAN, "guest").await;
    rooms.run_once(100).await.unwrap();
    assert_eq!(
        fake.membership(web_room.as_str(), ALICE).as_deref(),
        Some("join")
    );
    // Bob's role removed: removed from Web.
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
    // A node without room: open it first.
    let bare = create(&mut s, ALICE, "Bare", Some(&web)).await;
    let e = call(&p, ALICE, "space.join", json!({"node": bare.to_string()}))
        .await
        .unwrap_err();
    assert!(e.contains("no room yet"), "{e}");
}

#[test]
fn the_owner_always_holds_below() {
    let e = Model::from_yaml("name: x\nextends: stroma/default\nroles:\n  owner: {scope: here}\n")
        .unwrap_err();
    assert!(e.message.contains("owner"), "{e}");
    let m = scoped();
    assert!(m.reaches("owner", 3) && m.reaches("member", 0) && !m.reaches("member", 1));
    // stroma/default unchanged: every role holds below.
    let d = Model::default_model();
    assert!(d.reaches("guest", 5));
}

/// The approval Gate in short: `role.grant` waits for someone who holds
/// `grant` unless the caller holds it (stroma-approval's Gate does this from
/// the model's `approvals:`).
#[derive(Debug)]
struct GrantWaitsForGrant(Arc<Authz>);

#[async_trait::async_trait]
impl Gate for GrantWaitsForGrant {
    async fn check(&self, r: &GateRequest) -> GateDecision {
        let node = r.targets.iter().find_map(|t| t.node.clone());
        let Some(node) = node else {
            return GateDecision::Allow;
        };
        if r.action != "role.grant"
            || self
                .0
                .allowed(&r.actor.user, "grant", &node)
                .await
                .unwrap_or(false)
        {
            return GateDecision::Allow;
        }
        GateDecision::Hold(Hold {
            reason: "waits for grant".into(),
            by: Approver::Permission("grant".into()),
            node: Some(node),
            expires_at_ms: i64::MAX / 2,
            flow: "test".into(),
            level: Default::default(),
        })
    }
}

#[tokio::test]
async fn a_member_proposes_and_an_owner_approves_with_her_own_authority() {
    let mut s = common::mem();
    let fake = FakeMatrix::new("@stroma:acme.example");
    let matrix: Arc<dyn MatrixApi> = Arc::new(fake.clone());
    let model = Model::from_yaml(
        "name: test/ask\nextends: stroma/default\nroles:\n  member: {scope: here}\napprovals:\n  role.grant: {by: grant, ask: contribute}\n",
    )
    .unwrap();
    let a = Arc::new(Authz::new(
        model,
        s.graph.clone(),
        s.feed.clone(),
        s.authz.clone(),
        None,
        Some(matrix),
    ));
    let catalog = Catalog::builtin().unwrap();
    stroma_authz::executor::register(&catalog).unwrap();
    let p = Pipeline::builder(
        catalog,
        s.graph.clone(),
        Arc::new(StaticKinds::new(common::kinds())),
    )
    .authorizer(a.clone())
    .gate(Arc::new(GrantWaitsForGrant(a.clone())))
    .access(a.clone())
    .executor(
        ExecutorRef(EXECUTOR.into()),
        Arc::new(AuthzExecutor::new(a.clone())),
    )
    .build()
    .unwrap();
    let acme = create(&mut s, ALICE, "Acme", None).await;
    let web = create(&mut s, ALICE, "Web", Some(&acme)).await;
    let clients = create(&mut s, ALICE, "Clients", Some(&web)).await;
    a.catch_up_owners().await.unwrap();
    grant(&s, &web, BOB, "member").await;
    grant(&s, &web, CARLA, "guest").await;
    let propose = |who: &'static str, node: &NodeKey, role: &str| CallRequest {
        actor: Actor::person(user(who)),
        action: "role.grant".into(),
        input: json!({"node": node.to_string(), "user": DAN, "role": role}),
    };
    // Bob, member of Web, proposes Dan as member of Web: held, not run.
    let held = match p.call(propose(BOB, &web, "member")).await.unwrap() {
        CallOutcome::Held { call_id, .. } => call_id,
        other => panic!("expected held: {other:?}"),
    };
    assert!(a.engine.role_of(&user(DAN), &web).await.unwrap().is_none());
    // Refused: Bob proposes more than he holds; Bob proposes in Clients (his role holds in
    // Web only); Carla (guest) cannot propose at all.
    for (who, node, role, why) in [
        (BOB, &web, "owner", "nobody grants a role they do not hold"),
        (BOB, &clients, "member", "holds there only"),
        (CARLA, &web, "member", "grant needs"),
    ] {
        let f = p.call(propose(who, node, role)).await.unwrap_err();
        assert!(
            matches!(&f.error, stroma_actions::CallError::Refused(r) if r.contains(why)),
            "{who} {role}: {:?}",
            f.error
        );
    }
    // Bob cannot approve his own proposal (he does not hold grant).
    let decide = |who: &'static str| CallRequest {
        actor: Actor::person(user(who)).from_device("D", IdentityTrust::Verified),
        action: "approval.decide".into(),
        input: json!({"call": held, "decision": "approve"}),
    };
    assert!(p.call(decide(BOB)).await.is_err());
    // Alice (owner of Acme, above) approves: it runs with her authority.
    let out = match p.call(decide(ALICE)).await.unwrap() {
        CallOutcome::Done { output, .. } => output,
        other => panic!("{other:?}"),
    };
    assert_eq!(out["state"], "done", "{out}");
    assert_eq!(out["result"]["authority"], ALICE, "{out}");
    assert_eq!(out["result"]["proposed_by"], BOB, "{out}");
    assert_eq!(
        a.engine.role_of(&user(DAN), &web).await.unwrap().as_deref(),
        Some("member")
    );
    // Without an approval rule, a member who may not grant is refused, as before.
    let plain = Model::default_model();
    assert!(plain.approval_for("role.grant").is_none());
}

#[tokio::test]
async fn entries_the_model_opens_open_at_once_or_on_request() {
    let mut s = common::mem();
    let fake = FakeMatrix::new("@stroma:acme.example");
    let matrix: Arc<dyn MatrixApi> = Arc::new(fake.clone());
    let model = Model::from_yaml(
        "name: test/joins\nextends: stroma/default\nroles:\n  member: {scope: here}\n  guest: {scope: here}\njoins:\n  guest: {mode: open}\n  member: {mode: request}\n",
    )
    .unwrap();
    let a = Arc::new(Authz::new(
        model,
        s.graph.clone(),
        s.feed.clone(),
        s.authz.clone(),
        None,
        Some(matrix),
    ));
    // No Gate: a request waits by the pipeline's own Hold.
    let catalog = Catalog::builtin().unwrap();
    stroma_authz::executor::register(&catalog).unwrap();
    let p = Pipeline::builder(
        catalog,
        s.graph.clone(),
        Arc::new(StaticKinds::new(common::kinds())),
    )
    .authorizer(a.clone())
    .access(a.clone())
    .executor(
        ExecutorRef(EXECUTOR.into()),
        Arc::new(AuthzExecutor::new(a.clone())),
    )
    .build()
    .unwrap();
    let acme = create(&mut s, ALICE, "Acme", None).await;
    let web = create(&mut s, ALICE, "Web", Some(&acme)).await;
    let ops = create(&mut s, ALICE, "Ops", Some(&acme)).await;
    let secret = create(&mut s, ALICE, "Secret", Some(&acme)).await;
    a.catch_up_owners().await.unwrap();
    grant(&s, &ops, DAN, "guest").await;
    s.authz
        .write(
            &Write::SetVisibility {
                node: web.clone(),
                visibility: stroma_authz::Visibility::Internal,
            },
            &WriteCtx::default(),
        )
        .await
        .unwrap();
    let join = |who: &'static str, node: &NodeKey, role: &str| CallRequest {
        actor: Actor::person(user(who)),
        action: "member.join".into(),
        input: json!({"node": node.to_string(), "role": role}),
    };
    // Dan (a member of Acme by his role in Ops) takes guest on Web at once.
    let out = match p.call(join(DAN, &web, "guest")).await.unwrap() {
        CallOutcome::Done { output, .. } => output,
        other => panic!("{other:?}"),
    };
    assert_eq!(out["changed"], true, "{out}");
    assert_eq!(
        a.engine.role_of(&user(DAN), &web).await.unwrap().as_deref(),
        Some("guest")
    );
    // Member: a request, held until someone who holds grant approves.
    let held = match p.call(join(DAN, &web, "member")).await.unwrap() {
        CallOutcome::Held { call_id, .. } => call_id,
        other => panic!("expected held: {other:?}"),
    };
    assert_eq!(
        a.engine.role_of(&user(DAN), &web).await.unwrap().as_deref(),
        Some("guest")
    );
    // Refused: a private space (Secret), the owner role, someone outside Acme.
    for (who, node, role, why) in [
        (DAN, &secret, "guest", "view needs"),
        (DAN, &web, "owner", "opens no entry"),
        ("@eve:other.example", &web, "guest", "no role"),
    ] {
        let f = p.call(join(who, node, role)).await.unwrap_err();
        assert!(
            matches!(&f.error, stroma_actions::CallError::Refused(r) if r.contains(why)),
            "{who} {role}: {:?}",
            f.error
        );
    }
    let out = match p
        .call(CallRequest {
            actor: Actor::person(user(ALICE)).from_device("D", IdentityTrust::Verified),
            action: "approval.decide".into(),
            input: json!({"call": held, "decision": "approve"}),
        })
        .await
        .unwrap()
    {
        CallOutcome::Done { output, .. } => output,
        other => panic!("{other:?}"),
    };
    assert_eq!(out["state"], "done", "{out}");
    assert_eq!(out["result"]["user"], DAN, "{out}");
    assert_eq!(out["result"]["authority"], ALICE, "{out}");
    assert_eq!(
        a.engine.role_of(&user(DAN), &web).await.unwrap().as_deref(),
        Some("member")
    );
    // Taking guest again changes nothing (no downgrade of a member).
    let out = match p.call(join(DAN, &web, "guest")).await.unwrap() {
        CallOutcome::Done { output, .. } => output,
        other => panic!("{other:?}"),
    };
    assert_eq!(out["changed"], false, "{out}");
    // The model refuses entries it cannot hold.
    assert!(
        Model::from_yaml("name: x\nextends: stroma/default\njoins:\n  owner: {mode: open}\n")
            .is_err()
    );
    assert!(
        Model::from_yaml(
            "name: x\nextends: stroma/default\njoins:\n  guest: {mode: open, visibility: private}\n"
        )
        .is_err()
    );
    let _ = ops;
}

#[tokio::test]
async fn a_kind_may_ask_its_own_permission_to_be_created() {
    let mut s = common::mem();
    let fake = FakeMatrix::new("@stroma:acme.example");
    let matrix: Arc<dyn MatrixApi> = Arc::new(fake.clone());
    let kinds = KindSet::from_yaml("name: any\nversion: 1\nkinds:\n  n: {room: space, hydrate: on_demand, root: true, children: [\"*\"], create: manage}\n").unwrap();
    let a = authz(&s, matrix, kinds);
    let p = pipeline(&a, &s);
    let acme = create(&mut s, ALICE, "Acme", None).await;
    a.catch_up_owners().await.unwrap();
    grant(&s, &acme, BOB, "member").await;
    let new = |parent: &NodeKey| json!({"name": "Team", "kind": "n", "parent": parent.to_string()});
    // Refused: Bob contributes in Acme but the kind asks manage.
    let e = call(&p, BOB, "space.create", new(&acme)).await.unwrap_err();
    assert!(e.contains("manage needs"), "{e}");
    // Allowed: Alice manages Acme.
    call(&p, ALICE, "space.create", new(&acme)).await.unwrap();
}

#[tokio::test]
async fn a_kind_may_give_a_role_to_who_creates_a_node_of_it() {
    let mut s = common::mem();
    let fake = FakeMatrix::new("@stroma:acme.example");
    let matrix: Arc<dyn MatrixApi> = Arc::new(fake.clone());
    let kinds = KindSet::from_yaml(
        "name: any\nversion: 1\nkinds:\n  n: {room: space, hydrate: on_demand, root: true, children: [\"*\"], members: here, create: contribute, creator: owner}\n",
    )
    .unwrap();
    let a = authz(&s, matrix, kinds);
    let p = pipeline(&a, &s);
    let acme = create(&mut s, ALICE, "Acme", None).await;
    a.catch_up_owners().await.unwrap();
    // Bob holds member on Acme only (scope here): he may create a node there, then owns it.
    grant(&s, &acme, BOB, "member").await;
    let out = call(
        &p,
        BOB,
        "space.create",
        json!({"name": "Site", "kind": "n", "parent": acme.to_string()}),
    )
    .await
    .unwrap();
    a.catch_up_owners().await.unwrap();
    let id = out["node"].as_str().unwrap().to_owned();
    let site = NodeKey::parse(id.rsplit('~').next().unwrap()).unwrap();
    let roles = s
        .authz
        .grants_on(std::slice::from_ref(&site))
        .await
        .unwrap();
    assert!(
        roles
            .iter()
            .any(|g| g.user == user(BOB) && g.role == "owner"),
        "{roles:?}"
    );
    // He runs it: renaming it asks manage there.
    call(
        &p,
        BOB,
        "space.rename",
        json!({"node": site.to_string(), "name": "Website"}),
    )
    .await
    .unwrap();
    // Alice, owner of Acme (below), holds no role given on the new node: she gets owner there, once.
    let out = call(
        &p,
        ALICE,
        "space.create",
        json!({"name": "Blog", "kind": "n", "parent": acme.to_string()}),
    )
    .await
    .unwrap();
    a.catch_up_owners().await.unwrap();
    let id = out["node"].as_str().unwrap().to_owned();
    let blog = NodeKey::parse(id.rsplit('~').next().unwrap()).unwrap();
    let roles = s
        .authz
        .grants_on(std::slice::from_ref(&blog))
        .await
        .unwrap();
    assert_eq!(
        roles.iter().filter(|g| g.user == user(ALICE)).count(),
        1,
        "{roles:?}"
    );
    // Carla, without a role, creates nothing.
    assert!(
        call(
            &p,
            CARLA,
            "space.create",
            json!({"name": "X", "kind": "n", "parent": acme.to_string()})
        )
        .await
        .is_err()
    );
}
