// SPDX-License-Identifier: AGPL-3.0-or-later
//! `stroma import` over Postgres (oz-stroma-01): dry run, apply, replay, what
//! is journaled and what is never. Run against the Postgres service of the CI
//! (STROMA_TEST_DATABASE_URL); skipped locally when it is not set.

use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use stroma_capabilities::{Manifest, Registry, Sealer, Service, Signer};
use stroma_daemon::import::Importer;
use stroma_graph::import::ImportFile;
use stroma_graph::ports::store::{GraphStore, resolve_text};
use stroma_graph::{Actor, KindSet, SlugMatch, UserId};
use stroma_matrix::testing::FakeMatrix;
use stroma_store::PgStore;

const ME: &str = "@organyzm:example.org";
const ALICE: &str = "@alice:example.org";
const BOB: &str = "@bob:example.org";
const SECRET: &str = "smtp://u:never-in-a-journal@mail.example.org:25";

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

#[tokio::test]
async fn an_organisation_is_imported_once_and_its_secrets_stay_sealed() {
    let Some(store) = fresh_store().await else {
        return;
    };
    let fake = FakeMatrix::new(ME);
    let org = fake.create_as(ME, true, "Org (before)");
    let team = fake.create_as(ALICE, true, "Alice's team");
    let account = fake.create_as(ME, false, "Mon espace");
    let model = stroma_authz::Model::from_yaml(stroma_authz::model::DEFAULT_MODEL_YAML).unwrap();
    let kinds = KindSet::from_yaml(include_str!("../../../kinds/organyzm.yaml")).unwrap();
    let registry = registry();
    let sealer = Sealer::from_hex(&"ab".repeat(32)).unwrap();
    let importer = Importer {
        store: &store,
        matrix: &fake,
        kinds,
        model: &model,
        registry: &registry,
        sealer: Some(&sealer),
        actor: Actor::person(UserId::parse(ME).unwrap()),
    };
    let file: ImportFile = serde_json::from_value(json!({
        "format": "stroma.import.v1", "source": "test",
        "nodes": [
            {"id": "orgiu1", "name": "Org", "kind": "organization", "room": org, "origin": "created",
             "roles": {ALICE: "owner", BOB: "member"}, "visibility": "private",
             "capabilities": [{"capability": "mail"}]},
            {"id": "teamiu2", "name": "Team", "kind": "team", "parents": ["orgiu1"], "room": team},
            {"id": "foldiu3", "name": "Folder", "kind": "folder", "parents": ["teamiu2"]}
        ],
        "accounts": [{"capability": "mail", "space": "orgiu1", "fields": {"smtp_url": SECRET}}],
        "command_rooms": [{"room": account, "user": ALICE}]
    }))
    .unwrap();

    let dry = importer.run(&file, false).await;
    assert!(dry.ok(), "{dry:?}");
    assert_eq!(dry.groups[0].writes.nodes, 3);
    assert_eq!(dry.written, 0);
    assert_eq!(count(&store, "SELECT count(*) FROM nodes").await, 0);
    assert_eq!(count(&store, "SELECT count(*) FROM action_calls").await, 0);

    let done = importer.run(&file, true).await;
    assert!(done.ok(), "{done:?}");
    let w = &done.groups[0].writes;
    assert_eq!((w.nodes, w.edges, w.aliases), (3, 2, 3));
    assert_eq!((w.rooms_created, w.rooms_adopted), (1, 1));
    assert_eq!(
        (w.roles, w.visibility, w.capabilities, w.accounts),
        (2, 1, 1, 1)
    );
    assert_eq!(done.people.writes.command_rooms, 1);
    assert_eq!(
        count(&store, "SELECT count(*) FROM action_calls WHERE action = 'graph.import' AND status = 'done' AND actor = '@organyzm:example.org'").await,
        2
    );
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM nodes WHERE room_origin = 'created'"
        )
        .await,
        1
    );
    assert_eq!(count(&store, "SELECT count(*) FROM role_grants").await, 2);
    assert_eq!(count(&store, "SELECT count(*) FROM authz_log").await, 3);
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM authz_meta WHERE key = 'v0_import'"
        )
        .await,
        1
    );
    assert_eq!(count(&store, "SELECT count(*) FROM command_rooms").await, 1);
    assert_eq!(
        count(
            &store,
            "SELECT count(*) FROM capability_secrets WHERE fields = ARRAY['smtp_url']"
        )
        .await,
        1
    );
    assert_eq!(
        count(&store, &format!(
            "SELECT count(*) FROM action_calls WHERE input::text LIKE '%{SECRET}%' OR output::text LIKE '%{SECRET}%'"
        ))
        .await,
        0,
        "the account's value is never journaled"
    );
    // The ancestors table follows the edges.
    let report = stroma_store::rebuild::ancestors_table(&store, false)
        .await
        .unwrap();
    assert_eq!(report.differences(), 0);
    // An alias resolves.
    let mut tx = store.begin().await.unwrap();
    let r = resolve_text(tx.as_mut(), "foldiu3").await.unwrap().unwrap();
    assert_eq!(r.slug, SlugMatch::Alias);
    tx.rollback().await.unwrap();

    // Replayed: nothing written, nothing journaled, nothing published.
    let outbox = count(&store, "SELECT count(*) FROM outbox").await;
    let again = importer.run(&file, true).await;
    assert!(again.ok(), "{again:?}");
    assert_eq!(again.written, 0, "{again:?}");
    assert_eq!(count(&store, "SELECT count(*) FROM action_calls").await, 2);
    assert_eq!(count(&store, "SELECT count(*) FROM outbox").await, outbox);

    // A wrong file: refused whole.
    let bad: ImportFile = serde_json::from_value(json!({"format": "stroma.import.v1", "nodes": [
        {"id": "x1", "name": "X", "kind": "organization", "parents": ["foldiu3"]}
    ]}))
    .unwrap();
    let refused = importer.run(&bad, true).await;
    assert!(!refused.ok());
    assert_eq!(refused.problems[0].code, "kind_not_allowed", "{refused:?}");
    assert_eq!(count(&store, "SELECT count(*) FROM nodes").await, 3);
}
