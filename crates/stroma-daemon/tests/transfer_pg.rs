// SPDX-License-Identifier: AGPL-3.0-or-later
//! Transfer of a branch between two Stroma over Postgres (stroma-13): export by an owner only, a signed package,
//! the branch frozen; import at another Stroma by the import path (same keys, predecessors), refused when changed;
//! receipt, close (tombstones), rollback, purge. Two databases stand for the two servers. Run against the Postgres
//! service of the CI (STROMA_TEST_DATABASE_URL); skipped locally when it is not set.

use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use stroma_capabilities::{Manifest, Registry, Service, Signer};
use stroma_daemon::import::Importer;
use stroma_daemon::transfer::{TransferKey, Transfers};
use stroma_graph::import::ImportFile;
use stroma_graph::ports::store::GraphStore;
use stroma_graph::{Actor, KindSet, NodeKey, RoomId, RoomOrigin, UserId};
use stroma_matrix::testing::FakeMatrix;
use stroma_store::PgStore;

const ONE: &str = "@stroma:one.example";
const TWO: &str = "@stroma:two.example";
const ALICE: &str = "@alice:one.example";
const BOB: &str = "@bob:one.example";
const DAN: &str = "@dan:one.example";
const SECRET: &str = "smtp://u:never-in-a-package@mail.example.org:25";

async fn fresh_store() -> Option<PgStore> {
    let Ok(url) = std::env::var("STROMA_TEST_DATABASE_URL") else {
        assert!(
            std::env::var_os("CI").is_none(),
            "STROMA_TEST_DATABASE_URL must be set in CI"
        );
        eprintln!("skipped: STROMA_TEST_DATABASE_URL is not set");
        return None;
    };
    let admin: PgConnectOptions = url.parse().expect("database url");
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(admin.clone())
        .await
        .expect("connect");
    let db = format!("stroma_t_{}", uuid::Uuid::new_v4().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {db}")))
        .execute(&pool)
        .await
        .expect("create database");
    pool.close().await;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(admin.database(&db))
        .await
        .expect("connect test db");
    let store = PgStore::from_pool(pool);
    store.migrate().await.expect("migrations");
    Some(store)
}

fn registry() -> Registry {
    let manifest = Manifest::from_toml(include_str!(
        "../../../examples/capabilities/send-email/capability.toml"
    ))
    .unwrap();
    let mut r = Registry::new();
    r.add(Service {
        manifest,
        url: "http://mail:8090".into(),
        signer: Signer::new(b"0123456789abcdef0123456789abcdef"),
        oauth: None,
    })
    .unwrap();
    r
}

async fn count(store: &PgStore, q: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(q.to_owned()))
        .fetch_one(store.pool())
        .await
        .unwrap()
}

fn user(u: &str) -> UserId {
    UserId::parse(u).unwrap()
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn a_branch_moves_to_another_stroma_and_the_source_stays_read_only() {
    let (Some(one), Some(two)) = (fresh_store().await, fresh_store().await) else {
        return;
    };
    let fake1 = FakeMatrix::new(ONE);
    let fake2 = FakeMatrix::new(TWO);
    let model = stroma_authz::Model::from_yaml(stroma_authz::model::DEFAULT_MODEL_YAML).unwrap();
    let kinds = KindSet::from_yaml(include_str!("../../../kinds/organyzm.yaml")).unwrap();
    let registry = registry();
    let sealer = stroma_capabilities::Sealer::from_hex(&"ab".repeat(32)).unwrap();
    let key1 = TransferKey::from_seed_hex(&"01".repeat(32)).unwrap();
    let key2 = TransferKey::from_seed_hex(&"02".repeat(32)).unwrap();

    // Server 1: an organisation (Alice owner) with a team (Bob member) and a folder; the
    // organisation's mail account.
    let org_room = fake1.create_as(ONE, true, "Org");
    let team_room = fake1.create_as(ONE, true, "Team");
    let importer1 = Importer {
        store: &one,
        matrix: &fake1,
        kinds: kinds.clone(),
        model: &model,
        registry: &registry,
        sealer: Some(&sealer),
        actor: Actor::person(user(ONE)),
    };
    let file: ImportFile = serde_json::from_value(json!({
        "format": "stroma.import.v1", "source": "test",
        "nodes": [
            {"id": "org1", "key": "a1b2c3", "name": "Org", "kind": "organization", "room": org_room,
             "origin": "created", "roles": {ALICE: "owner"}, "capabilities": [{"capability": "mail"}]},
            {"id": "team1", "key": "d4e5f6", "name": "Team", "kind": "team", "parents": ["org1"],
             "room": team_room, "origin": "created", "roles": {BOB: "member"}},
            {"id": "fold1", "key": "g7h8j9", "name": "Folder", "kind": "folder", "parents": ["team1"]}
        ],
        "accounts": [{"capability": "mail", "space": "org1", "fields": {"smtp_url": SECRET}}]
    }))
    .unwrap();
    assert!(importer1.run(&file, true).await.ok());

    let t1 = Transfers {
        store: &one,
        matrix: &fake1,
        model: &model,
        registry: &registry,
        key: Some(&key1),
        trusted: vec![key2.public_hex()],
        server_name: "one.example".into(),
        retention_days: 30,
    };
    // Refused: Bob is not an owner.
    let (refused, text) = t1.export("a1b2c3", &user(BOB), true).await;
    assert!(!refused.ok && text.is_none(), "{refused:?}");
    assert!(refused.refused.unwrap().contains("not an owner"));
    assert_eq!(count(&one, "SELECT count(*) FROM transfers").await, 0);

    // Alice exports the organisation: signed, frozen, the account by its field name only.
    let (rep, text) = t1.export("a1b2c3", &user(ALICE), true).await;
    assert!(rep.ok, "{rep:?}");
    let package = text.unwrap();
    assert!(!package.contains("never-in-a-package"));
    assert_eq!((rep.nodes, rep.rooms), (3, 2));
    assert_eq!(rep.redeposit.len(), 1);
    assert_eq!(rep.redeposit[0].fields, vec!["smtp_url".to_owned()]);
    assert!(rep.history >= 1);
    assert_eq!(
        count(
            &one,
            "SELECT count(*) FROM nodes WHERE key = 'a1b2c3' AND archived"
        )
        .await,
        1
    );
    let mut tx = one.begin().await.unwrap();
    assert!(
        tx.transfer_hold(&NodeKey::parse("g7h8j9").unwrap())
            .await
            .unwrap()
            .is_some()
    );
    tx.rollback().await.unwrap();
    // A second export of a held branch is refused.
    let (again, _) = t1.export("d4e5f6", &user(ALICE), true).await;
    assert!(again.refused.unwrap().contains("already held"));

    // Server 2: refused when changed or not trusted; then imported, same keys.
    let importer2 = Importer {
        store: &two,
        matrix: &fake2,
        kinds: kinds.clone(),
        model: &model,
        registry: &registry,
        sealer: Some(&sealer),
        actor: Actor::person(user(TWO)),
    };
    let t2 = Transfers {
        store: &two,
        matrix: &fake2,
        model: &model,
        registry: &registry,
        key: Some(&key2),
        trusted: vec![key1.public_hex()],
        server_name: "two.example".into(),
        retention_days: 30,
    };
    let mut changed: Value = serde_json::from_str(&package).unwrap();
    changed["import"]["nodes"][0]["roles"][DAN] = json!("owner");
    let r = t2
        .import_package(&importer2, &changed.to_string(), None, true)
        .await;
    assert!(r.refused.unwrap().contains("bad signature"));
    let t2_untrusting = Transfers {
        trusted: Vec::new(),
        ..t2_clone(&t2)
    };
    let r = t2_untrusting
        .import_package(&importer2, &package, None, true)
        .await;
    assert!(r.refused.unwrap().contains("not trusted"));
    assert_eq!(count(&two, "SELECT count(*) FROM nodes").await, 0);

    let dry = t2.import_package(&importer2, &package, None, false).await;
    assert!(dry.ok(), "{dry:?}");
    assert_eq!(count(&two, "SELECT count(*) FROM nodes").await, 0);
    let done = t2.import_package(&importer2, &package, None, true).await;
    assert!(done.ok(), "{done:?}");
    assert_eq!(
        count(
            &two,
            "SELECT count(*) FROM nodes WHERE key IN ('a1b2c3', 'd4e5f6', 'g7h8j9')"
        )
        .await,
        3
    );
    assert_eq!(
        count(&two, "SELECT count(*) FROM node_predecessors").await,
        2
    );
    assert_eq!(
        count(&two, "SELECT count(*) FROM role_grants WHERE subject = '@alice:one.example' AND role = 'owner'").await,
        1
    );
    assert_eq!(
        count(&two, "SELECT count(*) FROM capability_secrets").await,
        0
    );
    assert!(count(&two, "SELECT count(*) FROM transfer_history").await >= 1);
    let replay = t2.import_package(&importer2, &package, None, true).await;
    assert!(replay.ok());
    assert_eq!(replay.import.unwrap().written, 0);

    // Receipt once the new rooms exist (the projection's work, done here by hand).
    let id = done.package.clone().unwrap();
    assert!(
        t2.receipt(&id)
            .await
            .unwrap_err()
            .contains("no new room yet")
    );
    let new_org = fake2.create_as(TWO, true, "Org");
    let new_team = fake2.create_as(TWO, true, "Team");
    let mut tx = two.begin().await.unwrap();
    for (k, r) in [("a1b2c3", &new_org), ("d4e5f6", &new_team)] {
        stroma_graph::actions::attach_room(
            tx.as_mut(),
            &NodeKey::parse(k).unwrap(),
            RoomId::parse(r).unwrap(),
            RoomOrigin::Created,
            1,
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    let receipt = t2.receipt(&id).await.unwrap();

    // Close at server 1: tombstones; the branch stays archived and held.
    let closed = t1.close(&receipt).await.unwrap();
    assert_eq!(closed["tombstones"], 2);
    assert_eq!(
        fake1.state_of(&org_room, "m.room.tombstone", "").unwrap()["replacement_room"],
        json!(new_org)
    );
    assert_eq!(
        fake1.state_of(&team_room, "m.room.tombstone", "").unwrap()["replacement_room"],
        json!(new_team)
    );
    assert!(
        t1.purge(&id, false)
            .await
            .unwrap_err()
            .contains("rolled back")
    );

    // Rollback within the retention: the tombstones lifted, the organisation restored.
    let back = t1.rollback(&id).await.unwrap();
    assert_eq!(back["restored"], true);
    // An empty tombstone (the fake keeps none for an empty content).
    assert!(
        fake1
            .state_of(&org_room, "m.room.tombstone", "")
            .is_none_or(|v| v.get("replacement_room").is_none())
    );
    assert_eq!(
        count(
            &one,
            "SELECT count(*) FROM nodes WHERE key = 'a1b2c3' AND archived"
        )
        .await,
        0
    );
    assert!(t1.purge(&id, true).await.is_err());

    // Exported again and closed: purged before the retention only with --now.
    let (rep, text) = t1.export("a1b2c3", &user(ALICE), true).await;
    assert!(rep.ok, "{rep:?}");
    let id2 = rep.package.unwrap();
    let r = t2
        .import_package(&importer2, &text.unwrap(), None, true)
        .await;
    assert!(r.ok(), "{r:?}");
    let receipt2 = t2.receipt(&id2).await.unwrap();
    t1.close(&receipt2).await.unwrap();
    let purged = t1.purge(&id2, true).await.unwrap();
    assert_eq!(purged["accounts"], 1);
    assert_eq!(
        count(&one, "SELECT count(*) FROM capability_secrets").await,
        0
    );
    assert_eq!(
        count(
            &one,
            "SELECT count(*) FROM action_calls WHERE action LIKE 'graph.transfer.%'"
        )
        .await,
        6
    );
}

fn t2_clone<'a>(t: &Transfers<'a>) -> Transfers<'a> {
    Transfers {
        store: t.store,
        matrix: t.matrix,
        model: t.model,
        registry: t.registry,
        key: t.key,
        trusted: t.trusted.clone(),
        server_name: t.server_name.clone(),
        retention_days: t.retention_days,
    }
}
