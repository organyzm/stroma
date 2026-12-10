// SPDX-License-Identifier: AGPL-3.0-or-later
//! Import of an existing graph (oz-stroma-01) on the in-memory store: the
//! checks of the file, the plan, the writes, a replay that writes nothing,
//! aliases that resolve.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{block_on, org_kinds};
use serde_json::json;
use stroma_graph::actions::SeqKeys;
use stroma_graph::import::{
    CheckCtx, CheckedFile, ImportFile, Match, Planned, WriteCtx, Written, check, plan, write_nodes,
};
use stroma_graph::mem::MemStore;
use stroma_graph::ports::store::{GraphStore, resolve_text};
use stroma_graph::{Actor, ChangeEvent, Hydration, KindSet, RoomId, RoomOrigin, SlugMatch, UserId};

fn ctx() -> CheckCtx {
    CheckCtx {
        roles: ["owner", "member", "guest"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
        owner_role: "owner".into(),
        capabilities: BTreeMap::from([(
            "mail".to_owned(),
            Some(BTreeSet::from(["smtp_url".to_owned()])),
        )]),
    }
}

fn file(v: serde_json::Value) -> ImportFile {
    serde_json::from_value(v).unwrap()
}

fn acme() -> ImportFile {
    file(json!({
        "format": "stroma.import.v1",
        "source": "test",
        "nodes": [
            {"id": "oldacme01u", "name": "Acme", "kind": "organization", "room": "!acme",
             "roles": {"@alice:acme.example": "owner"}, "visibility": "private",
             "capabilities": [{"capability": "mail"}]},
            {"id": "oldweb02iu", "name": "Web", "kind": "team", "parents": ["oldacme01u"],
             "room": "!web", "roles": {"@bob:acme.example": "member"}},
            {"id": "clients", "name": "Clients", "kind": "folder", "parents": ["oldacme01u"],
             "aliases": ["clients-old"], "archived": true},
            {"id": "other", "key": "k3x9a2", "name": "Other", "kind": "organization",
             "roles": {"@carla:other.example": "owner"}}
        ],
        "accounts": [{"capability": "mail", "space": "oldacme01u", "fields": {"smtp_url": "smtp://s3cret@x"}}],
        "command_rooms": [{"room": "!alice-account", "user": "@alice:acme.example"}]
    }))
}

struct Run {
    store: MemStore,
    kinds: KindSet,
    keys: SeqKeys,
    origins: BTreeMap<RoomId, RoomOrigin>,
}

impl Run {
    fn new() -> Self {
        Self {
            store: MemStore::new(),
            kinds: org_kinds(),
            keys: SeqKeys(100),
            origins: BTreeMap::from([
                (RoomId::parse("!acme").unwrap(), RoomOrigin::Created),
                (RoomId::parse("!web").unwrap(), RoomOrigin::Adopted),
            ]),
        }
    }

    fn plan(&self, f: &CheckedFile) -> Vec<Planned> {
        block_on(async {
            let mut tx = self.store.begin().await.unwrap();
            let p = plan(tx.as_mut(), f, &self.kinds).await.unwrap();
            tx.rollback().await.unwrap();
            p
        })
    }

    /// Every group in its own transaction; what each wrote.
    fn import(&mut self, f: &CheckedFile) -> Vec<Written> {
        let planned = self.plan(f);
        let by_index: BTreeMap<usize, Planned> =
            planned.into_iter().map(|p| (p.index, p)).collect();
        let actor = Actor::person(UserId::parse("@stroma:acme.example").unwrap());
        let mut out = Vec::new();
        for g in &f.groups {
            let w = block_on(async {
                let mut tx = self.store.begin().await.unwrap();
                let mut ctx = WriteCtx {
                    actor: &actor,
                    call_id: "import-1",
                    now_ms: 1,
                    kinds: &self.kinds,
                    keys: &mut self.keys,
                    origins: &self.origins,
                };
                let w = write_nodes(tx.as_mut(), f, g, &by_index, &mut ctx)
                    .await
                    .unwrap();
                if w.any() {
                    tx.commit().await.unwrap();
                } else {
                    tx.rollback().await.unwrap();
                }
                w
            });
            out.push(w);
        }
        out
    }
}

#[test]
fn a_file_is_imported_once_and_replayed_without_writing() {
    let f = check(&acme(), &org_kinds(), &ctx()).unwrap();
    // Acme and its two children together, Other alone: two transactions.
    assert_eq!(f.groups, vec![vec![0, 1, 2], vec![3]]);
    let mut run = Run::new();
    let first = run.import(&f);
    assert_eq!(first[0].nodes, 3);
    assert_eq!(first[0].edges, 2);
    assert_eq!(first[0].aliases, 4, "the ids and the extra alias");
    assert_eq!((first[0].rooms_created, first[0].rooms_adopted), (1, 1));
    assert_eq!(first[1].nodes, 1);

    let nodes = run.store.nodes();
    let by_name = |n: &str| nodes.iter().find(|x| x.name == n).unwrap().clone();
    let acme = by_name("Acme");
    assert_eq!(
        acme.hydration,
        Hydration::Ready {
            room_id: RoomId::parse("!acme").unwrap(),
            origin: RoomOrigin::Created
        }
    );
    assert!(matches!(
        by_name("Web").hydration,
        Hydration::Ready {
            origin: RoomOrigin::Adopted,
            ..
        }
    ));
    let clients = by_name("Clients");
    assert!(clients.archived);
    assert_eq!(
        clients.hydration,
        Hydration::Dormant,
        "a folder never gets a room"
    );
    assert_eq!(clients.parents, vec![acme.key.clone()]);
    assert_eq!(
        by_name("Other").key.as_str(),
        "k3x9a2",
        "a fixed key is kept"
    );
    assert!(run.store.closure().is_ancestor(&acme.key, &clients.key));

    // The outbox: node.created for each, node.room_attached for the rooms.
    let changes = run.store.changes();
    let created = changes
        .iter()
        .filter(|c| matches!(c.change.event, ChangeEvent::NodeCreated { .. }))
        .count();
    let attached = changes
        .iter()
        .filter(|c| matches!(c.change.event, ChangeEvent::RoomAttached { .. }))
        .count();
    assert_eq!((created, attached), (4, 2));
    assert!(
        changes
            .iter()
            .all(|c| c.change.call_id.as_deref() == Some("import-1"))
    );
    // each says it comes from an import: no kind's creator role for the operator (stroma-authz)
    assert!(changes.iter().all(|c| c.change.imported));

    // Aliases resolve, after keys; keys and identifiers still do.
    block_on(async {
        let mut tx = run.store.begin().await.unwrap();
        for text in ["oldacme01u", "clients-old", acme.key.as_str()] {
            assert!(
                resolve_text(tx.as_mut(), text).await.unwrap().is_some(),
                "{text}"
            );
        }
        let r = resolve_text(tx.as_mut(), "clients-old")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (r.key.clone(), r.slug),
            (clients.key.clone(), SlugMatch::Alias)
        );
        assert_eq!(r.canonical.to_string(), format!("clients~{}", clients.key));
        assert!(
            resolve_text(tx.as_mut(), "nothing-here")
                .await
                .unwrap()
                .is_none()
        );
        tx.rollback().await.unwrap();
    });

    // Replayed: everything matches, nothing is written.
    let again = run.plan(&f);
    assert!(
        again
            .iter()
            .all(|p| matches!(&p.state, Match::Existing { differs, .. } if differs.is_empty())),
        "{again:?}"
    );
    let before = run.store.changes().len();
    let second = run.import(&f);
    assert!(second.iter().all(|w| !w.any()), "{second:?}");
    assert_eq!(run.store.changes().len(), before);
    assert_eq!(run.store.nodes().len(), 4);
}

#[test]
fn a_second_file_hangs_under_a_node_by_its_alias() {
    let mut run = Run::new();
    run.import(&check(&acme(), &org_kinds(), &ctx()).unwrap());
    let more = file(json!({"format": "stroma.import.v1", "nodes": [
        {"id": "seo", "name": "SEO", "kind": "project", "parents": ["clients-old"]},
        {"id": "ops", "name": "Ops", "kind": "team", "parents": ["oldacme01u"]}
    ]}));
    let f = check(&more, &org_kinds(), &ctx()).unwrap();
    // Clients is archived: nothing goes under it.
    let err = block_on(async {
        let mut tx = run.store.begin().await.unwrap();
        plan(tx.as_mut(), &f, &run.kinds).await.unwrap_err()
    });
    assert_eq!(err.len(), 1);
    assert_eq!(err[0].code, "ancestor_archived");
    let ok = file(json!({"format": "stroma.import.v1", "nodes": [
        {"id": "ops", "name": "Ops", "kind": "team", "parents": ["oldacme01u"]}
    ]}));
    let f = check(&ok, &org_kinds(), &ctx()).unwrap();
    let w = run.import(&f);
    assert_eq!(w[0].nodes, 1);
    let ops = run
        .store
        .nodes()
        .into_iter()
        .find(|n| n.name == "Ops")
        .unwrap();
    assert_eq!(
        ops.hydration,
        Hydration::Requested,
        "a team without a room gets one"
    );
}

#[test]
fn a_wrong_file_is_refused_whole() {
    let codes = |v: serde_json::Value| -> Vec<String> {
        match check(&file(v), &org_kinds(), &ctx()) {
            Ok(_) => Vec::new(),
            Err(p) => p.into_iter().map(|p| p.code).collect(),
        }
    };
    let owner = json!({"@a:x.example": "owner"});
    // A cycle.
    assert!(
        codes(json!({"format": "stroma.import.v1", "nodes": [
            {"id": "a", "name": "A", "kind": "team", "parents": ["b"]},
            {"id": "b", "name": "B", "kind": "team", "parents": ["a"]}
        ]}))
        .contains(&"cycle".to_owned())
    );
    // A kind not allowed under its parent, an unknown one, a root that cannot be one.
    assert_eq!(
        codes(json!({"format": "stroma.import.v1", "nodes": [
            {"id": "o", "name": "O", "kind": "organization", "roles": owner},
            {"id": "t", "name": "T", "kind": "task", "parents": ["o"]},
            {"id": "p", "name": "P", "kind": "organization", "parents": ["t"]},
            {"id": "z", "name": "Z", "kind": "nope", "parents": ["o"]},
            {"id": "r", "name": "R", "kind": "team", "roles": owner}
        ]})),
        vec!["unknown_kind", "kind_not_allowed", "not_root_kind"]
    );
    // No owner on a root; a role the model does not have; a folder with a room.
    assert_eq!(
        codes(json!({"format": "stroma.import.v1", "nodes": [
            {"id": "o", "name": "O", "kind": "organization", "roles": {"@a:x.example": "member"}},
            {"id": "f", "name": "F", "kind": "folder", "parents": ["o"], "room": "!f",
             "roles": {"@b:x.example": "boss"}}
        ]})),
        vec!["no_owner", "not_hydratable", "unknown_role"]
    );
    // Duplicates, a bad alias, a format of another version, an undeclared account field.
    assert_eq!(
        codes(json!({"format": "stroma.import.v2", "nodes": [
        {"id": "o", "name": "O", "kind": "organization", "roles": owner, "aliases": ["bad alias"]},
        {"id": "o", "name": "O2", "kind": "organization", "roles": owner}
    ], "accounts": [{"capability": "mail", "space": "o", "fields": {"password": "x"}}]})),
        vec!["invalid", "duplicate", "invalid", "duplicate", "invalid"]
    );
    // An unknown parent text.
    assert_eq!(
        codes(json!({"format": "stroma.import.v1", "nodes": [
            {"id": "t", "name": "T", "kind": "team", "parents": ["no such/thing"]}
        ]})),
        vec!["unknown_parent"]
    );
}

#[test]
fn the_schema_and_the_example_hold() {
    let schema: serde_json::Value =
        serde_json::from_str(include_str!("../../../schemas/import.v1.json")).unwrap();
    assert_eq!(schema["$id"], "stroma.import.v1");
    let example: ImportFile =
        serde_json::from_str(include_str!("../../../examples/import/acme.json")).unwrap();
    let f = check(&example, &org_kinds(), &ctx()).unwrap();
    assert_eq!(f.groups, vec![vec![0, 1, 2]]);
}

#[test]
fn the_debug_of_an_account_never_shows_its_values() {
    let f = acme();
    let shown = format!("{:?}", f.accounts[0]);
    assert!(shown.contains("smtp_url"));
    assert!(!shown.contains("s3cret"));
}
