// SPDX-License-Identifier: AGPL-3.0-or-later
//! The built-in space.* actions on the in-memory store.

mod common;

use common::{World, any_kinds, org_kinds};
use serde_json::json;
use stroma_graph::actions::ActionError;
use stroma_graph::ancestors::Closure;
use stroma_graph::{ChangeEvent, Hydration, RuleViolation};

fn rule(e: ActionError) -> &'static str {
    match e {
        ActionError::Rule(r) => r.code(),
        other => panic!("expected a rule violation, got {other:?}"),
    }
}

#[test]
fn acme_tree_with_kinds_and_rooms_only_where_needed() {
    let mut w = World::new(org_kinds());
    let acme = w.create("Acme", "organization", None);
    let clients = w.create("Clients", "folder", Some(&acme));
    let dupont = w.create("Dupont", "project", Some(&clients));
    let maquettes = w.create("Maquettes", "deliverable", Some(&dupont));
    let header = w.create("Corriger le header", "task", Some(&maquettes));

    let hydration = |w: &World, k| w.store.node(k).unwrap().hydration;
    assert_eq!(hydration(&w, &acme), Hydration::Requested);
    assert_eq!(hydration(&w, &clients), Hydration::Dormant);
    assert_eq!(hydration(&w, &dupont), Hydration::Requested);
    assert_eq!(hydration(&w, &maquettes), Hydration::Dormant);
    assert_eq!(hydration(&w, &header), Hydration::Dormant);

    let node = w.store.node(&header).unwrap();
    assert_eq!(node.slug.as_str(), "corriger-le-header");
    assert_eq!(node.parents, vec![maquettes.clone()]);

    // Open the task: a room is requested; a folder never gets one.
    let done = w
        .run("space.hydrate", json!({"node": header.as_str()}))
        .unwrap();
    assert!(matches!(
        done.changes[..],
        [ChangeEvent::HydrationRequested { .. }]
    ));
    assert_eq!(
        rule(
            w.run("space.hydrate", json!({"node": clients.as_str()}))
                .unwrap_err()
        ),
        "not_hydratable"
    );

    // Kinds: a project under a task, or a task at the top level, are refused.
    assert_eq!(
        rule(
            w.run(
                "space.create",
                json!({"name": "X", "kind": "project", "parent": header.as_str()})
            )
            .unwrap_err()
        ),
        "kind_not_allowed"
    );
    assert_eq!(
        rule(
            w.run("space.create", json!({"name": "X", "kind": "task"}))
                .unwrap_err()
        ),
        "not_root_kind"
    );
    assert_eq!(
        rule(
            w.run("space.create", json!({"name": "X", "kind": "nope"}))
                .unwrap_err()
        ),
        "unknown_kind"
    );
}

#[test]
fn move_keeps_ids_and_reports_gained_and_lost_ancestors() {
    let mut w = World::new(org_kinds());
    let acme = w.create("Acme", "organization", None);
    let other = w.create("Other", "organization", None);
    let clients = w.create("Clients", "folder", Some(&acme));
    let dupont = w.create("Dupont", "project", Some(&clients));
    let task = w.create("Task", "task", Some(&dupont));
    let before = w.store.node(&dupont).unwrap();

    let done = w
        .run(
            "space.move",
            json!({"node": dupont.as_str(), "to": other.as_str()}),
        )
        .unwrap();
    match &done.changes[..] {
        [
            ChangeEvent::NodeMoved {
                from,
                to,
                gained,
                lost,
                subtree,
                ..
            },
        ] => {
            assert_eq!(from.as_ref(), Some(&clients));
            assert_eq!(to.as_ref(), Some(&other));
            assert_eq!(gained, &vec![other.clone()]);
            let mut expected_lost = vec![acme.clone(), clients.clone()];
            expected_lost.sort();
            assert_eq!(lost, &expected_lost);
            assert_eq!(*subtree, 1);
        }
        other => panic!("{other:?}"),
    }
    let after = w.store.node(&dupont).unwrap();
    assert_eq!(after.key, before.key);
    assert_eq!(after.slug, before.slug);
    assert!(w.store.closure().is_ancestor(&other, &task));
    assert!(!w.store.closure().is_ancestor(&acme, &task));

    // Cycle: Other cannot go under the task below it.
    assert_eq!(
        rule(
            w.run(
                "space.move",
                json!({"node": other.as_str(), "to": task.as_str()})
            )
            .unwrap_err()
        ),
        "cycle"
    );
    // Nor under itself.
    assert_eq!(
        rule(
            w.run(
                "space.add_parent",
                json!({"node": other.as_str(), "parent": other.as_str()})
            )
            .unwrap_err()
        ),
        "cycle"
    );
    // Same place: nothing happens.
    assert!(
        w.run(
            "space.move",
            json!({"node": dupont.as_str(), "to": other.as_str()})
        )
        .unwrap()
        .changes
        .is_empty()
    );
}

#[test]
fn several_parents() {
    let mut w = World::new(any_kinds());
    let r = w.create("R", "n", None);
    let a = w.create("A", "n", Some(&r));
    let b = w.create("B", "n", Some(&r));
    let x = w.create("X", "n", Some(&a));
    let y = w.create("Y", "n", Some(&x));

    w.run(
        "space.add_parent",
        json!({"node": x.as_str(), "parent": b.as_str()}),
    )
    .unwrap();
    assert_eq!(
        w.store.node(&x).unwrap().parents,
        vec![a.clone(), b.clone()]
    );
    assert_eq!(w.store.closure().paths(&y, &r), 2);
    assert_eq!(
        rule(
            w.run(
                "space.add_parent",
                json!({"node": x.as_str(), "parent": b.as_str()})
            )
            .unwrap_err()
        ),
        "already_parent"
    );

    // A move must say which parent it leaves; the carrier keeps its position.
    assert_eq!(
        rule(
            w.run("space.move", json!({"node": x.as_str(), "to": r.as_str()}))
                .unwrap_err()
        ),
        "ambiguous_source"
    );
    let c = w.create("C", "n", Some(&r));
    w.run(
        "space.move",
        json!({"node": x.as_str(), "from": a.as_str(), "to": c.as_str()}),
    )
    .unwrap();
    assert_eq!(
        w.store.node(&x).unwrap().parents,
        vec![c.clone(), b.clone()]
    );

    let done = w
        .run(
            "space.remove_parent",
            json!({"node": x.as_str(), "parent": b.as_str()}),
        )
        .unwrap();
    match &done.changes[..] {
        // R is still reached through C: only B is lost.
        [ChangeEvent::ParentRemoved { lost, .. }] => assert_eq!(lost, &vec![b.clone()]),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        rule(
            w.run(
                "space.remove_parent",
                json!({"node": x.as_str(), "parent": c.as_str()})
            )
            .unwrap_err()
        ),
        "last_parent"
    );
    assert_eq!(
        rule(
            w.run(
                "space.remove_parent",
                json!({"node": x.as_str(), "parent": b.as_str()})
            )
            .unwrap_err()
        ),
        "not_a_parent"
    );
    assert_eq!(Closure::recompute(&w.store.parents()), w.store.closure());

    // To the top level, then back.
    w.run("space.move", json!({"node": x.as_str(), "to": null}))
        .unwrap();
    assert!(w.store.node(&x).unwrap().parents.is_empty());
    assert!(w.store.closure().ancestors(&y) == [x.clone()].into());
    w.run("space.move", json!({"node": x.as_str(), "to": a.as_str()}))
        .unwrap();
    assert_eq!(Closure::recompute(&w.store.parents()), w.store.closure());
}

#[test]
fn archive_a_subtree_and_restore_it() {
    let mut w = World::new(any_kinds());
    let r = w.create("R", "n", None);
    let a = w.create("A", "n", Some(&r));
    let b = w.create("B", "n", Some(&a));
    let c = w.create("C", "n", Some(&b));

    let done = w.run("space.archive", json!({"node": a.as_str()})).unwrap();
    match &done.changes[..] {
        [ChangeEvent::NodeArchived { subtree, .. }] => assert_eq!(subtree.len(), 2),
        other => panic!("{other:?}"),
    }
    assert!(
        w.run("space.archive", json!({"node": a.as_str()}))
            .unwrap()
            .changes
            .is_empty()
    );
    // Nothing is written below an archived space.
    assert_eq!(
        rule(
            w.run(
                "space.create",
                json!({"name": "D", "kind": "n", "parent": c.as_str()})
            )
            .unwrap_err()
        ),
        "ancestor_archived"
    );
    assert_eq!(
        rule(
            w.run("space.rename", json!({"node": b.as_str(), "name": "BB"}))
                .unwrap_err()
        ),
        "ancestor_archived"
    );
    assert_eq!(
        rule(
            w.run("space.archive", json!({"node": b.as_str()}))
                .unwrap_err()
        ),
        "ancestor_archived"
    );
    assert_eq!(
        rule(
            w.run("space.move", json!({"node": r.as_str(), "to": c.as_str()}))
                .unwrap_err()
        ),
        "ancestor_archived"
    );
    assert_eq!(
        rule(
            w.run("space.restore", json!({"node": b.as_str()}))
                .unwrap_err()
        ),
        "ancestor_archived"
    );
    w.run("space.restore", json!({"node": a.as_str()})).unwrap();
    w.run("space.rename", json!({"node": b.as_str(), "name": "BB"}))
        .unwrap();
    assert!(
        w.run("space.restore", json!({"node": a.as_str()}))
            .unwrap()
            .changes
            .is_empty()
    );
}

#[test]
fn rename_keeps_key_and_former_slugs_resolve() {
    use stroma_graph::ports::store::GraphStore;
    use stroma_graph::{NodeRef, SlugMatch};

    let mut w = World::new(any_kinds());
    let r = w.create("Dupont Bakery", "n", None);
    let old = w.store.node(&r).unwrap().id();
    assert_eq!(old.slug.as_str(), "dupont-bakery");
    let done = w
        .run(
            "space.rename",
            json!({"node": old.to_string(), "name": "Boulangerie Dupont"}),
        )
        .unwrap();
    assert_eq!(done.node.key, r);
    assert_eq!(done.node.slug.as_str(), "boulangerie-dupont");
    w.run(
        "space.rename",
        json!({"node": r.as_str(), "name": "Boulangerie Dupont SA", "keep_slug": true}),
    )
    .unwrap();
    assert_eq!(
        w.store.node(&r).unwrap().slug.as_str(),
        "boulangerie-dupont"
    );

    let resolved = common::block_on(async {
        let mut tx = w.store.begin().await.unwrap();
        let a = tx
            .resolve(&NodeRef::Id(old.clone()))
            .await
            .unwrap()
            .unwrap();
        let b = tx
            .resolve(&NodeRef::parse(&format!("nope~{r}")).unwrap())
            .await
            .unwrap()
            .unwrap();
        let c = tx.resolve(&NodeRef::Key(r.clone())).await.unwrap().unwrap();
        (a, b, c)
    });
    assert_eq!(resolved.0.slug, SlugMatch::Former);
    assert_eq!(
        resolved.0.canonical.to_string(),
        format!("boulangerie-dupont~{r}")
    );
    assert_eq!(resolved.1.slug, SlugMatch::Unknown);
    assert_eq!(resolved.2.slug, SlugMatch::Absent);
}

#[test]
fn set_kind_checks_parents_and_children() {
    let mut w = World::new(org_kinds());
    let acme = w.create("Acme", "organization", None);
    let p = w.create("Website", "project", Some(&acme));
    let t = w.create("Homepage", "task", Some(&p));
    let sub = w.create("Copy", "task", Some(&t));

    // A task grows into a deliverable (its sub-task stays allowed).
    let done = w
        .run(
            "space.set_kind",
            json!({"node": t.as_str(), "kind": "deliverable"}),
        )
        .unwrap();
    assert!(matches!(
        done.changes[..],
        [ChangeEvent::KindChanged { .. }]
    ));
    // A deliverable with a task below cannot become... an organization (not allowed under a project).
    assert_eq!(
        rule(
            w.run(
                "space.set_kind",
                json!({"node": t.as_str(), "kind": "organization"})
            )
            .unwrap_err()
        ),
        "kind_not_allowed"
    );
    // A project with a deliverable below cannot become a task.
    assert_eq!(
        rule(
            w.run(
                "space.set_kind",
                json!({"node": p.as_str(), "kind": "task"})
            )
            .unwrap_err()
        ),
        "kind_not_allowed"
    );
    // Becoming a kind with `hydrate: always` asks for a room.
    let done = w.run(
        "space.set_kind",
        json!({"node": sub.as_str(), "kind": "project"}),
    );
    assert!(
        done.is_err(),
        "a project is not allowed under a deliverable"
    );
    let done = w
        .run(
            "space.set_kind",
            json!({"node": t.as_str(), "kind": "project"}),
        )
        .unwrap();
    assert!(matches!(
        done.changes[..],
        [
            ChangeEvent::KindChanged { .. },
            ChangeEvent::HydrationRequested { .. }
        ]
    ));
}

#[test]
fn changes_are_published_with_their_envelope() {
    let mut w = World::new(any_kinds());
    let r = w.create("R", "n", None);
    w.create("A", "n", Some(&r));
    let items = w.store.changes();
    assert_eq!(items.iter().map(|i| i.seq).collect::<Vec<_>>(), vec![1, 2]);
    assert!(
        items
            .iter()
            .all(|i| i.change.v == 1 && i.change.call_id.as_deref() == Some("test"))
    );
    assert_eq!(
        items[0].change.actor.as_ref().unwrap().user.as_str(),
        "@alice:acme.example"
    );
}

#[test]
fn feed_cursors_are_per_subscriber_and_replayable() {
    use stroma_graph::ports::store::{ChangeFeed, FeedStart};

    let mut w = World::new(any_kinds());
    let r = w.create("R", "n", None);
    let store = w.store.clone();
    common::block_on(async {
        assert_eq!(
            store
                .subscribe("projection", FeedStart::Beginning)
                .await
                .unwrap(),
            0
        );
        assert_eq!(store.subscribe("late", FeedStart::Now).await.unwrap(), 1);
    });
    w.create("A", "n", Some(&r));
    common::block_on(async {
        let p = store.poll("projection", 10).await.unwrap();
        assert_eq!(p.len(), 2);
        store.ack("projection", p[0].seq).await.unwrap();
        assert_eq!(store.poll("projection", 10).await.unwrap().len(), 1);
        assert_eq!(store.poll("late", 10).await.unwrap().len(), 1);
        store.rewind("projection", 0).await.unwrap();
        assert_eq!(store.poll("projection", 10).await.unwrap().len(), 2);
        assert!(store.poll("unknown", 10).await.is_err());
    });
}

#[test]
fn errors_name_the_missing_node() {
    let mut w = World::new(any_kinds());
    let e = w
        .run("space.archive", json!({"node": "zzzzzz"}))
        .unwrap_err();
    assert_eq!(e, ActionError::NotFound("zzzzzz".into()));
    let _ = RuleViolation::LastParent(stroma_graph::NodeKey::from_entropy(1)).code();
}

#[test]
fn kinds_that_stay_put_and_kinds_that_are_unique() {
    // oz-stroma-02: an organisation's General is unique, never archived nor moved.
    let kinds = stroma_graph::KindSet::from_yaml(
        "name: t\nversion: 1\nkinds:\n  org: {room: space, hydrate: never, root: true, children: [\"*\"]}\n  general: {room: space, hydrate: never, children: [\"*\"], unique: true, archive: false, move: false}\n  team: {room: space, hydrate: never, children: [\"*\"]}\n",
    )
    .unwrap();
    let mut w = World::new(kinds);
    let acme = w.create("Acme", "org", None);
    let other = w.create("Other", "org", None);
    let general = w.create("General", "general", Some(&acme));
    let web = w.create("Web", "team", Some(&acme));
    // Allowed: one General per organisation, teams as many as wanted, a General elsewhere.
    w.create("Ops", "team", Some(&acme));
    w.create("General", "general", Some(&other));
    // Refused: a second General, archiving or moving it, a team turned into a second General.
    let second = w
        .run(
            "space.create",
            json!({"name": "General 2", "kind": "general", "parent": acme.as_str()}),
        )
        .unwrap_err();
    assert_eq!(rule(second), "unique_kind");
    assert_eq!(
        rule(
            w.run("space.archive", json!({"node": general.as_str()}))
                .unwrap_err()
        ),
        "kind_fixed"
    );
    assert_eq!(
        rule(
            w.run(
                "space.move",
                json!({"node": general.as_str(), "to": web.as_str()})
            )
            .unwrap_err()
        ),
        "kind_fixed"
    );
    assert_eq!(
        rule(
            w.run(
                "space.add_parent",
                json!({"node": general.as_str(), "parent": other.as_str()})
            )
            .unwrap_err()
        ),
        "kind_fixed"
    );
    assert_eq!(
        rule(
            w.run(
                "space.set_kind",
                json!({"node": web.as_str(), "kind": "general"})
            )
            .unwrap_err()
        ),
        "unique_kind"
    );
    // A team may still be archived and moved.
    w.run("space.archive", json!({"node": web.as_str()}))
        .unwrap();
}

#[test]
fn a_space_is_described_and_the_description_removed() {
    let mut w = World::new(org_kinds());
    let acme = w.create("Acme", "organization", None);
    let done = w
        .run(
            "space.describe",
            json!({"node": acme.as_str(), "description": "  Our studio  "}),
        )
        .unwrap();
    assert!(matches!(
        &done.changes[..],
        [ChangeEvent::NodeDescribed { description: Some(d), .. }] if d == "Our studio"
    ));
    assert_eq!(
        w.store.node(&acme).unwrap().description.as_deref(),
        Some("Our studio")
    );
    // The same text again changes nothing; an empty one removes it.
    let same = w
        .run(
            "space.describe",
            json!({"node": acme.as_str(), "description": "Our studio"}),
        )
        .unwrap();
    assert!(same.changes.is_empty());
    w.run(
        "space.describe",
        json!({"node": acme.as_str(), "description": ""}),
    )
    .unwrap();
    assert_eq!(w.store.node(&acme).unwrap().description, None);
    assert!(matches!(
        w.run(
            "space.describe",
            json!({"node": acme.as_str(), "description": "x".repeat(1001)}),
        ),
        Err(ActionError::Invalid(_))
    ));
}
