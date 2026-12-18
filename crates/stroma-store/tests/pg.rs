// SPDX-License-Identifier: AGPL-3.0-or-later
//! Postgres store tests. Run against the Postgres service of the CI
//! (STROMA_TEST_DATABASE_URL); skipped locally when it is not set.

mod common;

use std::sync::Arc;

use common::{Keys, alice, any_kinds, assert_ancestors_consistent, fresh_store, run};
use serde_json::json;
use stroma_graph::actions::{ActionError, attach_room};
use stroma_graph::ports::store::{CallStatus, ChangeFeed, FeedStart, GraphStore, JournalEntry};
use stroma_graph::{
    ChangeEvent, Hydration, KindSet, NodeKey, NodeRef, RoomId, RoomOrigin, SlugMatch, UserId,
};
use stroma_store::PgStore;

fn code(e: ActionError) -> &'static str {
    match e {
        ActionError::Rule(r) => r.code(),
        other => panic!("expected a rule violation, got {other:?}"),
    }
}

#[tokio::test]
async fn nodes_edges_and_ancestors_follow_every_action() {
    let Some(store) = fresh_store().await else {
        return;
    };
    let kinds = any_kinds();
    let mut keys = Keys(0);
    let k = &mut keys;
    let r = create(&store, &kinds, k, "Root", None).await;
    let a = create(&store, &kinds, k, "A", Some(&r)).await;
    let b = create(&store, &kinds, k, "B", Some(&r)).await;
    let x = create(&store, &kinds, k, "X", Some(&a)).await;
    let y = create(&store, &kinds, k, "Y", Some(&x)).await;

    run(
        &store,
        &kinds,
        k,
        "space.add_parent",
        json!({"node": x.as_str(), "parent": b.as_str()}),
    )
    .await
    .unwrap();
    assert_ancestors_consistent(&store).await;
    {
        let mut tx = store.begin().await.unwrap();
        assert_eq!(
            tx.node(&x).await.unwrap().unwrap().parents,
            vec![a.clone(), b.clone()]
        );
        assert!(tx.is_ancestor(&r, &y).await.unwrap());
        assert_eq!(
            tx.ancestors(&y).await.unwrap(),
            [r.clone(), a.clone(), b.clone(), x.clone()].into()
        );
    }
    let c = run(
        &store,
        &kinds,
        k,
        "space.create",
        json!({"name": "C", "kind": "n", "parent": r.as_str()}),
    )
    .await
    .unwrap()
    .node
    .key;
    run(
        &store,
        &kinds,
        k,
        "space.move",
        json!({"node": x.as_str(), "from": a.as_str(), "to": c.as_str()}),
    )
    .await
    .unwrap();
    assert_ancestors_consistent(&store).await;
    {
        let mut tx = store.begin().await.unwrap();
        assert_eq!(
            tx.node(&x).await.unwrap().unwrap().parents,
            vec![c.clone(), b.clone()],
            "carrier position kept"
        );
    }
    run(
        &store,
        &kinds,
        k,
        "space.remove_parent",
        json!({"node": x.as_str(), "parent": b.as_str()}),
    )
    .await
    .unwrap();
    assert_ancestors_consistent(&store).await;
    assert_eq!(
        code(
            run(
                &store,
                &kinds,
                k,
                "space.move",
                json!({"node": r.as_str(), "to": y.as_str()})
            )
            .await
            .unwrap_err()
        ),
        "cycle"
    );
    assert_eq!(
        code(
            run(
                &store,
                &kinds,
                k,
                "space.remove_parent",
                json!({"node": x.as_str(), "parent": c.as_str()})
            )
            .await
            .unwrap_err()
        ),
        "last_parent"
    );
    run(
        &store,
        &kinds,
        k,
        "space.move",
        json!({"node": x.as_str(), "to": null}),
    )
    .await
    .unwrap();
    assert_ancestors_consistent(&store).await;
    run(
        &store,
        &kinds,
        k,
        "space.move",
        json!({"node": x.as_str(), "to": a.as_str()}),
    )
    .await
    .unwrap();
    assert_ancestors_consistent(&store).await;

    // Archive and restore.
    run(
        &store,
        &kinds,
        k,
        "space.archive",
        json!({"node": a.as_str()}),
    )
    .await
    .unwrap();
    assert_eq!(
        code(
            run(
                &store,
                &kinds,
                k,
                "space.rename",
                json!({"node": y.as_str(), "name": "Z"})
            )
            .await
            .unwrap_err()
        ),
        "ancestor_archived"
    );
    run(
        &store,
        &kinds,
        k,
        "space.restore",
        json!({"node": a.as_str()}),
    )
    .await
    .unwrap();
    run(
        &store,
        &kinds,
        k,
        "space.rename",
        json!({"node": y.as_str(), "name": "Z"}),
    )
    .await
    .unwrap();

    // A rule failure leaves nothing behind.
    let before = outbox_len(&store).await;
    assert!(
        run(
            &store,
            &kinds,
            k,
            "space.add_parent",
            json!({"node": a.as_str(), "parent": y.as_str()})
        )
        .await
        .is_err()
    );
    assert_eq!(outbox_len(&store).await, before);
}

async fn create(
    store: &PgStore,
    kinds: &KindSet,
    keys: &mut Keys,
    name: &str,
    parent: Option<&NodeKey>,
) -> NodeKey {
    let mut input = json!({"name": name, "kind": "n"});
    if let Some(p) = parent {
        input["parent"] = json!(p.as_str());
    }
    run(store, kinds, keys, "space.create", input)
        .await
        .unwrap()
        .node
        .key
}

async fn outbox_len(store: &PgStore) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM outbox")
        .fetch_one(store.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn random_operations_keep_the_ancestors_table_exact() {
    let Some(store) = fresh_store().await else {
        return;
    };
    let kinds = any_kinds();
    let mut keys = Keys(1000);
    let mut nodes: Vec<NodeKey> = Vec::new();
    // Deterministic pseudo-random sequence (no external dependency).
    let mut seed: u64 = 0x5eed;
    let mut next = |n: usize| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((seed >> 33) as usize) % n.max(1)
    };
    let (mut ok, mut refused) = (0, 0);
    for step in 0..300 {
        let choice = if nodes.len() < 5 { 0 } else { next(10) };
        let pick = |i: usize| nodes[i % nodes.len()].clone();
        let res = match choice {
            0..=3 => {
                let mut input = json!({"name": format!("n{step}"), "kind": "n"});
                if !nodes.is_empty() && next(10) > 0 {
                    input["parent"] = json!(pick(next(nodes.len())).as_str());
                }
                run(&store, &kinds, &mut keys, "space.create", input)
                    .await
                    .map(|d| nodes.push(d.node.key))
            }
            4 | 5 => {
                let (n, p) = (pick(next(nodes.len())), pick(next(nodes.len())));
                run(
                    &store,
                    &kinds,
                    &mut keys,
                    "space.add_parent",
                    json!({"node": n.as_str(), "parent": p.as_str()}),
                )
                .await
                .map(drop)
            }
            6 => {
                let (n, p) = (pick(next(nodes.len())), pick(next(nodes.len())));
                run(
                    &store,
                    &kinds,
                    &mut keys,
                    "space.remove_parent",
                    json!({"node": n.as_str(), "parent": p.as_str()}),
                )
                .await
                .map(drop)
            }
            _ => {
                let (n, t) = (pick(next(nodes.len())), pick(next(nodes.len())));
                run(
                    &store,
                    &kinds,
                    &mut keys,
                    "space.move",
                    json!({"node": n.as_str(), "to": t.as_str()}),
                )
                .await
                .map(drop)
            }
        };
        match res {
            Ok(()) => ok += 1,
            Err(ActionError::Rule(_)) => refused += 1,
            Err(e) => panic!("step {step}: {e}"),
        }
        if step % 50 == 49 {
            assert_ancestors_consistent(&store).await;
        }
    }
    assert_ancestors_consistent(&store).await;
    eprintln!("random operations: {ok} done, {refused} refused by a rule");
    assert!(ok > 150);
}

#[tokio::test]
async fn two_crossing_moves_never_close_a_cycle() {
    let Some(store) = fresh_store().await else {
        return;
    };
    let store = Arc::new(store);
    let kinds = Arc::new(any_kinds());
    let mut keys = Keys(5000);
    let mut one_won = 0;
    for round in 0..20 {
        let r = run(
            &store,
            &kinds,
            &mut keys,
            "space.create",
            json!({"name": format!("R{round}"), "kind": "n"}),
        )
        .await
        .unwrap()
        .node
        .key;
        let a = run(
            &store,
            &kinds,
            &mut keys,
            "space.create",
            json!({"name": "A", "kind": "n", "parent": r.as_str()}),
        )
        .await
        .unwrap()
        .node
        .key;
        let b = run(
            &store,
            &kinds,
            &mut keys,
            "space.create",
            json!({"name": "B", "kind": "n", "parent": r.as_str()}),
        )
        .await
        .unwrap()
        .node
        .key;
        let spawn = |node: NodeKey, to: NodeKey, base: u64| {
            let (store, kinds) = (store.clone(), kinds.clone());
            tokio::spawn(async move {
                let mut keys = Keys(base);
                run(
                    &store,
                    &kinds,
                    &mut keys,
                    "space.move",
                    json!({"node": node.as_str(), "to": to.as_str()}),
                )
                .await
            })
        };
        let t1 = spawn(a.clone(), b.clone(), 900_000 + round * 10);
        let t2 = spawn(b.clone(), a.clone(), 950_000 + round * 10);
        let (r1, r2) = (t1.await.unwrap(), t2.await.unwrap());
        let wins = [&r1, &r2].iter().filter(|r| r.is_ok()).count();
        assert_eq!(wins, 1, "round {round}: {r1:?} / {r2:?}");
        for r in [r1, r2] {
            if let Err(e) = r {
                assert_eq!(code(e), "cycle");
            }
        }
        one_won += 1;
    }
    assert_eq!(one_won, 20);
    assert_ancestors_consistent(&store).await;
}

#[tokio::test]
async fn former_slugs_rooms_kind_sets_and_journal() {
    let Some(store) = fresh_store().await else {
        return;
    };
    let kinds = any_kinds();
    let mut keys = Keys(7000);
    let done = run(
        &store,
        &kinds,
        &mut keys,
        "space.create",
        json!({"name": "Dupont Bakery", "kind": "n"}),
    )
    .await
    .unwrap();
    let old = done.node.clone();
    run(
        &store,
        &kinds,
        &mut keys,
        "space.rename",
        json!({"node": old.to_string(), "name": "Boulangerie"}),
    )
    .await
    .unwrap();
    let mut tx = store.begin().await.unwrap();
    let former = tx
        .resolve(&NodeRef::Id(old.clone()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(former.slug, SlugMatch::Former);
    assert_eq!(former.canonical.slug.as_str(), "boulangerie");
    let unknown = tx
        .resolve(&NodeRef::parse(&format!("other~{}", old.key)).unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(unknown.slug, SlugMatch::Unknown);
    assert!(
        tx.resolve(&NodeRef::Key(NodeKey::from_entropy(424242)))
            .await
            .unwrap()
            .is_none()
    );

    // The projection attaches a room.
    let room = RoomId::parse("!abc123").unwrap();
    let node = attach_room(tx.as_mut(), &old.key, room.clone(), RoomOrigin::Created, 0)
        .await
        .unwrap();
    assert_eq!(
        node.hydration,
        Hydration::Ready {
            room_id: room.clone(),
            origin: RoomOrigin::Created
        }
    );
    let reread = tx.node(&old.key).await.unwrap().unwrap();
    assert_eq!(reread.hydration, node.hydration);
    assert_eq!(reread.version, 3);

    tx.journal(&JournalEntry {
        call_id: "c1".into(),
        action: "space.archive".into(),
        actor: alice(),
        input: json!({"node": old.key.as_str()}),
        status: CallStatus::Held,
        reason: Some("approval".into()),
        output: None,
        at_ms: 1,
        parent_call: None,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM action_calls WHERE call_id = 'c1'")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(status, "held");

    let org = KindSet::from_yaml(include_str!("../../../kinds/organyzm.yaml")).unwrap();
    store.save_kind_set(&kinds, true).await.unwrap();
    store.save_kind_set(&org, true).await.unwrap();
    assert_eq!(store.active_kind_set().await.unwrap().unwrap(), org);
    store.save_kind_set(&kinds, false).await.unwrap();
    assert_eq!(
        store.active_kind_set().await.unwrap().unwrap().name,
        "organyzm"
    );
}

#[tokio::test]
async fn outbox_cursors_per_subscriber_and_replay() {
    let Some(store) = fresh_store().await else {
        return;
    };
    let kinds = any_kinds();
    let mut keys = Keys(8000);
    assert_eq!(
        store
            .subscribe("projection", FeedStart::Beginning)
            .await
            .unwrap(),
        0
    );
    let r = run(
        &store,
        &kinds,
        &mut keys,
        "space.create",
        json!({"name": "R", "kind": "n"}),
    )
    .await
    .unwrap()
    .node
    .key;
    assert_eq!(store.subscribe("authz", FeedStart::Now).await.unwrap(), 1);
    run(
        &store,
        &kinds,
        &mut keys,
        "space.create",
        json!({"name": "A", "kind": "n", "parent": r.as_str()}),
    )
    .await
    .unwrap();
    run(
        &store,
        &kinds,
        &mut keys,
        "space.hydrate",
        json!({"node": r.as_str()}),
    )
    .await
    .unwrap();

    let p = store.poll("projection", 10).await.unwrap();
    assert_eq!(p.iter().map(|i| i.seq).collect::<Vec<_>>(), vec![1, 2, 3]);
    assert!(matches!(p[0].change.event, ChangeEvent::NodeCreated { .. }));
    assert!(matches!(
        p[2].change.event,
        ChangeEvent::HydrationRequested { .. }
    ));
    assert_eq!(p[0].change.call_id.as_deref(), Some("pg-test"));
    assert_eq!(store.poll("authz", 10).await.unwrap().len(), 2);

    store.ack("projection", 2).await.unwrap();
    store.ack("projection", 1).await.unwrap(); // never backward
    assert_eq!(store.poll("projection", 10).await.unwrap().len(), 1);
    // Restart: a subscriber resumes at its cursor.
    assert_eq!(
        store
            .subscribe("projection", FeedStart::Beginning)
            .await
            .unwrap(),
        2
    );
    store.rewind("projection", 0).await.unwrap();
    assert_eq!(store.poll("projection", 2).await.unwrap().len(), 2);
    assert!(store.poll("nobody", 1).await.is_err());
    assert!(store.ack("nobody", 1).await.is_err());
}

#[tokio::test]
async fn reads_for_the_projection_and_adoption() {
    let Some(store) = fresh_store().await else {
        return;
    };
    let kinds = any_kinds();
    let mut keys = Keys(700);
    let k = &mut keys;
    let r = create(&store, &kinds, k, "Root", None).await;
    let a = create(&store, &kinds, k, "A", Some(&r)).await;
    let b = create(&store, &kinds, k, "B", Some(&a)).await;
    let adopted = run(
        &store,
        &kinds,
        k,
        "space.adopt",
        json!({"room": "!old:other.example", "name": "Old", "kind": "n", "parent": a.as_str()}),
    )
    .await
    .unwrap();
    assert_eq!(adopted.changes.len(), 2, "created, then its room attached");
    assert!(matches!(
        adopted.changes[1],
        ChangeEvent::RoomAttached {
            origin: RoomOrigin::Adopted,
            ..
        }
    ));
    let again = run(
        &store,
        &kinds,
        k,
        "space.adopt",
        json!({"room": "!old:other.example", "name": "Again", "kind": "n"}),
    )
    .await
    .unwrap_err();
    assert_eq!(code(again), "room_taken");
    let mut tx = store.begin().await.unwrap();
    let roots: Vec<NodeKey> = tx
        .roots()
        .await
        .unwrap()
        .into_iter()
        .map(|n| n.key)
        .collect();
    assert_eq!(roots, vec![r.clone()]);
    let below: Vec<NodeKey> = tx
        .nodes_below(&r)
        .await
        .unwrap()
        .into_iter()
        .map(|n| n.key)
        .collect();
    assert_eq!(below.len(), 3);
    assert!(below.contains(&b));
    let room = RoomId::parse("!old:other.example").unwrap();
    let n = tx.node_by_room(&room).await.unwrap().unwrap();
    assert_eq!(n.parents, vec![a.clone()]);
    assert!(matches!(
        n.hydration,
        Hydration::Ready {
            origin: RoomOrigin::Adopted,
            ..
        }
    ));
    assert_eq!(tx.hydrated().await.unwrap().len(), 1);
    tx.rollback().await.unwrap();
    // The inbox (0008) and the Matrix tables (0009) exist.
    for t in [
        "appservice_txn",
        "appservice_event",
        "command_rooms",
        "reconcile_findings",
    ] {
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM information_schema.tables WHERE table_name = $1",
        )
        .bind(t)
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(n, 1, "{t}");
    }
}

#[tokio::test]
async fn held_calls_their_history_and_solicitations() {
    use stroma_graph::ports::held::{Approver, HeldCall, HeldEvent, HeldState, Solicitation};
    use stroma_graph::{IdentityTrust, UserId};
    let Some(store) = fresh_store().await else {
        return;
    };
    let bob = UserId::parse("@bob:other.example").unwrap();
    let held = HeldCall {
        call_id: "c-held".into(),
        action: "space.archive".into(),
        actor: stroma_graph::Actor::person(bob.clone()).from_device("B1", IdentityTrust::Verified),
        input: json!({"node": "k3x9a2"}),
        node: Some(NodeKey::parse("k3x9a2").unwrap()),
        by: Approver::Permission("manage".into()),
        reason: "waits".into(),
        state: HeldState::Pending,
        held_at_ms: 1_000,
        expires_at_ms: 2_000,
        decided_by: None,
        decided_at_ms: None,
        note: None,
        output: None,
        flow: "stroma/default/approval".into(),
        flow_state: json!({}),
        updated_at_ms: 1_000,
        level: Default::default(),
    };
    let mut entry = JournalEntry {
        call_id: "c-held".into(),
        action: "space.archive".into(),
        actor: held.actor.clone(),
        input: held.input.clone(),
        status: CallStatus::Held,
        reason: Some("waits".into()),
        output: None,
        at_ms: 1_000,
        parent_call: None,
    };
    let mut tx = store.begin().await.unwrap();
    tx.journal(&entry).await.unwrap();
    tx.insert_held(&held).await.unwrap();
    tx.held_event(&HeldEvent {
        call_id: "c-held".into(),
        at_ms: 1_000,
        event: "held".into(),
        by: Some(bob.to_string()),
        detail: None,
    })
    .await
    .unwrap();
    tx.add_solicitation(&Solicitation {
        event_id: "$ask".into(),
        call_id: "c-held".into(),
        user: UserId::parse("@alice:acme.example").unwrap(),
        room_id: "!room:acme.example".into(),
        at_ms: 1_100,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert!(tx.insert_held(&held).await.is_err(), "a call is held once");
    tx.rollback().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let mut h = tx.held("c-held").await.unwrap().unwrap();
    assert_eq!(h, held);
    assert_eq!(
        tx.call_status("c-held").await.unwrap(),
        Some(CallStatus::Held)
    );
    assert_eq!(tx.call_status("nope").await.unwrap(), None);
    h.state = HeldState::Approved;
    h.decided_by = Some(
        stroma_graph::Actor::person(UserId::parse("@alice:acme.example").unwrap())
            .from_device("A1", IdentityTrust::Verified),
    );
    h.decided_at_ms = Some(1_500);
    h.flow_state = json!({"step": 1});
    h.updated_at_ms = 1_500;
    tx.update_held(&h).await.unwrap();
    entry.status = CallStatus::Done;
    tx.journal(&entry).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.held("c-held").await.unwrap().unwrap(), h);
    assert_eq!(
        tx.call_status("c-held").await.unwrap(),
        Some(CallStatus::Done)
    );
    let pending = tx.held_calls(&[HeldState::Pending], 0, 10).await.unwrap();
    assert!(pending.is_empty());
    let open = tx
        .held_calls(&[HeldState::Approved, HeldState::Running], 0, 10)
        .await
        .unwrap();
    assert_eq!(open.len(), 1);
    assert!(
        tx.held_calls(&[HeldState::Approved], 1_501, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(tx.held_events("c-held").await.unwrap().len(), 1);
    let s = tx.solicitation("$ask").await.unwrap().unwrap();
    assert_eq!(s.call_id, "c-held");
    let alice = UserId::parse("@alice:acme.example").unwrap();
    assert_eq!(tx.solicitations_of(&alice, 10).await.unwrap(), vec![s]);
    assert!(tx.solicitation("$other").await.unwrap().is_none());
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn a_persons_calls_newest_first() {
    let Some(store) = fresh_store().await else {
        return;
    };
    let entry = |id: &str, at: i64, user: &str| {
        let mut actor = alice();
        actor.user = UserId::parse(user).unwrap();
        JournalEntry {
            call_id: id.into(),
            action: "space.create".into(),
            actor,
            input: json!({ "name": id }),
            status: CallStatus::Done,
            reason: None,
            output: Some(json!({ "at": at })),
            at_ms: at,
            parent_call: None,
        }
    };
    let me = alice().user.to_string();
    let mut tx = store.begin().await.unwrap();
    for (id, at) in [("a1", 10), ("a2", 11), ("a3", 12), ("a0", 11)] {
        tx.journal(&entry(id, at, &me)).await.unwrap();
    }
    tx.journal(&entry("b1", 20, "@bob:other.example"))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    let ids = |v: Vec<JournalEntry>| v.into_iter().map(|e| e.call_id).collect::<Vec<_>>();
    let all = tx.calls_of(&alice().user, None, 10).await.unwrap();
    assert_eq!(ids(all), ["a3", "a2", "a0", "a1"]);
    let next = tx
        .calls_of(&alice().user, Some((11, "a2".into())), 2)
        .await
        .unwrap();
    assert_eq!(ids(next), ["a0", "a1"]);
    let one = tx.call("a2").await.unwrap().unwrap();
    assert_eq!(one.actor, alice());
    assert_eq!(one.output, Some(json!({ "at": 11 })));
    assert!(tx.call("nope").await.unwrap().is_none());
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn rebuild_finds_and_fixes_the_ancestors_table() {
    let Some(store) = fresh_store().await else {
        return;
    };
    let kinds = any_kinds();
    let mut keys = Keys(0);
    let k = &mut keys;
    let r = create(&store, &kinds, k, "Root", None).await;
    let a = create(&store, &kinds, k, "A", Some(&r)).await;
    let b = create(&store, &kinds, k, "B", Some(&a)).await;
    let rebuild = |fix| stroma_store::rebuild::ancestors_table(&store, fix);
    let clean = rebuild(false).await.unwrap();
    assert_eq!((clean.differences(), clean.rows, clean.edges), (0, 3, 2));
    sqlx::query("DELETE FROM ancestors WHERE node = $1 AND ancestor = $2")
        .bind(b.as_str())
        .bind(r.as_str())
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE ancestors SET paths = 5 WHERE node = $1")
        .bind(a.as_str())
        .execute(store.pool())
        .await
        .unwrap();
    let found = rebuild(false).await.unwrap();
    assert_eq!(
        (found.missing.len(), found.extra.len(), found.fixed),
        (2, 1, false)
    );
    assert!(rebuild(true).await.unwrap().fixed);
    assert_eq!(rebuild(false).await.unwrap().differences(), 0);
    assert_ancestors_consistent(&store).await;
}
