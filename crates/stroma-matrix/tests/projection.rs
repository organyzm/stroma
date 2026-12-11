// SPDX-License-Identifier: AGPL-3.0-or-later
//! The projection end to end, in memory: graph (MemStore) -> write path ->
//! outbox -> projection -> homeserver (FakeMatrix, which checks power levels).

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_actions::{
    Authorizer, AuthzDecision, AuthzRequest, CallOutcome, CallRequest, Catalog, Pipeline,
};
use stroma_graph::mem::MemStore;
use stroma_graph::ports::kinds::StaticKinds;
use stroma_graph::{Actor, Node, NodeKey, UserId};
use stroma_matrix::MatrixCtx;
use stroma_matrix::events::{TREE_WIDGET_ID, WIDGET_TYPE, node_type};
use stroma_matrix::inbound::Inbound;
use stroma_matrix::projection::{Projection, reconcile};
use stroma_matrix::state::{MemMatrixState, Outcome};
use stroma_matrix::testing::{FakeMatrix, StaticAccess};

const ALICE: &str = "@alice:example.org";
const BOB: &str = "@bob:example.org";

/// Permits Alice only (the authorization model itself is tested in stroma-authz).
#[derive(Debug)]
struct OnlyAlice;

#[async_trait]
impl Authorizer for OnlyAlice {
    async fn authorize(&self, r: &AuthzRequest) -> AuthzDecision {
        if r.actor.user.as_str() == ALICE {
            AuthzDecision::Permit
        } else {
            AuthzDecision::Refuse {
                reason: format!("{} has no role here", r.actor.user),
            }
        }
    }
}

struct World {
    store: MemStore,
    fake: FakeMatrix,
    ctx: MatrixCtx,
    pipeline: Arc<Pipeline>,
    projection: Projection,
    state: MemMatrixState,
}

fn world() -> World {
    let store = MemStore::new();
    let fake = FakeMatrix::new("@stroma:example.org");
    let kinds =
        Arc::new(StaticKinds::from_yaml(include_str!("../../../kinds/organyzm.yaml")).unwrap());
    let state = MemMatrixState::default();
    let ctx = MatrixCtx {
        store: Arc::new(store.clone()),
        matrix: Arc::new(fake.clone()),
        kinds: kinds.clone(),
        state: Arc::new(state.clone()),
        public_url: Some("https://stroma.example.org".into()),
        // Alice owns everything: invited everywhere, moderator everywhere.
        access: Arc::new(StaticAccess::new(&[ALICE], &[ALICE])),
        widgets: Arc::new(stroma_actions::NoWidgets),
    };
    let authorizer = OnlyAlice;
    let pipeline = Arc::new(
        Pipeline::builder(Catalog::builtin().unwrap(), ctx.store.clone(), kinds)
            .authorizer(Arc::new(authorizer))
            .build()
            .unwrap(),
    );
    let projection = Projection::new(ctx.clone(), Arc::new(store.clone()));
    World {
        store,
        fake,
        ctx,
        pipeline,
        projection,
        state,
    }
}

impl World {
    async fn call(&self, who: &str, action: &str, input: Value) -> Result<Node, String> {
        let out = self
            .pipeline
            .call(CallRequest {
                actor: Actor::person(UserId::parse(who).unwrap()),
                action: action.into(),
                input,
            })
            .await
            .map_err(|f| f.to_string())?;
        self.settle().await;
        match out {
            CallOutcome::Done { node: Some(id), .. } => Ok(self.store.node(&id.key).unwrap()),
            other => Err(format!("{other:?}")),
        }
    }

    async fn settle(&self) {
        self.projection.start().await.unwrap();
        while self.projection.run_once(100).await.unwrap() > 0 {}
    }

    fn node(&self, key: &NodeKey) -> Node {
        self.store.node(key).unwrap()
    }

    fn room(&self, key: &NodeKey) -> String {
        self.node(key)
            .hydration
            .room_id()
            .expect("has a room")
            .to_string()
    }

    fn child_link(&self, parent: &str, child: &str) -> bool {
        self.fake.state_of(parent, "m.space.child", child).is_some()
    }

    fn parent_link(&self, child: &str, parent: &str) -> bool {
        self.fake
            .state_of(child, "m.space.parent", parent)
            .is_some()
    }

    /// Alice joins every room she is invited to.
    fn accept_invites(&self, who: &str) {
        for r in self.fake.rooms() {
            if self.fake.membership(&r, who).as_deref() == Some("invite") {
                self.fake.set_membership(&r, who, "join");
            }
        }
    }
}

#[tokio::test]
async fn the_tree_is_projected_with_rooms_only_where_needed() {
    let w = world();
    let acme = w
        .call(
            ALICE,
            "space.create",
            json!({"name": "Acme", "kind": "organization"}),
        )
        .await
        .unwrap();
    let acme_room = w.room(&acme.key);
    assert_eq!(
        w.fake.state_of(&acme_room, "m.room.create", "").unwrap()["type"],
        "m.space"
    );
    assert_eq!(
        w.fake.membership(&acme_room, ALICE).as_deref(),
        Some("invite"),
        "the creator is invited"
    );
    let pl = w
        .fake
        .state_of(&acme_room, "m.room.power_levels", "")
        .unwrap();
    assert_eq!(pl["users"][ALICE], 50, "an owner moderates the room");
    assert!(
        w.fake
            .state_of(&acme_room, WIDGET_TYPE, TREE_WIDGET_ID)
            .is_some(),
        "tree widget"
    );
    assert_eq!(
        w.fake.state_of(&acme_room, &node_type(), "").unwrap()["key"],
        acme.key.to_string()
    );
    w.accept_invites(ALICE);

    let clients = w
        .call(
            ALICE,
            "space.create",
            json!({"name": "Clients", "kind": "folder", "parent": acme.key.to_string()}),
        )
        .await
        .unwrap();
    assert!(
        clients.hydration.room_id().is_none(),
        "a folder never gets a room"
    );
    let dupont = w
        .call(
            ALICE,
            "space.create",
            json!({"name": "Dupont", "kind": "project", "parent": clients.key.to_string()}),
        )
        .await
        .unwrap();
    let dupont_room = w.room(&dupont.key);
    assert!(
        w.child_link(&acme_room, &dupont_room),
        "Dupont shows under Acme, the nearest space"
    );
    assert!(w.parent_link(&dupont_room, &acme_room));
    assert_eq!(
        w.fake.membership(&dupont_room, ALICE).as_deref(),
        Some("invite")
    );
    w.accept_invites(ALICE);
    let maquettes = w
        .call(
            ALICE,
            "space.create",
            json!({"name": "Maquettes", "kind": "deliverable", "parent": dupont.key.to_string()}),
        )
        .await
        .unwrap();
    let header = w.call(ALICE, "space.create", json!({"name": "Corriger le header", "kind": "task", "parent": maquettes.key.to_string()})).await.unwrap();
    assert!(w.node(&maquettes.key).hydration.room_id().is_none());
    assert!(w.node(&header.key).hydration.room_id().is_none());
    let rooms_before = w.fake.created_rooms();
    assert_eq!(rooms_before, 2, "only Acme and Dupont have rooms");

    // Open the task: its room hangs under Dupont.
    w.call(
        ALICE,
        "space.hydrate",
        json!({"node": header.key.to_string()}),
    )
    .await
    .unwrap();
    let header_room = w.room(&header.key);
    assert!(w.child_link(&dupont_room, &header_room));
    assert!(w.parent_link(&header_room, &dupont_room));
    assert!(
        w.fake
            .state_of(&header_room, "m.room.create", "")
            .unwrap()
            .get("type")
            .is_none(),
        "a task is a plain room"
    );

    // Open the deliverable: the task's room moves under it.
    w.call(
        ALICE,
        "space.hydrate",
        json!({"node": maquettes.key.to_string()}),
    )
    .await
    .unwrap();
    let maquettes_room = w.room(&maquettes.key);
    assert!(w.child_link(&maquettes_room, &header_room));
    assert!(
        !w.child_link(&dupont_room, &header_room),
        "former link removed"
    );
    assert!(w.parent_link(&header_room, &maquettes_room));
    assert!(!w.parent_link(&header_room, &dupont_room));

    // Move Dupont under another root: same rooms, links updated.
    let beta = w
        .call(
            ALICE,
            "space.create",
            json!({"name": "Beta", "kind": "organization"}),
        )
        .await
        .unwrap();
    let beta_room = w.room(&beta.key);
    w.accept_invites(ALICE);
    w.call(
        ALICE,
        "space.move",
        json!({"node": dupont.key.to_string(), "to": beta.key.to_string()}),
    )
    .await
    .unwrap();
    assert_eq!(
        w.room(&dupont.key),
        dupont_room,
        "the room ID does not change"
    );
    assert_eq!(w.room(&header.key), header_room);
    assert!(w.child_link(&beta_room, &dupont_room));
    assert!(!w.child_link(&acme_room, &dupont_room));
    assert!(w.parent_link(&dupont_room, &beta_room) && !w.parent_link(&dupont_room, &acme_room));
    assert!(
        w.child_link(&maquettes_room, &header_room),
        "rooms below a moved space keep their links"
    );

    // A cycle is refused.
    let err = w
        .call(
            ALICE,
            "space.move",
            json!({"node": beta.key.to_string(), "to": header.key.to_string()}),
        )
        .await
        .unwrap_err();
    assert!(err.contains("descendants"), "a cycle: {err}");

    // Archive: the rooms become read-only; restore: writable again.
    w.call(
        ALICE,
        "space.archive",
        json!({"node": dupont.key.to_string()}),
    )
    .await
    .unwrap();
    for r in [&dupont_room, &header_room] {
        assert_eq!(
            w.fake.state_of(r, "m.room.power_levels", "").unwrap()["events_default"],
            100,
            "{r} read-only"
        );
    }
    w.call(
        ALICE,
        "space.restore",
        json!({"node": dupont.key.to_string()}),
    )
    .await
    .unwrap();
    assert_eq!(
        w.fake
            .state_of(&header_room, "m.room.power_levels", "")
            .unwrap()["events_default"],
        0
    );
    assert_eq!(
        w.fake.created_rooms(),
        rooms_before + 3,
        "Beta, the task and the deliverable only"
    );
}

#[tokio::test]
async fn people_cannot_write_structure_and_bob_is_refused() {
    let w = world();
    let acme = w
        .call(
            ALICE,
            "space.create",
            json!({"name": "Acme", "kind": "organization"}),
        )
        .await
        .unwrap();
    let acme_room = w.room(&acme.key);
    w.accept_invites(ALICE);
    let dupont = w
        .call(
            ALICE,
            "space.create",
            json!({"name": "Dupont", "kind": "project", "parent": acme.key.to_string()}),
        )
        .await
        .unwrap();
    for (t, k) in [
        ("m.space.child", "!x"),
        (node_type().as_str(), ""),
        ("m.room.power_levels", ""),
        ("m.room.join_rules", ""),
    ] {
        assert!(
            w.fake
                .set_state_as(ALICE, &acme_room, t, k, json!({"via": ["example.org"]}))
                .is_err(),
            "{t}"
        );
    }
    // Bob, without a role, may not move; Alice may.
    w.fake.set_membership(&acme_room, BOB, "join");
    let beta = w
        .call(
            ALICE,
            "space.create",
            json!({"name": "Beta", "kind": "organization"}),
        )
        .await
        .unwrap();
    let err = w
        .call(
            BOB,
            "space.move",
            json!({"node": dupont.key.to_string(), "to": beta.key.to_string()}),
        )
        .await
        .unwrap_err();
    assert!(err.contains("refused") && err.contains("no role"), "{err}");
    let err = w
        .call(
            "@dan:example.org",
            "space.create",
            json!({"name": "X", "kind": "project", "parent": acme.key.to_string()}),
        )
        .await
        .unwrap_err();
    assert!(err.contains("refused"), "{err}");
    w.accept_invites(ALICE);
    w.call(
        ALICE,
        "space.move",
        json!({"node": dupont.key.to_string(), "to": beta.key.to_string()}),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn an_adopted_room_is_reconciled_and_commands_answer() {
    let w = world();
    let inbound = Inbound::new(w.ctx.clone(), w.pipeline.clone());
    // Alice's own space, @stroma invited and raised to 100 by her.
    let old = w.fake.create_as(ALICE, true, "Old space");
    let child = w.fake.create_as(ALICE, false, "Old room");
    w.fake
        .set_state_as(
            ALICE,
            &old,
            "m.space.child",
            &child,
            json!({"via": ["example.org"]}),
        )
        .unwrap();
    w.fake
        .set_state_as(
            ALICE,
            &old,
            "m.room.power_levels",
            "",
            json!({"users": {"@stroma:example.org": 100}, "state_default": 50}),
        )
        .unwrap();
    w.fake
        .set_state_as(
            ALICE,
            &child,
            "m.room.power_levels",
            "",
            json!({"users": {"@stroma:example.org": 100}, "state_default": 50}),
        )
        .unwrap();
    w.fake.set_membership(&old, "@stroma:example.org", "invite");
    w.fake
        .set_membership(&child, "@stroma:example.org", "invite");
    // A command room.
    let dm = w.fake.create_as(ALICE, false, "");
    let invite = |room: &str, direct: bool| {
        json!({"event_id": "$i", "room_id": room, "type": "m.room.member", "sender": ALICE,
        "state_key": "@stroma:example.org", "content": {"membership": "invite", "is_direct": direct}})
    };
    assert_eq!(
        inbound.handle(&invite(&dm, true)).await.unwrap(),
        "direct message: pointed to the command center"
    );
    assert_eq!(
        inbound.handle(&invite(&old, false)).await.unwrap(),
        "joined"
    );
    let msg = |body: &str| {
        json!({"event_id": "$m", "room_id": dm, "type": "m.room.message", "sender": ALICE,
        "content": {"msgtype": "m.text", "body": body}})
    };
    assert!(inbound.is_command(&msg("!tree")).await.unwrap());
    // A command in the clear is never run (stroma-16): it points to the command center.
    assert_eq!(
        inbound
            .handle(&msg(&format!("!adopt {old} organization")))
            .await
            .unwrap(),
        "command in the clear: pointed"
    );
    let last = w.fake.sent_to(&dm).last().unwrap().2.clone();
    assert!(
        last["body"].as_str().unwrap().contains("command center"),
        "{last}"
    );
    assert!(w.store.nodes().is_empty());
    // The same command from the command center (stroma-requests calls run with the actor checked from the device).
    let cmd = stroma_matrix::dm_commands::parse(
        &format!("!adopt {old} organization"),
        w.pipeline.catalog(),
    )
    .unwrap();
    let alice = stroma_graph::Actor::person(stroma_graph::UserId::parse(ALICE).unwrap());
    let reply = stroma_matrix::dm_commands::run(&w.ctx, &w.pipeline, &alice, cmd)
        .await
        .unwrap();
    w.settle().await;
    assert!(reply.body.contains("adopted 2 room(s)"), "{reply:?}");
    let adopted = w.store.nodes();
    assert_eq!(adopted.len(), 2);
    assert!(
        w.fake.state_of(&old, &node_type(), "").is_some(),
        "@stroma writes its state where allowed"
    );

    // Alice edits the node state by hand: corrected.
    w.fake
        .set_state_as(ALICE, &old, &node_type(), "", json!({"key": "pirate"}))
        .unwrap();
    let ev = json!({"event_id": "$s", "room_id": old, "type": node_type(), "sender": ALICE, "state_key": "", "content": {}});
    assert_eq!(inbound.handle(&ev).await.unwrap(), "reconciled");
    assert_ne!(
        w.fake.state_of(&old, &node_type(), "").unwrap()["key"],
        "pirate"
    );
    // She adds a room that is not in the tree: reported.
    let stray = w.fake.create_as(ALICE, false, "Stray");
    w.fake
        .set_state_as(
            ALICE,
            &old,
            "m.space.child",
            &stray,
            json!({"via": ["example.org"]}),
        )
        .unwrap();
    let key = adopted
        .iter()
        .find(|n| n.parents.is_empty())
        .unwrap()
        .key
        .clone();
    let found = reconcile::reconcile_node(&w.ctx, Some(&w.pipeline), &key)
        .await
        .unwrap();
    assert!(
        found
            .iter()
            .any(|f| f.finding == "space_child_unknown" && f.outcome == Outcome::Reported),
        "{found:?}"
    );
    assert!(
        w.state
            .findings()
            .iter()
            .any(|f| f.finding == "node_state" && f.outcome == Outcome::Fixed)
    );

    let cmd = stroma_matrix::dm_commands::parse("!tree", w.pipeline.catalog()).unwrap();
    let tree = stroma_matrix::dm_commands::run(&w.ctx, &w.pipeline, &alice, cmd)
        .await
        .unwrap();
    assert!(tree.html.contains("https://matrix.to/#/"), "{tree:?}");
    let cmd = stroma_matrix::dm_commands::parse("!help", w.pipeline.catalog()).unwrap();
    let help = stroma_matrix::dm_commands::run(&w.ctx, &w.pipeline, &alice, cmd)
        .await
        .unwrap();
    assert!(help.body.contains("space.move"));
    // A structured request in this unencrypted room is never run: answered, with the way to the encrypted room.
    let key = stroma_graph::ns::event_type("request.v1");
    let mut structured = msg("space.create");
    structured["content"][key.as_str()] = json!({"id": "r1", "action": "space.create", "input": {"name": "X", "kind": "organization"}});
    assert_eq!(
        inbound.handle(&structured).await.unwrap(),
        "structured request in the clear: refused"
    );
    let answer = w.fake.sent_to(&dm).last().unwrap().2.clone();
    let resp = &answer[stroma_graph::ns::event_type("response.v1").as_str()];
    assert_eq!(resp["request_id"], "r1", "{answer}");
    assert_eq!(resp["code"], "unencrypted", "{answer}");
    assert!(answer["body"].as_str().unwrap().contains("command center"));
    assert_eq!(w.ctx.matrix.me().as_str(), "@stroma:example.org");
}

/// oz-stroma-01: a room the core account made (Stroma's account, at the template
/// of Organyzm: people at 100, a restricted join rule), imported as created, is
/// rewritten as one Stroma created; `users` comes from the model (D69).
#[tokio::test]
async fn an_imported_room_created_by_stroma_gets_its_levels_from_the_model() {
    use std::collections::BTreeMap;
    use stroma_graph::import::{CheckCtx, ImportFile, WriteCtx, check, plan, write_nodes};
    use stroma_graph::ports::store::GraphStore;
    use stroma_graph::{RoomId, RoomOrigin};

    let w = world();
    let me = "@stroma:example.org";
    let room = w.fake.create_as(me, true, "Org (before)");
    w.fake
        .set_state_as(
            me,
            &room,
            "m.room.power_levels",
            "",
            json!({"users": {ALICE: 100, BOB: 100}, "users_default": 0, "state_default": 100,
                   "invite": 100, "kick": 100, "ban": 100, "redact": 100, "events_default": 0}),
        )
        .unwrap();
    w.fake
        .set_state_as(
            me,
            &room,
            "m.room.join_rules",
            "",
            json!({"join_rule": "restricted", "allow": []}),
        )
        .unwrap();
    let facts = stroma_matrix::adopt::room_facts(
        w.ctx.matrix.as_ref(),
        &RoomId::parse(&room).unwrap(),
        false,
    )
    .await
    .unwrap();
    assert_eq!(facts.origin, RoomOrigin::Created, "{facts:?}");
    let human = w.fake.create_as(ALICE, true, "Alice's");
    let other = stroma_matrix::adopt::room_facts(
        w.ctx.matrix.as_ref(),
        &RoomId::parse(&human).unwrap(),
        false,
    )
    .await
    .unwrap();
    assert_eq!(other.origin, RoomOrigin::Adopted);

    let file: ImportFile = serde_json::from_value(json!({"format": "stroma.import.v1", "nodes": [
        {"id": "orgiu01", "name": "Org", "kind": "organization", "room": room, "roles": {ALICE: "owner"}}
    ]}))
    .unwrap();
    let kinds =
        stroma_graph::KindSet::from_yaml(include_str!("../../../kinds/organyzm.yaml")).unwrap();
    let ctx = CheckCtx {
        roles: ["owner".to_owned()].into(),
        owner_role: "owner".into(),
        capabilities: BTreeMap::new(),
    };
    let f = check(&file, &kinds, &ctx).unwrap();
    let mut tx = w.store.begin().await.unwrap();
    let planned = plan(tx.as_mut(), &f, &kinds).await.unwrap();
    let by_index = planned.into_iter().map(|p| (p.index, p)).collect();
    let origins = BTreeMap::from([(RoomId::parse(&room).unwrap(), facts.origin)]);
    let actor = Actor::person(UserId::parse(me).unwrap());
    let mut keys = stroma_graph::actions::SeqKeys(7);
    let mut wctx = WriteCtx {
        actor: &actor,
        call_id: "import",
        now_ms: 1,
        kinds: &kinds,
        keys: &mut keys,
        origins: &origins,
    };
    let written = write_nodes(tx.as_mut(), &f, &f.groups[0], &by_index, &mut wctx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(written.rooms_created, 1);
    w.settle().await;

    let pl = w.fake.state_of(&room, "m.room.power_levels", "").unwrap();
    assert_eq!(
        pl["users"],
        json!({ALICE: 50}),
        "users from the model: {pl}"
    );
    assert_eq!(pl["invite"], 50);
    assert_eq!(
        w.fake.state_of(&room, "m.room.join_rules", "").unwrap()["join_rule"],
        "invite"
    );
    assert_eq!(
        w.fake.state_of(&room, &node_type(), "").unwrap()["origin"],
        "created"
    );
    // Reconciled again: nothing left to correct.
    let key = written.keys[&0].clone();
    let findings = reconcile::reconcile_node(&w.ctx, None, &key).await.unwrap();
    assert!(findings.is_empty(), "{findings:?}");
}
