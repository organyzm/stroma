// SPDX-License-Identifier: AGPL-3.0-or-later
//! Property tests: whatever sequence of actions is tried, the graph never has
//! a cycle, the incrementally maintained ancestors table equals the one
//! recomputed from the parent lists, and every edge respects the kinds.

mod common;

use common::{World, any_kinds, org_kinds};
use proptest::prelude::*;
use serde_json::json;
use stroma_graph::NodeKey;
use stroma_graph::actions::ActionError;
use stroma_graph::ancestors::{Closure, has_cycle};

#[derive(Debug, Clone)]
enum Op {
    Create {
        parent: Option<usize>,
        kind: usize,
    },
    AddParent {
        node: usize,
        parent: usize,
    },
    RemoveParent {
        node: usize,
        parent: usize,
    },
    Move {
        node: usize,
        to: Option<usize>,
        from: Option<usize>,
    },
    SetKind {
        node: usize,
        kind: usize,
    },
    Archive {
        node: usize,
    },
    Restore {
        node: usize,
    },
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => (proptest::option::weighted(0.9, 0..64usize), 0..8usize).prop_map(|(parent, kind)| Op::Create { parent, kind }),
        2 => (0..64usize, 0..64usize).prop_map(|(node, parent)| Op::AddParent { node, parent }),
        1 => (0..64usize, 0..64usize).prop_map(|(node, parent)| Op::RemoveParent { node, parent }),
        3 => (0..64usize, proptest::option::weighted(0.9, 0..64usize), proptest::option::of(0..64usize))
            .prop_map(|(node, to, from)| Op::Move { node, to, from }),
        1 => (0..64usize, 0..8usize).prop_map(|(node, kind)| Op::SetKind { node, kind }),
        1 => (0..64usize).prop_map(|node| Op::Archive { node }),
        1 => (0..64usize).prop_map(|node| Op::Restore { node }),
    ]
}

fn apply(
    w: &mut World,
    keys: &mut Vec<NodeKey>,
    kinds: &[&str],
    op: &Op,
) -> Option<Result<(), ActionError>> {
    let pick = |i: usize| -> Option<NodeKey> {
        if keys.is_empty() {
            None
        } else {
            Some(keys[i % keys.len()].clone())
        }
    };
    let kind = |i: usize| kinds[i % kinds.len()];
    let res = match op {
        Op::Create { parent, kind: k } => {
            let mut input = json!({"name": "n", "kind": kind(*k)});
            if let Some(p) = parent.and_then(pick) {
                input["parent"] = json!(p.as_str());
            }
            w.run("space.create", input)
                .map(|done| keys.push(done.node.key))
        }
        Op::AddParent { node, parent } => {
            let (n, p) = (pick(*node)?, pick(*parent)?);
            w.run(
                "space.add_parent",
                json!({"node": n.as_str(), "parent": p.as_str()}),
            )
            .map(drop)
        }
        Op::RemoveParent { node, parent } => {
            let (n, p) = (pick(*node)?, pick(*parent)?);
            w.run(
                "space.remove_parent",
                json!({"node": n.as_str(), "parent": p.as_str()}),
            )
            .map(drop)
        }
        Op::Move { node, to, from } => {
            let n = pick(*node)?;
            let mut input =
                json!({"node": n.as_str(), "to": to.and_then(pick).map(|t| t.to_string())});
            if let Some(f) = from.and_then(pick) {
                input["from"] = json!(f.as_str());
            }
            w.run("space.move", input).map(drop)
        }
        Op::SetKind { node, kind: k } => {
            let n = pick(*node)?;
            w.run(
                "space.set_kind",
                json!({"node": n.as_str(), "kind": kind(*k)}),
            )
            .map(drop)
        }
        Op::Archive { node } => w
            .run("space.archive", json!({"node": pick(*node)?.as_str()}))
            .map(drop),
        Op::Restore { node } => w
            .run("space.restore", json!({"node": pick(*node)?.as_str()}))
            .map(drop),
    };
    Some(res)
}

fn check_invariants(w: &World) -> Result<(), TestCaseError> {
    let parents = w.store.parents();
    prop_assert!(!has_cycle(&parents), "cycle in {parents:?}");
    prop_assert_eq!(Closure::recompute(&parents), w.store.closure());
    for node in w.store.nodes() {
        let parent_kinds: Vec<_> = node
            .parents
            .iter()
            .map(|p| w.store.node(p).unwrap().kind)
            .collect();
        if parent_kinds.is_empty() {
            prop_assert!(w.kinds.allows_root(&node.kind), "{} is a root", node.kind);
        }
        for pk in &parent_kinds {
            prop_assert!(
                w.kinds.allows_child(pk, &node.kind),
                "{} under {}",
                node.kind,
                pk
            );
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 128, ..ProptestConfig::default() })]

    #[test]
    fn never_a_cycle_and_ancestors_stay_consistent(ops in proptest::collection::vec(op(), 1..80)) {
        let mut w = World::new(any_kinds());
        let mut keys = Vec::new();
        for op in &ops {
            if let Some(Err(ActionError::Store(e))) = apply(&mut w, &mut keys, &["n"], op) {
                prop_assert!(false, "store error {e}");
            }
            check_invariants(&w)?;
        }
    }

    #[test]
    fn kinds_always_hold(ops in proptest::collection::vec(op(), 1..80)) {
        let mut w = World::new(org_kinds());
        let mut keys = Vec::new();
        let kinds = ["organization", "general", "team", "folder", "project", "deliverable", "task", "task"];
        for op in &ops {
            if let Some(Err(ActionError::Store(e))) = apply(&mut w, &mut keys, &kinds, op) {
                prop_assert!(false, "store error {e}");
            }
            check_invariants(&w)?;
        }
    }
}
