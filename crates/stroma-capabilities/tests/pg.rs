// SPDX-License-Identifier: AGPL-3.0-or-later
//! PgCapStore on a fresh database (migration 0013): the nearest installation
//! decides, accounts are inherited and journaled with their write, OAuth states
//! are taken once. Skipped without STROMA_TEST_DATABASE_URL (required in CI).

use std::sync::Arc;

use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use stroma_actions::{CallOutcome, CallRequest, Catalog, PermitAll, Pipeline};
use stroma_capabilities::resolve::choose;
use stroma_capabilities::store::CapWrite;
use stroma_capabilities::{CapStore, Install, PgCapStore, SealedAccount, SecretScope};
use stroma_graph::ports::kinds::StaticKinds;
use stroma_graph::ports::store::{CallStatus, GraphStore};
use stroma_graph::{Actor, NodeKey, UserId};
use stroma_store::PgStore;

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

fn alice() -> Actor {
    Actor::person(UserId::parse("@alice:acme.example").unwrap())
}

fn install(node: &NodeKey, instance: &str, enabled: bool) -> Install {
    Install {
        node: node.clone(),
        capability: "mail".into(),
        instance: instance.into(),
        enabled,
        settings: json!({"from": instance}),
        by: Some("@alice:acme.example".into()),
        updated_at_ms: 1,
    }
}

#[tokio::test]
async fn installations_and_accounts_in_postgres() {
    let Some(pg) = fresh_store().await else {
        return;
    };
    let graph: Arc<dyn GraphStore> = Arc::new(pg.clone());
    let kinds = Arc::new(
        StaticKinds::from_yaml("name: any\nversion: 1\nkinds:\n  n: {room: space, hydrate: on_demand, root: true, children: [\"*\"]}\n")
            .unwrap(),
    );
    let pipeline = Pipeline::builder(Catalog::builtin().unwrap(), graph.clone(), kinds)
        .authorizer(Arc::new(PermitAll))
        .build()
        .unwrap();
    let mut keys = Vec::new();
    let mut parent: Option<String> = None;
    for name in ["Root", "Middle", "Leaf"] {
        let mut input = json!({"name": name, "kind": "n"});
        if let Some(p) = &parent {
            input["parent"] = json!(p);
        }
        let Ok(CallOutcome::Done { node: Some(id), .. }) = pipeline
            .call(CallRequest {
                actor: alice(),
                action: "space.create".into(),
                input,
            })
            .await
        else {
            panic!("create {name}");
        };
        parent = Some(id.to_string());
        keys.push(id.key.clone());
    }
    let (root, middle, leaf) = (&keys[0], &keys[1], &keys[2]);
    let caps = PgCapStore::new(pg.clone());
    let entry = |id: &str| {
        let mut e = stroma_actions::journal::entry(
            id,
            "capability.enable",
            &alice(),
            &json!({"account": "[secret]"}),
            1,
        );
        e.status = CallStatus::Done;
        e
    };
    let account = |scope: SecretScope, instance: &str| SealedAccount {
        scope,
        capability: "mail".into(),
        instance: instance.into(),
        sealed: vec![1, 2, 3],
        fields: vec!["smtp_url".into()],
        settings: None,
        by: None,
        updated_at_ms: 1,
    };
    caps.write(
        &CapWrite {
            install: Some(install(root, "default", true)),
            account: Some(account(SecretScope::Space(root.clone()), "default")),
            change: None,
            remove_account: None,
        },
        &entry("c1"),
    )
    .await
    .unwrap();
    // Journaled with the write.
    let mut tx = graph.begin().await.unwrap();
    assert_eq!(tx.call_status("c1").await.unwrap(), Some(CallStatus::Done));
    tx.rollback().await.unwrap();

    let rows = caps.installs_above(leaf, Some("mail")).await.unwrap();
    assert_eq!(choose(&rows, "mail", None).unwrap().node, *root);
    // A disable in the middle wins below it, not above.
    caps.write(
        &CapWrite {
            install: Some(install(middle, "default", false)),
            account: None,
            change: None,
            remove_account: None,
        },
        &entry("c2"),
    )
    .await
    .unwrap();
    let rows = caps.installs_above(leaf, Some("mail")).await.unwrap();
    assert_eq!(rows[0].node, *middle, "nearest first");
    assert!(choose(&rows, "mail", None).is_err());
    let rows = caps.installs_above(root, None).await.unwrap();
    assert!(choose(&rows, "mail", None).is_ok());

    // Accounts: the nearest one.
    assert_eq!(
        caps.space_account(leaf, "mail", "default")
            .await
            .unwrap()
            .unwrap()
            .scope,
        SecretScope::Space(root.clone())
    );
    caps.write(
        &CapWrite {
            install: None,
            account: Some(account(SecretScope::Space(middle.clone()), "default")),
            change: None,
            remove_account: None,
        },
        &entry("c3"),
    )
    .await
    .unwrap();
    assert_eq!(
        caps.space_account(leaf, "mail", "default")
            .await
            .unwrap()
            .unwrap()
            .scope,
        SecretScope::Space(middle.clone())
    );
    assert!(
        caps.space_account(leaf, "mail", "other")
            .await
            .unwrap()
            .is_none()
    );

    // Per-user accounts and OAuth states.
    let bob = UserId::parse("@bob:other.example").unwrap();
    caps.write(
        &CapWrite {
            install: None,
            account: Some(account(SecretScope::User(bob.clone()), "default")),
            change: None,
            remove_account: None,
        },
        &entry("c4"),
    )
    .await
    .unwrap();
    assert_eq!(
        caps.user_account(&bob, "mail")
            .await
            .unwrap()
            .unwrap()
            .fields,
        vec!["smtp_url".to_owned()]
    );
    assert_eq!(caps.user_accounts(&bob).await.unwrap().len(), 1);
    caps.put_oauth_state("st", &bob, "mail", 1_000)
        .await
        .unwrap();
    assert_eq!(
        caps.take_oauth_state("st", 2_000, 60_000).await.unwrap(),
        Some((bob.clone(), "mail".into()))
    );
    assert_eq!(
        caps.take_oauth_state("st", 2_000, 60_000).await.unwrap(),
        None,
        "once"
    );
    caps.put_oauth_state("old", &bob, "mail", 1_000)
        .await
        .unwrap();
    assert_eq!(
        caps.take_oauth_state("old", 1_000_000, 60_000)
            .await
            .unwrap(),
        None,
        "expired"
    );
}
