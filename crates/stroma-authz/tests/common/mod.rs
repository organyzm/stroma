// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(dead_code)]

use std::sync::Arc;

use serde_json::json;
use stroma_authz::{AuthzStore, MemAuthzStore, PgAuthzStore};
use stroma_graph::actions::{ExecCtx, KeyGen, SpaceAction, execute};
use stroma_graph::mem::MemStore;
use stroma_graph::ports::store::{ChangeFeed, GraphStore};
use stroma_graph::{Actor, KindSet, NodeKey, UserId};

pub fn kinds() -> KindSet {
    KindSet::from_yaml("name: any\nversion: 1\nkinds:\n  n: {room: space, hydrate: on_demand, root: true, children: [\"*\"]}\n").unwrap()
}

#[derive(Debug)]
pub struct Keys(pub u64);

impl KeyGen for Keys {
    fn next_key(&mut self) -> NodeKey {
        self.0 += 1;
        NodeKey::from_entropy(self.0)
    }
}

pub fn user(s: &str) -> UserId {
    UserId::parse(s).unwrap()
}

/// A graph and its authorization store.
pub struct Stores {
    pub graph: Arc<dyn GraphStore>,
    pub feed: Arc<dyn ChangeFeed>,
    pub authz: Arc<dyn AuthzStore>,
    pub keys: Keys,
}

pub fn mem() -> Stores {
    let m = MemStore::new();
    Stores {
        graph: Arc::new(m.clone()),
        feed: Arc::new(m.clone()),
        authz: Arc::new(MemAuthzStore::new(Arc::new(m))),
        keys: Keys(1000),
    }
}

/// A fresh Postgres database with the migrations, or `None` when
/// STROMA_TEST_DATABASE_URL is not set (must be set in CI).
pub async fn pg() -> Option<Stores> {
    let Ok(url) = std::env::var("STROMA_TEST_DATABASE_URL") else {
        assert!(
            std::env::var_os("CI").is_none(),
            "STROMA_TEST_DATABASE_URL must be set in CI"
        );
        eprintln!("skipped: STROMA_TEST_DATABASE_URL is not set");
        return None;
    };
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    let admin: PgConnectOptions = url.parse().expect("database url");
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(admin.clone())
        .await
        .unwrap();
    let db = format!("stroma_a_{}", uuid::Uuid::new_v4().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {db}")))
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect_with(admin.database(&db))
        .await
        .unwrap();
    let store = stroma_store::PgStore::from_pool(pool);
    store.migrate().await.unwrap();
    Some(Stores {
        graph: Arc::new(store.clone()),
        feed: Arc::new(store.clone()),
        authz: Arc::new(PgAuthzStore::new(store)),
        keys: Keys(5000),
    })
}

/// OpenFGA for the tests (`STROMA_TEST_OPENFGA_URL`, a new store each time),
/// or `None` (must be set in CI).
pub async fn fga() -> Option<stroma_authz::Fga> {
    let Ok(url) = std::env::var("STROMA_TEST_OPENFGA_URL") else {
        assert!(
            std::env::var_os("CI").is_none(),
            "STROMA_TEST_OPENFGA_URL must be set in CI"
        );
        eprintln!("skipped: STROMA_TEST_OPENFGA_URL is not set");
        return None;
    };
    let store = stroma_authz::Fga::create_store(
        &url,
        None,
        &format!("t-{}", uuid::Uuid::new_v4().simple()),
    )
    .await
    .unwrap();
    Some(
        stroma_authz::Fga::new(stroma_authz::FgaConfig {
            api_url: url,
            store_id: store,
            model_id: None,
            token: None,
        })
        .unwrap(),
    )
}

/// Runs a space action as `actor`.
pub async fn act(s: &mut Stores, actor: &str, name: &str, input: serde_json::Value) -> NodeKey {
    act_in(s, &kinds(), actor, name, input).await
}

/// Runs a space action as `actor` against a kind set.
pub async fn act_in(
    s: &mut Stores,
    kinds: &KindSet,
    actor: &str,
    name: &str,
    input: serde_json::Value,
) -> NodeKey {
    let action = SpaceAction::parse(name, &input).unwrap().unwrap();
    let actor = Actor::person(user(actor));
    let mut tx = s.graph.begin().await.unwrap();
    let mut ctx = ExecCtx {
        actor: &actor,
        call_id: Some("test"),
        now_ms: 0,
        kinds,
        keys: &mut s.keys,
    };
    let done = execute(tx.as_mut(), &mut ctx, &action).await.unwrap();
    tx.commit().await.unwrap();
    done.node.key
}

pub async fn create(s: &mut Stores, actor: &str, name: &str, parent: Option<&NodeKey>) -> NodeKey {
    let mut input = json!({ "name": name, "kind": "n" });
    if let Some(p) = parent {
        input["parent"] = json!(p.to_string());
    }
    act(s, actor, "space.create", input).await
}
