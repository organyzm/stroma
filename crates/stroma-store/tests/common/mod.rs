// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(dead_code)]

use std::collections::BTreeMap;

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use stroma_graph::actions::{ActionError, ExecCtx, Executed, KeyGen, SpaceAction, execute};
use stroma_graph::ancestors::Closure;
use stroma_graph::ports::store::{GraphStore, StoreError};
use stroma_graph::{Actor, KindSet, NodeKey, UserId};
use stroma_store::PgStore;

/// A fresh database with the migrations applied, or `None` (test skipped)
/// when STROMA_TEST_DATABASE_URL is not set. In CI it must be set.
pub async fn fresh_store() -> Option<PgStore> {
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
        .max_connections(8)
        .connect_with(admin.database(&db))
        .await
        .expect("connect test db");
    let store = PgStore::from_pool(pool);
    store.migrate().await.expect("migrations");
    Some(store)
}

pub fn alice() -> Actor {
    Actor::person(UserId::parse("@alice:acme.example").unwrap())
}

pub fn any_kinds() -> KindSet {
    KindSet::from_yaml("name: any\nversion: 1\nkinds:\n  n: {room: space, hydrate: on_demand, root: true, children: [\"*\"]}\n").unwrap()
}

/// Keys from a counter with a per-test offset (no collision between tests).
#[derive(Debug)]
pub struct Keys(pub u64);

impl KeyGen for Keys {
    fn next_key(&mut self) -> NodeKey {
        self.0 += 1;
        NodeKey::from_entropy(self.0)
    }
}

/// Runs one action in its own transaction, retrying transient failures.
pub async fn run(
    store: &PgStore,
    kinds: &KindSet,
    keys: &mut Keys,
    name: &str,
    input: serde_json::Value,
) -> Result<Executed, ActionError> {
    let action = SpaceAction::parse(name, &input).unwrap().unwrap();
    let actor = alice();
    for _ in 0..5 {
        let mut tx = store.begin().await?;
        let mut ctx = ExecCtx {
            actor: &actor,
            call_id: Some("pg-test"),
            now_ms: 0,
            kinds,
            keys,
        };
        match execute(tx.as_mut(), &mut ctx, &action).await {
            Ok(done) => match tx.commit().await {
                Ok(()) => return Ok(done),
                Err(StoreError::Retry(_)) => continue,
                Err(e) => return Err(e.into()),
            },
            Err(ActionError::Store(StoreError::Retry(_))) => {
                tx.rollback().await?;
                continue;
            }
            Err(e) => {
                tx.rollback().await?;
                return Err(e);
            }
        }
    }
    Err(StoreError::Retry("gave up".into()).into())
}

/// The ancestors table in the database equals its recomputation from the edges.
pub async fn assert_ancestors_consistent(store: &PgStore) {
    let mut tx = store.begin_pg().await.unwrap();
    let parents: BTreeMap<NodeKey, Vec<NodeKey>> =
        tx.parent_lists().await.unwrap().into_iter().collect();
    assert!(
        !stroma_graph::ancestors::has_cycle(&parents),
        "cycle in the database"
    );
    let expected = Closure::recompute(&parents).rows();
    let actual = tx.ancestor_rows().await.unwrap();
    assert_eq!(actual.len(), expected.len(), "ancestor pairs");
    assert_eq!(actual, expected);
}
