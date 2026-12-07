// SPDX-License-Identifier: AGPL-3.0-or-later
//! [`PgStore`]: the Postgres implementation of the graph store port.

use std::collections::BTreeSet;
use std::fmt;

use async_trait::async_trait;
use sqlx::postgres::{PgPool, PgPoolOptions, PgRow};
use sqlx::{Postgres, Row, Transaction};
use stroma_graph::ports::store::{GraphStore, GraphTx, JournalEntry, StoreError};
use stroma_graph::{
    Change, Hydration, KindName, KindSet, Node, NodeId, NodeKey, NodeRef, Resolved, RoomId,
    RoomOrigin, Slug, SlugMatch,
};

use crate::{ancestors, db_err, decode_err, locks, outbox};

/// Migrations of the store (`crates/stroma-store/migrations`).
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// The Postgres store.
#[derive(Debug, Clone)]
pub struct PgStore {
    pool: PgPool,
}

impl PgStore {
    pub async fn connect(url: &str) -> Result<Self, StoreError> {
        let pool = PgPoolOptions::new()
            .max_connections(10)
            .connect(url)
            .await
            .map_err(db_err)?;
        Ok(Self { pool })
    }

    pub fn from_pool(pool: PgPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Applies pending migrations.
    pub async fn migrate(&self) -> Result<(), StoreError> {
        MIGRATOR
            .run(&self.pool)
            .await
            .map_err(|e| StoreError::Backend(e.to_string()))
    }

    /// A transaction with the concrete type (bulk imports, measures).
    pub async fn begin_pg(&self) -> Result<PgTx, StoreError> {
        let tx = self.pool.begin().await.map_err(db_err)?;
        Ok(PgTx {
            tx,
            locked: BTreeSet::new(),
            outbox_locked: false,
        })
    }

    /// Stores a kind set; `activate` makes it the only active one.
    pub async fn save_kind_set(&self, set: &KindSet, activate: bool) -> Result<(), StoreError> {
        let body = serde_json::to_value(set).map_err(|e| StoreError::Backend(e.to_string()))?;
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        if activate {
            sqlx::query("UPDATE kindsets SET active = false WHERE active AND name <> $1")
                .bind(&set.name)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
        }
        sqlx::query(
            "INSERT INTO kindsets (name, version, body, active) VALUES ($1, $2, $3, $4)
             ON CONFLICT (name) DO UPDATE SET version = EXCLUDED.version, body = EXCLUDED.body,
               active = CASE WHEN $4 THEN true ELSE kindsets.active END, updated_at = now()",
        )
        .bind(&set.name)
        .bind(i64::from(set.version))
        .bind(body)
        .bind(activate)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(db_err)
    }

    /// The active kind set, if any.
    pub async fn active_kind_set(&self) -> Result<Option<KindSet>, StoreError> {
        let body: Option<serde_json::Value> =
            sqlx::query_scalar("SELECT body FROM kindsets WHERE active")
                .fetch_optional(&self.pool)
                .await
                .map_err(db_err)?;
        body.map(|b| KindSet::from_json(b).map_err(|e| decode_err("kind set", e)))
            .transpose()
    }
}

#[async_trait]
impl GraphStore for PgStore {
    async fn begin(&self) -> Result<Box<dyn GraphTx>, StoreError> {
        Ok(Box::new(self.begin_pg().await?))
    }
}

/// A transaction of [`PgStore`].
pub struct PgTx {
    tx: Transaction<'static, Postgres>,
    locked: BTreeSet<i32>,
    outbox_locked: bool,
}

impl fmt::Debug for PgTx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgTx")
            .field("locked_roots", &self.locked.len())
            .field("outbox_locked", &self.outbox_locked)
            .finish()
    }
}

/// Columns of a full node (`parents` ordered, the carrier first).
const NODE_COLS: &str = "
    SELECT n.key, n.slug, n.name, n.kind, n.archived, n.hydration, n.room_id, n.room_origin, n.version,
           COALESCE((SELECT array_agg(e.parent ORDER BY e.position) FROM edges e WHERE e.child = n.key), '{}'::text[]) AS parents
      FROM nodes n";

const NODE_SELECT: &str = "
    SELECT n.key, n.slug, n.name, n.kind, n.archived, n.hydration, n.room_id, n.room_origin, n.version,
           COALESCE((SELECT array_agg(e.parent ORDER BY e.position) FROM edges e WHERE e.child = n.key), '{}'::text[]) AS parents
      FROM nodes n WHERE n.key = $1";

impl PgTx {
    async fn nodes_where(
        &mut self,
        filter: &str,
        bind: Option<&str>,
    ) -> Result<Vec<Node>, StoreError> {
        let sql = format!("{NODE_COLS} WHERE {filter} ORDER BY n.created_at, n.key");
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
        if let Some(b) = bind {
            q = q.bind(b);
        }
        let rows = q.fetch_all(self.conn()).await.map_err(db_err)?;
        rows.iter().map(row_to_node).collect()
    }
}

fn key(s: &str) -> Result<NodeKey, StoreError> {
    NodeKey::parse(s).map_err(|e| decode_err("key", e))
}

fn row_to_node(row: &PgRow) -> Result<Node, StoreError> {
    let get = |e: sqlx::Error| decode_err("node", e);
    let hydration: String = row.try_get("hydration").map_err(get)?;
    let room_id: Option<String> = row.try_get("room_id").map_err(get)?;
    let room_origin: Option<String> = row.try_get("room_origin").map_err(get)?;
    let hydration = match (hydration.as_str(), room_id, room_origin) {
        ("dormant", _, _) => Hydration::Dormant,
        ("requested", _, _) => Hydration::Requested,
        ("ready", Some(r), Some(o)) => Hydration::Ready {
            room_id: RoomId::parse(&r).map_err(|e| decode_err("room id", e))?,
            origin: RoomOrigin::parse(&o).ok_or_else(|| decode_err("room origin", o))?,
        },
        (other, _, _) => return Err(decode_err("hydration", other)),
    };
    let parents: Vec<String> = row.try_get("parents").map_err(get)?;
    Ok(Node {
        key: key(row.try_get::<&str, _>("key").map_err(get)?)?,
        slug: Slug::parse(row.try_get::<&str, _>("slug").map_err(get)?)
            .map_err(|e| decode_err("slug", e))?,
        name: row.try_get("name").map_err(get)?,
        kind: KindName::parse(row.try_get::<&str, _>("kind").map_err(get)?)
            .map_err(|e| decode_err("kind", e))?,
        parents: parents.iter().map(|p| key(p)).collect::<Result<_, _>>()?,
        archived: row.try_get("archived").map_err(get)?,
        hydration,
        version: row.try_get("version").map_err(get)?,
    })
}

fn room_cols(h: &Hydration) -> (Option<&str>, Option<&'static str>) {
    match h {
        Hydration::Ready { room_id, origin } => (Some(room_id.as_str()), Some(origin.as_str())),
        _ => (None, None),
    }
}

impl PgTx {
    /// The connection of this transaction, for tables other crates own
    /// (stroma-authz: roles, visibility, its log), in the same transaction.
    pub fn conn(&mut self) -> &mut sqlx::PgConnection {
        &mut self.tx
    }

    pub async fn commit_pg(self) -> Result<(), StoreError> {
        self.tx.commit().await.map_err(db_err)
    }

    pub async fn rollback_pg(self) -> Result<(), StoreError> {
        self.tx.rollback().await.map_err(db_err)
    }

    /// Every row of the ancestors table, as seen by this transaction.
    pub async fn ancestor_rows(&mut self) -> Result<Vec<(NodeKey, NodeKey, u64)>, StoreError> {
        ancestors::all_rows(self.conn()).await
    }

    /// Every edge, as (child, ordered parents), as seen by this transaction.
    pub async fn parent_lists(&mut self) -> Result<Vec<(NodeKey, Vec<NodeKey>)>, StoreError> {
        let rows: Vec<(String, Vec<String>)> = sqlx::query_as(
            "SELECT n.key, COALESCE(array_agg(e.parent ORDER BY e.position) FILTER (WHERE e.parent IS NOT NULL), '{}'::text[])
               FROM nodes n LEFT JOIN edges e ON e.child = n.key GROUP BY n.key ORDER BY n.key",
        )
        .fetch_all(self.conn())
        .await
        .map_err(db_err)?;
        rows.into_iter()
            .map(|(c, ps)| {
                Ok((
                    key(&c)?,
                    ps.iter().map(|p| key(p)).collect::<Result<_, _>>()?,
                ))
            })
            .collect()
    }
}

#[async_trait]
impl GraphTx for PgTx {
    async fn lock_for(&mut self, nodes: &[NodeKey]) -> Result<(), StoreError> {
        let mut held = std::mem::take(&mut self.locked);
        let res = locks::lock_roots(self.conn(), nodes, &mut held).await;
        self.locked = held;
        res
    }

    async fn node(&mut self, key: &NodeKey) -> Result<Option<Node>, StoreError> {
        let row = sqlx::query(NODE_SELECT)
            .bind(key.as_str())
            .fetch_optional(self.conn())
            .await
            .map_err(db_err)?;
        row.as_ref().map(row_to_node).transpose()
    }

    async fn resolve(&mut self, r: &NodeRef) -> Result<Option<Resolved>, StoreError> {
        let k = r.key();
        let slug: Option<String> = sqlx::query_scalar("SELECT slug FROM nodes WHERE key = $1")
            .bind(k.as_str())
            .fetch_optional(self.conn())
            .await
            .map_err(db_err)?;
        let Some(slug) = slug else {
            return Ok(None);
        };
        let current = Slug::parse(&slug).map_err(|e| decode_err("slug", e))?;
        let matched = match r {
            NodeRef::Key(_) => SlugMatch::Absent,
            NodeRef::Id(id) if id.slug == current => SlugMatch::Current,
            NodeRef::Id(id) => {
                let former: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM slug_history WHERE key = $1 AND slug = $2)",
                )
                .bind(k.as_str())
                .bind(id.slug.as_str())
                .fetch_one(self.conn())
                .await
                .map_err(db_err)?;
                if former {
                    SlugMatch::Former
                } else {
                    SlugMatch::Unknown
                }
            }
        };
        Ok(Some(Resolved {
            key: k.clone(),
            canonical: NodeId::new(current, k.clone()),
            slug: matched,
        }))
    }

    async fn children(&mut self, key: &NodeKey) -> Result<Vec<NodeKey>, StoreError> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT child FROM edges WHERE parent = $1 ORDER BY created_at, child",
        )
        .bind(key.as_str())
        .fetch_all(self.conn())
        .await
        .map_err(db_err)?;
        rows.iter().map(|s| self::key(s)).collect()
    }

    async fn ancestors(&mut self, key: &NodeKey) -> Result<BTreeSet<NodeKey>, StoreError> {
        ancestors::ancestors_of(self.conn(), key).await
    }

    async fn is_ancestor(
        &mut self,
        ancestor: &NodeKey,
        node: &NodeKey,
    ) -> Result<bool, StoreError> {
        ancestors::is_ancestor(self.conn(), ancestor, node).await
    }

    async fn descendants(&mut self, key: &NodeKey) -> Result<Vec<NodeKey>, StoreError> {
        ancestors::descendants_of(self.conn(), key).await
    }

    async fn has_archived_ancestor(&mut self, key: &NodeKey) -> Result<bool, StoreError> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM ancestors a JOIN nodes n ON n.key = a.ancestor WHERE a.node = $1 AND n.archived)",
        )
        .bind(key.as_str())
        .fetch_one(self.conn())
        .await
        .map_err(db_err)
    }

    async fn roots(&mut self) -> Result<Vec<Node>, StoreError> {
        self.nodes_where(
            "NOT EXISTS (SELECT 1 FROM edges e WHERE e.child = n.key)",
            None,
        )
        .await
    }

    async fn node_by_room(&mut self, room_id: &RoomId) -> Result<Option<Node>, StoreError> {
        Ok(self
            .nodes_where("n.room_id = $1", Some(room_id.as_str()))
            .await?
            .into_iter()
            .next())
    }

    async fn hydrated(&mut self) -> Result<Vec<Node>, StoreError> {
        self.nodes_where("n.room_id IS NOT NULL", None).await
    }

    async fn nodes_below(&mut self, key: &NodeKey) -> Result<Vec<Node>, StoreError> {
        self.nodes_where(
            "n.key IN (SELECT a.node FROM ancestors a WHERE a.ancestor = $1)",
            Some(key.as_str()),
        )
        .await
    }

    async fn insert_node(&mut self, node: &Node) -> Result<(), StoreError> {
        let (room_id, origin) = room_cols(&node.hydration);
        sqlx::query(
            "INSERT INTO nodes (key, slug, name, kind, archived, hydration, room_id, room_origin, version)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1)",
        )
        .bind(node.key.as_str())
        .bind(node.slug.as_str())
        .bind(&node.name)
        .bind(node.kind.as_str())
        .bind(node.archived)
        .bind(node.hydration.state())
        .bind(room_id)
        .bind(origin)
        .execute(self.conn())
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn update_node(&mut self, node: &Node) -> Result<(), StoreError> {
        let (room_id, origin) = room_cols(&node.hydration);
        let done = sqlx::query(
            "UPDATE nodes SET slug = $2, name = $3, kind = $4, archived = $5, hydration = $6, room_id = $7,
                    room_origin = $8, version = version + 1, updated_at = now()
              WHERE key = $1",
        )
        .bind(node.key.as_str())
        .bind(node.slug.as_str())
        .bind(&node.name)
        .bind(node.kind.as_str())
        .bind(node.archived)
        .bind(node.hydration.state())
        .bind(room_id)
        .bind(origin)
        .execute(self.conn())
        .await
        .map_err(db_err)?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound(node.key.to_string()));
        }
        Ok(())
    }

    async fn add_edge(&mut self, parent: &NodeKey, child: &NodeKey) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO edges (child, parent, position)
             VALUES ($1, $2, COALESCE((SELECT max(position) + 1 FROM edges WHERE child = $1), 0))",
        )
        .bind(child.as_str())
        .bind(parent.as_str())
        .execute(self.conn())
        .await
        .map_err(db_err)?;
        ancestors::link(self.conn(), parent, child).await
    }

    async fn remove_edge(&mut self, parent: &NodeKey, child: &NodeKey) -> Result<(), StoreError> {
        let done = sqlx::query("DELETE FROM edges WHERE child = $1 AND parent = $2")
            .bind(child.as_str())
            .bind(parent.as_str())
            .execute(self.conn())
            .await
            .map_err(db_err)?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("edge {parent} -> {child}")));
        }
        ancestors::unlink(self.conn(), parent, child).await
    }

    async fn replace_edge(
        &mut self,
        child: &NodeKey,
        from: &NodeKey,
        to: &NodeKey,
    ) -> Result<(), StoreError> {
        ancestors::unlink(self.conn(), from, child).await?;
        let done = sqlx::query(
            "UPDATE edges SET parent = $3, created_at = now() WHERE child = $1 AND parent = $2",
        )
        .bind(child.as_str())
        .bind(from.as_str())
        .bind(to.as_str())
        .execute(self.conn())
        .await
        .map_err(db_err)?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("edge {from} -> {child}")));
        }
        ancestors::link(self.conn(), to, child).await
    }

    async fn record_slug(&mut self, key: &NodeKey, old: &Slug) -> Result<(), StoreError> {
        sqlx::query("INSERT INTO slug_history (key, slug) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(key.as_str())
            .bind(old.as_str())
            .execute(self.conn())
            .await
            .map_err(db_err)?;
        Ok(())
    }

    async fn append_change(&mut self, change: &Change) -> Result<i64, StoreError> {
        let mut locked = self.outbox_locked;
        let res = outbox::append(self.conn(), &mut locked, change).await;
        self.outbox_locked = locked;
        res
    }

    async fn journal(&mut self, entry: &JournalEntry) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO action_calls (call_id, action, actor, actor_kind, input, status, reason, output, at_ms,
               actor_proof)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
             ON CONFLICT (call_id) DO UPDATE SET status = EXCLUDED.status, reason = EXCLUDED.reason,
               output = EXCLUDED.output, updated_at = now()",
        )
        .bind(&entry.call_id)
        .bind(&entry.action)
        .bind(entry.actor.user.as_str())
        .bind(entry.actor.kind.as_str())
        .bind(&entry.input)
        .bind(entry.status.as_str())
        .bind(entry.reason.as_deref())
        .bind(entry.output.as_ref())
        .bind(entry.at_ms)
        .bind(if entry.actor.proof.is_server() {
            None
        } else {
            serde_json::to_value(&entry.actor.proof).ok()
        })
        .execute(self.conn())
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn commit(self: Box<Self>) -> Result<(), StoreError> {
        self.tx.commit().await.map_err(db_err)
    }

    async fn rollback(self: Box<Self>) -> Result<(), StoreError> {
        self.tx.rollback().await.map_err(db_err)
    }
}
