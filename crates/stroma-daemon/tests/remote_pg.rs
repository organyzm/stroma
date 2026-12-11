// SPDX-License-Identifier: AGPL-3.0-or-later
//! Remote nodes over Postgres (stroma-13 part B): the servers of an organisation (an owner only), an offer by an owner
//! of the parent, the child's half written only once the parent confirmed, the roles that come down applied on the
//! child and withdrawn past the threshold or when the parent unlinks, moving a node below a remote parent, the statuses
//! when one side fails. Two databases stand for the two servers; the transport calls the other side's handlers. Run
//! against the Postgres service of the CI (STROMA_TEST_DATABASE_URL); skipped locally when it is not set.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use stroma_authz::{AuthzStore, Engine, PgAuthzStore, Write, WriteCtx};
use stroma_capabilities::Registry;
use stroma_daemon::import::Importer;
use stroma_daemon::remote::{
    CONFIRM_PATH, Peer, Placement, ROLES_PATH, Remote, RemoteSettings, ServersEdit,
};
use stroma_daemon::transfer::TransferKey;
use stroma_graph::import::ImportFile;
use stroma_graph::ports::store::GraphStore;
use stroma_graph::{Actor, KindSet, NodeKey, UserId};
use stroma_matrix::testing::FakeMatrix;
use stroma_store::PgStore;

const ONE: &str = "@stroma:one.example";
const TWO: &str = "@stroma:two.example";
const ALICE: &str = "@alice:one.example";
const BOB: &str = "@bob:one.example";
const DAN: &str = "@dan:one.example";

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

async fn count(store: &PgStore, q: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(q.to_owned()))
        .fetch_one(store.pool())
        .await
        .unwrap()
}

fn user(u: &str) -> UserId {
    UserId::parse(u).unwrap()
}

/// The parent's Stroma, reached in process; `down` stands for a stopped server.
#[derive(Default)]
struct Loop {
    parent: OnceLock<Remote>,
    down: AtomicBool,
}

#[async_trait]
impl Peer for Loop {
    async fn post(&self, _url: &str, path: &str, doc: &Value) -> Result<(u16, Value), String> {
        if self.down.load(Ordering::SeqCst) {
            return Err("unreachable (stopped)".into());
        }
        let p = self.parent.get().ok_or("no parent")?;
        let r = match path {
            CONFIRM_PATH => p.on_confirm(doc).await,
            ROLES_PATH => p.on_roles(doc).await,
            other => return Err(format!("no route {other}")),
        };
        Ok(match r {
            Ok(v) => (200, v),
            Err((code, why)) => (code, json!({ "refused": why })),
        })
    }
}

async fn role(
    store: &PgStore,
    model: &stroma_authz::Model,
    who: &str,
    node: &str,
) -> Option<String> {
    let graph: Arc<dyn GraphStore> = Arc::new(store.clone());
    let authz: Arc<dyn AuthzStore> = Arc::new(PgAuthzStore::new(store.clone()));
    Engine::new(Arc::new(model.clone()), graph, authz)
        .role_of(&user(who), &NodeKey::parse(node).unwrap())
        .await
        .unwrap()
}

async fn import(
    store: &PgStore,
    fake: &FakeMatrix,
    me: &str,
    kinds: &KindSet,
    model: &stroma_authz::Model,
    file: Value,
) {
    let registry = Registry::new();
    let importer = Importer {
        store,
        matrix: fake,
        kinds: kinds.clone(),
        model,
        registry: &registry,
        sealer: None,
        actor: Actor::person(user(me)),
    };
    let file: ImportFile = serde_json::from_value(file).unwrap();
    let report = importer.run(&file, true).await;
    assert!(report.ok(), "{report:?}");
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn a_member_of_a_remote_parent_gets_her_rights_below_it_until_the_parent_falls_silent() {
    let (Some(one), Some(two)) = (fresh_store().await, fresh_store().await) else {
        return;
    };
    let model = stroma_authz::Model::from_yaml(stroma_authz::model::DEFAULT_MODEL_YAML).unwrap();
    let kinds = KindSet::from_yaml(include_str!("../../../kinds/organyzm.yaml")).unwrap();
    let key1 = Arc::new(TransferKey::from_seed_hex(&"01".repeat(32)).unwrap());
    let key2 = Arc::new(TransferKey::from_seed_hex(&"02".repeat(32)).unwrap());
    let fake1 = FakeMatrix::new(ONE);
    let org_room = fake1.create_as(ONE, true, "Org");

    // Server 1: an organisation (Alice owner) and a team (Bob member). Server 2: Alice's own organisation with a team.
    import(&one, &fake1, ONE, &kinds, &model, json!({ "format": "stroma.import.v1", "source": "test", "nodes": [
        {"id": "org1", "key": "a1b2c3", "name": "Org", "kind": "organization", "room": org_room, "origin": "created",
         "roles": {ALICE: "owner"}},
        {"id": "team1", "key": "d4e5f6", "name": "Team", "kind": "team", "parents": ["org1"],
         "roles": {BOB: "member"}}]})).await;
    import(&two, &FakeMatrix::new(TWO), TWO, &kinds, &model, json!({ "format": "stroma.import.v1", "source": "test", "nodes": [
        {"id": "org2", "key": "k2k2k2", "name": "Local", "kind": "organization", "roles": {ALICE: "owner"}},
        {"id": "team2", "key": "m3m3m3", "name": "Moved", "kind": "team", "parents": ["org2"]}]})).await;

    let settings = RemoteSettings {
        refresh_secs: 1,
        stale_after_secs: 1,
        timeout_secs: 1,
    };
    let r1 = Remote {
        store: one.clone(),
        matrix: Arc::new(fake1.clone()),
        model: Arc::new(model.clone()),
        kinds: kinds.clone(),
        key: Some(key1.clone()),
        trusted: vec![key2.public_hex()],
        server_name: "one.example".into(),
        public_url: Some("https://stroma.one.example".into()),
        settings,
        peer: Arc::new(Loop::default()),
    };
    let link = Arc::new(Loop::default());
    let _ = link.parent.set(r1.clone());
    let r2 = Remote {
        store: two.clone(),
        matrix: Arc::new(FakeMatrix::new(TWO)),
        model: Arc::new(model.clone()),
        kinds: kinds.clone(),
        key: Some(key2.clone()),
        trusted: vec![key1.public_hex()],
        server_name: "two.example".into(),
        public_url: Some("https://stroma.two.example".into()),
        settings,
        peer: link.clone(),
    };

    // B1: the servers of the organisation, by an owner only; published in its room.
    let add = ServersEdit::Add {
        server: "two.example".into(),
        key: key2.public_hex(),
    };
    let e = r1
        .servers("a1b2c3", &user(BOB), add.clone())
        .await
        .unwrap_err();
    assert!(e.contains("not an owner"), "{e}");
    assert_eq!(count(&one, "SELECT count(*) FROM remote_servers").await, 0);
    let e = r1
        .servers("d4e5f6", &user(ALICE), add.clone())
        .await
        .unwrap_err();
    assert!(e.contains("not a root"), "{e}");
    let v = r1.servers("a1b2c3", &user(ALICE), add).await.unwrap();
    assert_eq!(v["servers"].as_array().unwrap().len(), 1);
    assert_eq!(v["published"], json!(true));

    // B2: an offer by an owner of the parent, to a listed server only.
    let e = r1
        .offer("d4e5f6", "two.example", &user(BOB), None, 3600)
        .await
        .unwrap_err();
    assert!(e.contains("not an owner"), "{e}");
    let e = r1
        .offer("d4e5f6", "three.example", &user(ALICE), None, 3600)
        .await
        .unwrap_err();
    assert!(e.contains("not among the servers"), "{e}");
    let offer = r1
        .offer("d4e5f6", "two.example", &user(ALICE), None, 3600)
        .await
        .unwrap();
    let id = offer["id"].as_str().unwrap().to_owned();
    assert_eq!(
        count(
            &one,
            "SELECT count(*) FROM remote_links WHERE state = 'offered'"
        )
        .await,
        1
    );

    // B3: refused when changed after signing; then accepted: written once the parent confirmed.
    let mut changed = offer.clone();
    changed["child_kinds"] = json!(["organization"]);
    let v = r2
        .accept(
            &changed.to_string(),
            &user(ALICE),
            &Placement::Create {
                name: "X".into(),
                kind: "organization".into(),
            },
        )
        .await;
    assert_eq!(v["status"], json!("refused"), "{v}");
    assert!(
        v["reason"].as_str().unwrap().contains("bad signature"),
        "{v}"
    );
    let v = r2
        .accept(
            &offer.to_string(),
            &user(ALICE),
            &Placement::Create {
                name: "Branch".into(),
                kind: "organization".into(),
            },
        )
        .await;
    assert_eq!(
        v["status"],
        json!("refused"),
        "a team takes no organisation: {v}"
    );
    let v = r2
        .accept(
            &offer.to_string(),
            &user(ALICE),
            &Placement::Create {
                name: "Branch".into(),
                kind: "team".into(),
            },
        )
        .await;
    assert_eq!(v["status"], json!("done"), "{v}");
    let child = v["node"].as_str().unwrap().to_owned();
    assert_eq!(
        count(
            &one,
            "SELECT count(*) FROM remote_links WHERE state = 'active' AND side = 'parent'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &two,
            "SELECT count(*) FROM remote_links WHERE state = 'active' AND side = 'child'"
        )
        .await,
        1
    );
    let v = r2
        .accept(
            &offer.to_string(),
            &user(ALICE),
            &Placement::Create {
                name: "Again".into(),
                kind: "team".into(),
            },
        )
        .await;
    assert_eq!(v["status"], json!("refused"), "an offer is used once: {v}");

    // B4: the roles that come down, applied on the child.
    let s = r2.sync_once().await.unwrap();
    assert_eq!(s[0]["state"], json!("fresh"), "{s}");
    assert_eq!(
        role(&two, &model, BOB, &child).await.as_deref(),
        Some("member")
    );
    assert_eq!(
        role(&two, &model, ALICE, &child).await.as_deref(),
        Some("owner")
    );
    assert_eq!(role(&two, &model, DAN, &child).await, None);
    // A change at the parent reaches the child at the next pass.
    let authz1 = PgAuthzStore::new(one.clone());
    let team = NodeKey::parse("d4e5f6").unwrap();
    authz1
        .write(
            &Write::Grant {
                node: team.clone(),
                user: user(DAN),
                role: "guest".into(),
            },
            &WriteCtx::default(),
        )
        .await
        .unwrap();
    r2.sync_once().await.unwrap();
    assert_eq!(
        role(&two, &model, DAN, &child).await.as_deref(),
        Some("guest")
    );
    authz1
        .write(
            &Write::Revoke {
                node: team.clone(),
                user: user(DAN),
            },
            &WriteCtx::default(),
        )
        .await
        .unwrap();
    r2.sync_once().await.unwrap();
    assert_eq!(role(&two, &model, DAN, &child).await, None);

    // B5: the parent silent beyond the threshold: withdrawn; back when it answers again.
    link.down.store(true, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    let s = r2.sync_once().await.unwrap();
    assert_eq!(s[0]["state"], json!("stale"), "{s}");
    assert_eq!(role(&two, &model, BOB, &child).await, None);
    // B3: accepting while the parent is unreachable writes nothing here.
    let offer2 = r1
        .offer("d4e5f6", "two.example", &user(ALICE), None, 3600)
        .await
        .unwrap();
    let v = r2
        .accept(
            &offer2.to_string(),
            &user(ALICE),
            &Placement::Create {
                name: "Down".into(),
                kind: "team".into(),
            },
        )
        .await;
    assert_eq!(v["status"], json!("parent_unreachable"), "{v}");
    assert_eq!(
        count(&two, "SELECT count(*) FROM nodes WHERE name = 'Down'").await,
        0
    );
    link.down.store(false, Ordering::SeqCst);
    let s = r2.sync_once().await.unwrap();
    assert_eq!(s[0]["state"], json!("fresh"), "{s}");
    assert_eq!(
        role(&two, &model, BOB, &child).await.as_deref(),
        Some("member")
    );

    // Moving a team of server 2 below the remote parent: an owner of it only.
    let offer3 = r1
        .offer("d4e5f6", "two.example", &user(ALICE), Some("m3m3m3"), 3600)
        .await
        .unwrap();
    let v = r2
        .accept(
            &offer3.to_string(),
            &user(BOB),
            &Placement::Move {
                node: "m3m3m3".into(),
            },
        )
        .await;
    assert_eq!(v["status"], json!("refused"), "{v}");
    let v = r2
        .accept(
            &offer3.to_string(),
            &user(ALICE),
            &Placement::Move {
                node: "m3m3m3".into(),
            },
        )
        .await;
    assert_eq!(v["status"], json!("done"), "{v}");
    assert_eq!(
        count(&two, "SELECT count(*) FROM edges WHERE child = 'm3m3m3'").await,
        0
    );
    r2.sync_once().await.unwrap();
    assert_eq!(
        role(&two, &model, BOB, "m3m3m3").await.as_deref(),
        Some("member")
    );

    // B5: the link removed at the parent: refused at once (declared on one side only).
    let e = r1.unlink(&id, &user(BOB)).await.unwrap_err();
    assert!(e.contains("not an owner"), "{e}");
    r1.unlink(&id, &user(ALICE)).await.unwrap();
    let s = r2.sync_once().await.unwrap();
    let mine = s
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["link"] == json!(id))
        .unwrap()
        .clone();
    assert_eq!(mine["state"], json!("refused"), "{s}");
    assert_eq!(role(&two, &model, BOB, &child).await, None);
    assert_eq!(
        role(&two, &model, BOB, "m3m3m3").await.as_deref(),
        Some("member")
    );

    // B3: an offer withdrawn before it is accepted: refused by the parent, nothing written here.
    let offer4 = r1
        .offer("d4e5f6", "two.example", &user(ALICE), None, 3600)
        .await
        .unwrap();
    r1.unlink(offer4["id"].as_str().unwrap(), &user(ALICE))
        .await
        .unwrap();
    let v = r2
        .accept(
            &offer4.to_string(),
            &user(ALICE),
            &Placement::Create {
                name: "Late".into(),
                kind: "team".into(),
            },
        )
        .await;
    assert_eq!(v["status"], json!("refused_by_parent"), "{v}");
    assert_eq!(
        count(&two, "SELECT count(*) FROM nodes WHERE name = 'Late'").await,
        0
    );

    let l = r2.list().await.unwrap();
    assert_eq!(l["links"].as_array().unwrap().len(), 2);
}
