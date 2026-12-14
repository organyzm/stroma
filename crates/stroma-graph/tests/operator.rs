// SPDX-License-Identifier: AGPL-3.0-or-later
//! `stroma place` (operator::place): a node of a kind that may not be moved
//! ranged under a new parent by the operator, once.

mod common;

use common::{World, block_on};
use stroma_graph::operator::{Placement, place};
use stroma_graph::ports::store::GraphStore;
use stroma_graph::{Actor, KindSet, UserId};

fn kinds(personal_root: bool) -> KindSet {
    KindSet::from_yaml(&format!(
        "name: t\nversion: 1\nkinds:\n  organization: {{room: space, hydrate: on_demand, root: true, children: [team, personal], move: false}}\n  team: {{room: space, hydrate: on_demand, children: [team]}}\n  personal: {{room: space, hydrate: on_demand, root: {personal_root}, move: false, inherit: false, children: []}}\n"
    ))
    .unwrap()
}

fn operator() -> Actor {
    Actor::person(UserId::parse("@stroma:acme.example").unwrap())
}

#[test]
fn a_root_of_a_fixed_kind_is_placed_once() {
    // made when the kind was a root
    let mut w = World::new(kinds(true));
    let org = w.create("Acme", "organization", None);
    let team = w.create("Web", "team", Some(&org));
    let mine = w.create("My space (Acme)", "personal", None);
    // the kind now lives under the organisation, never moved through actions
    let now = kinds(false);
    w.kinds = now.clone();
    let refused = w.run(
        "space.move",
        serde_json::json!({"node": mine.as_str(), "to": org.as_str()}),
    );
    assert!(refused.is_err(), "{refused:?}");
    let p = Placement {
        node: mine.to_string(),
        to: org.to_string(),
        name: Some("My space".into()),
    };
    // a dry run writes nothing
    let dry = block_on(place(&w.store, &now, &operator(), &p, false, "c1", 1));
    assert!(
        dry.moved && dry.renamed && !dry.written && dry.error.is_none(),
        "{dry:?}"
    );
    let n = block_on(async {
        let mut tx = w.store.begin().await.unwrap();
        tx.node(&mine).await.unwrap().unwrap()
    });
    assert!(n.parents.is_empty() && n.name == "My space (Acme)");
    // applied: under Acme, renamed, journaled as the operator
    let done = block_on(place(&w.store, &now, &operator(), &p, true, "c2", 2));
    assert!(done.moved && done.renamed && done.written, "{done:?}");
    assert_eq!(done.from, None);
    assert_eq!(done.to.as_ref(), Some(&org));
    let (n, journaled) = block_on(async {
        let mut tx = w.store.begin().await.unwrap();
        let n = tx.node(&mine).await.unwrap().unwrap();
        let j = tx.call("c2-0").await.unwrap();
        (n, j)
    });
    assert_eq!(n.parents, vec![org.clone()]);
    assert_eq!(n.name, "My space");
    let j = journaled.expect("journaled");
    assert_eq!(j.action, "space.move");
    assert_eq!(j.reason.as_deref(), Some(stroma_graph::operator::REASON));
    // played again: nothing written
    let again = block_on(place(&w.store, &now, &operator(), &p, true, "c3", 3));
    assert!(
        !again.moved && !again.renamed && !again.written && again.error.is_none(),
        "{again:?}"
    );
    // the rest of a move holds: a personal under a team is refused (placement)
    let bad = Placement {
        node: mine.to_string(),
        to: team.to_string(),
        name: None,
    };
    let r = block_on(place(&w.store, &now, &operator(), &bad, true, "c4", 4));
    assert!(r.error.is_some() && !r.written, "{r:?}");
    // an unknown node
    let none = Placement {
        node: "zzzzzzzz".into(),
        to: org.to_string(),
        name: None,
    };
    let r = block_on(place(&w.store, &now, &operator(), &none, true, "c5", 5));
    assert!(r.error.is_some(), "{r:?}");
}
