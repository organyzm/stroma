// SPDX-License-Identifier: AGPL-3.0-or-later
//! [`PgStore`]: the Postgres implementation of the graph store port.

use std::collections::BTreeSet;
use std::fmt;

use async_trait::async_trait;
use sqlx::postgres::{PgPool, PgPoolOptions, PgRow};
use sqlx::{Postgres, Row, Transaction};
use stroma_graph::ids::Alias;
use stroma_graph::ports::held::{HeldCall, HeldEvent, HeldState, Level, Solicitation};
use stroma_graph::ports::store::{CallStatus, GraphStore, GraphTx, JournalEntry, StoreError};
use stroma_graph::{
    Actor, ActorKind, Change, Hydration, KindName, KindSet, Node, NodeId, NodeKey, NodeRef, Proof,
    Resolved, RoomId, RoomOrigin, Slug, SlugMatch, UserId,
};

use crate::{ancestors, db_err, decode_err, locks, outbox};

/// The columns of a journaled call, read by [`row_to_journal`].
macro_rules! call_select {
    () => {
        "SELECT call_id, action, actor, actor_kind, input, status, reason, output, at_ms, actor_proof, actor_agent,
                parent_call
           FROM action_calls"
    };
}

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
    SELECT n.key, n.slug, n.name, n.kind, n.archived, n.hydration, n.room_id, n.room_origin, n.version, n.description,
           COALESCE((SELECT array_agg(e.parent ORDER BY e.position) FROM edges e WHERE e.child = n.key), '{}'::text[]) AS parents
      FROM nodes n";

const NODE_SELECT: &str = "
    SELECT n.key, n.slug, n.name, n.kind, n.archived, n.hydration, n.room_id, n.room_origin, n.version, n.description,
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
        description: row.try_get("description").map_err(get)?,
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
            "INSERT INTO nodes (key, slug, name, kind, archived, hydration, room_id, room_origin, version, description)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, $9)",
        )
        .bind(node.key.as_str())
        .bind(node.slug.as_str())
        .bind(&node.name)
        .bind(node.kind.as_str())
        .bind(node.archived)
        .bind(node.hydration.state())
        .bind(room_id)
        .bind(origin)
        .bind(node.description.as_deref())
        .execute(self.conn())
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn update_node(&mut self, node: &Node) -> Result<(), StoreError> {
        let (room_id, origin) = room_cols(&node.hydration);
        let done = sqlx::query(
            "UPDATE nodes SET slug = $2, name = $3, kind = $4, archived = $5, hydration = $6, room_id = $7,
                    room_origin = $8, description = $9, version = version + 1, updated_at = now()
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
        .bind(node.description.as_deref())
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

    async fn alias(&mut self, alias: &Alias) -> Result<Option<NodeKey>, StoreError> {
        let key: Option<String> =
            sqlx::query_scalar("SELECT key FROM node_aliases WHERE alias = $1")
                .bind(alias.as_str())
                .fetch_optional(self.conn())
                .await
                .map_err(db_err)?;
        key.map(|k| NodeKey::parse(&k).map_err(|e| decode_err("key", e)))
            .transpose()
    }

    async fn add_alias(&mut self, alias: &Alias, key: &NodeKey) -> Result<(), StoreError> {
        let owner: String = sqlx::query_scalar(
            "INSERT INTO node_aliases (alias, key) VALUES ($1, $2)
             ON CONFLICT (alias) DO UPDATE SET alias = EXCLUDED.alias
             RETURNING key",
        )
        .bind(alias.as_str())
        .bind(key.as_str())
        .fetch_one(self.conn())
        .await
        .map_err(db_err)?;
        if owner == key.as_str() {
            Ok(())
        } else {
            Err(StoreError::Conflict(format!(
                "alias {alias} already names {owner}"
            )))
        }
    }

    async fn set_predecessor(&mut self, key: &NodeKey, room: &RoomId) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO node_predecessors (node, room_id) VALUES ($1, $2)
             ON CONFLICT (node) DO UPDATE SET room_id = EXCLUDED.room_id",
        )
        .bind(key.as_str())
        .bind(room.as_str())
        .execute(self.conn())
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn predecessor(&mut self, key: &NodeKey) -> Result<Option<RoomId>, StoreError> {
        let room: Option<String> =
            sqlx::query_scalar("SELECT room_id FROM node_predecessors WHERE node = $1")
                .bind(key.as_str())
                .fetch_optional(self.conn())
                .await
                .map_err(db_err)?;
        room.map(|r| RoomId::parse(&r).map_err(|e| decode_err("room_id", e)))
            .transpose()
    }

    async fn transfer_hold(&mut self, key: &NodeKey) -> Result<Option<String>, StoreError> {
        sqlx::query_scalar(
            "SELECT package_id FROM transfers WHERE direction = 'out' AND state IN ('frozen', 'closed', 'purged')
               AND (root = $1 OR root IN (SELECT ancestor FROM ancestors WHERE node = $1))
             ORDER BY created_at_ms DESC LIMIT 1",
        )
        .bind(key.as_str())
        .fetch_optional(self.conn())
        .await
        .map_err(db_err)
    }

    async fn aliases(&mut self, key: &NodeKey) -> Result<Vec<Alias>, StoreError> {
        let rows: Vec<String> =
            sqlx::query_scalar("SELECT alias FROM node_aliases WHERE key = $1 ORDER BY alias")
                .bind(key.as_str())
                .fetch_all(self.conn())
                .await
                .map_err(db_err)?;
        rows.iter()
            .map(|a| Alias::parse(a).map_err(|e| decode_err("alias", e)))
            .collect()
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
               actor_proof, actor_agent, parent_call)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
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
        .bind(entry.actor.agent.as_ref().map(UserId::as_str))
        .bind(entry.parent_call.as_deref())
        .execute(self.conn())
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn call_status(&mut self, call_id: &str) -> Result<Option<CallStatus>, StoreError> {
        let status: Option<String> =
            sqlx::query_scalar("SELECT status FROM action_calls WHERE call_id = $1")
                .bind(call_id)
                .fetch_optional(self.conn())
                .await
                .map_err(db_err)?;
        status
            .map(|s| CallStatus::parse(&s).ok_or_else(|| decode_err("call status", &s)))
            .transpose()
    }

    async fn call(&mut self, call_id: &str) -> Result<Option<JournalEntry>, StoreError> {
        let row = sqlx::query(concat!(call_select!(), " WHERE call_id = $1"))
            .bind(call_id)
            .fetch_optional(self.conn())
            .await
            .map_err(db_err)?;
        row.as_ref().map(row_to_journal).transpose()
    }

    async fn calls_of(
        &mut self,
        user: &UserId,
        before: Option<(i64, String)>,
        limit: u32,
    ) -> Result<Vec<JournalEntry>, StoreError> {
        let (at, id) = before.unzip();
        let rows = sqlx::query(concat!(
            call_select!(),
            " WHERE actor = $1 AND ($2::bigint IS NULL OR (at_ms, call_id) < ($2, $3))
             ORDER BY at_ms DESC, call_id DESC LIMIT $4"
        ))
        .bind(user.as_str())
        .bind(at)
        .bind(id)
        .bind(i64::from(limit))
        .fetch_all(self.conn())
        .await
        .map_err(db_err)?;
        rows.iter().map(row_to_journal).collect()
    }

    async fn insert_held(&mut self, held: &HeldCall) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO held_calls (call_id, action, actor, input, node_key, approver, reason, state, held_at_ms,
               expires_at_ms, decided_by, decided_at_ms, note, output, flow, flow_state, updated_at_ms, level)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18)",
        )
        .bind(&held.call_id)
        .bind(&held.action)
        .bind(to_json(&held.actor)?)
        .bind(&held.input)
        .bind(held.node.as_ref().map(NodeKey::as_str))
        .bind(to_json(&held.by)?)
        .bind(&held.reason)
        .bind(held.state.as_str())
        .bind(held.held_at_ms)
        .bind(held.expires_at_ms)
        .bind(held.decided_by.as_ref().map(to_json).transpose()?)
        .bind(held.decided_at_ms)
        .bind(held.note.as_deref())
        .bind(held.output.as_ref())
        .bind(&held.flow)
        .bind(&held.flow_state)
        .bind(held.updated_at_ms)
        .bind(held.level.as_str())
        .execute(self.conn())
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn held(&mut self, call_id: &str) -> Result<Option<HeldCall>, StoreError> {
        let sql = format!("{HELD_COLS} WHERE call_id = $1 FOR UPDATE");
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(call_id)
            .fetch_optional(self.conn())
            .await
            .map_err(db_err)?;
        row.as_ref().map(row_to_held).transpose()
    }

    async fn update_held(&mut self, held: &HeldCall) -> Result<(), StoreError> {
        let done = sqlx::query(
            "UPDATE held_calls SET state = $2, decided_by = $3, decided_at_ms = $4, note = $5, output = $6,
               flow_state = $7, updated_at_ms = $8, expires_at_ms = $9
             WHERE call_id = $1",
        )
        .bind(&held.call_id)
        .bind(held.state.as_str())
        .bind(held.decided_by.as_ref().map(to_json).transpose()?)
        .bind(held.decided_at_ms)
        .bind(held.note.as_deref())
        .bind(held.output.as_ref())
        .bind(&held.flow_state)
        .bind(held.updated_at_ms)
        .bind(held.expires_at_ms)
        .execute(self.conn())
        .await
        .map_err(db_err)?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("held call {}", held.call_id)));
        }
        Ok(())
    }

    async fn held_calls(
        &mut self,
        states: &[HeldState],
        since_ms: i64,
        limit: u32,
    ) -> Result<Vec<HeldCall>, StoreError> {
        let names: Vec<&str> = states.iter().map(HeldState::as_str).collect();
        let sql = format!(
            "{HELD_COLS} WHERE state = ANY($1) AND updated_at_ms >= $2 ORDER BY held_at_ms, call_id LIMIT $3"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&names)
            .bind(since_ms)
            .bind(i64::from(limit))
            .fetch_all(self.conn())
            .await
            .map_err(db_err)?;
        rows.iter().map(row_to_held).collect()
    }

    async fn held_event(&mut self, event: &HeldEvent) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO held_log (call_id, at_ms, event, by_user, detail) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(&event.call_id)
        .bind(event.at_ms)
        .bind(&event.event)
        .bind(event.by.as_deref())
        .bind(event.detail.as_deref())
        .execute(self.conn())
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn held_events(&mut self, call_id: &str) -> Result<Vec<HeldEvent>, StoreError> {
        let rows = sqlx::query(
            "SELECT call_id, at_ms, event, by_user, detail FROM held_log WHERE call_id = $1 ORDER BY id",
        )
        .bind(call_id)
        .fetch_all(self.conn())
        .await
        .map_err(db_err)?;
        rows.iter()
            .map(|r| {
                Ok(HeldEvent {
                    call_id: r.try_get("call_id").map_err(db_err)?,
                    at_ms: r.try_get("at_ms").map_err(db_err)?,
                    event: r.try_get("event").map_err(db_err)?,
                    by: r.try_get("by_user").map_err(db_err)?,
                    detail: r.try_get("detail").map_err(db_err)?,
                })
            })
            .collect()
    }

    async fn add_solicitation(&mut self, s: &Solicitation) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO held_solicitations (event_id, call_id, user_id, room_id, at_ms)
             VALUES ($1, $2, $3, $4, $5) ON CONFLICT (event_id) DO NOTHING",
        )
        .bind(&s.event_id)
        .bind(&s.call_id)
        .bind(s.user.as_str())
        .bind(&s.room_id)
        .bind(s.at_ms)
        .execute(self.conn())
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn solicitation(&mut self, event_id: &str) -> Result<Option<Solicitation>, StoreError> {
        let row = sqlx::query(
            "SELECT event_id, call_id, user_id, room_id, at_ms FROM held_solicitations WHERE event_id = $1",
        )
        .bind(event_id)
        .fetch_optional(self.conn())
        .await
        .map_err(db_err)?;
        row.as_ref().map(row_to_solicitation).transpose()
    }

    async fn solicitations_of(
        &mut self,
        user: &UserId,
        limit: u32,
    ) -> Result<Vec<Solicitation>, StoreError> {
        let rows = sqlx::query(
            "SELECT event_id, call_id, user_id, room_id, at_ms FROM held_solicitations
              WHERE user_id = $1 ORDER BY at_ms DESC, event_id LIMIT $2",
        )
        .bind(user.as_str())
        .bind(i64::from(limit))
        .fetch_all(self.conn())
        .await
        .map_err(db_err)?;
        rows.iter().map(row_to_solicitation).collect()
    }

    async fn commit(self: Box<Self>) -> Result<(), StoreError> {
        self.tx.commit().await.map_err(db_err)
    }

    async fn rollback(self: Box<Self>) -> Result<(), StoreError> {
        self.tx.rollback().await.map_err(db_err)
    }
}

/// Columns of a held call.
const HELD_COLS: &str = "
    SELECT call_id, action, actor, input, node_key, approver, reason, state, held_at_ms, expires_at_ms, decided_by,
           decided_at_ms, note, output, flow, flow_state, updated_at_ms, level
      FROM held_calls";

fn to_json<T: serde::Serialize>(v: &T) -> Result<serde_json::Value, StoreError> {
    serde_json::to_value(v).map_err(|e| StoreError::Backend(format!("cannot encode: {e}")))
}

fn from_json<T: serde::de::DeserializeOwned>(
    what: &str,
    v: serde_json::Value,
) -> Result<T, StoreError> {
    serde_json::from_value(v).map_err(|e| decode_err(what, e))
}

fn row_to_held(r: &PgRow) -> Result<HeldCall, StoreError> {
    let state: String = r.try_get("state").map_err(db_err)?;
    let node: Option<String> = r.try_get("node_key").map_err(db_err)?;
    let decided_by: Option<serde_json::Value> = r.try_get("decided_by").map_err(db_err)?;
    Ok(HeldCall {
        call_id: r.try_get("call_id").map_err(db_err)?,
        action: r.try_get("action").map_err(db_err)?,
        actor: from_json("held actor", r.try_get("actor").map_err(db_err)?)?,
        input: r.try_get("input").map_err(db_err)?,
        node: node
            .map(|k| NodeKey::parse(&k).map_err(|e| decode_err("held node", e)))
            .transpose()?,
        by: from_json("held approver", r.try_get("approver").map_err(db_err)?)?,
        reason: r.try_get("reason").map_err(db_err)?,
        state: HeldState::parse(&state).ok_or_else(|| decode_err("held state", &state))?,
        held_at_ms: r.try_get("held_at_ms").map_err(db_err)?,
        expires_at_ms: r.try_get("expires_at_ms").map_err(db_err)?,
        decided_by: decided_by.map(|v| from_json("decider", v)).transpose()?,
        decided_at_ms: r.try_get("decided_at_ms").map_err(db_err)?,
        note: r.try_get("note").map_err(db_err)?,
        output: r.try_get("output").map_err(db_err)?,
        flow: r.try_get("flow").map_err(db_err)?,
        flow_state: r.try_get("flow_state").map_err(db_err)?,
        updated_at_ms: r.try_get("updated_at_ms").map_err(db_err)?,
        level: {
            let l: String = r.try_get("level").map_err(db_err)?;
            Level::parse(&l).ok_or_else(|| decode_err("held level", &l))?
        },
    })
}

fn row_to_solicitation(r: &PgRow) -> Result<Solicitation, StoreError> {
    let user: String = r.try_get("user_id").map_err(db_err)?;
    Ok(Solicitation {
        event_id: r.try_get("event_id").map_err(db_err)?,
        call_id: r.try_get("call_id").map_err(db_err)?,
        user: UserId::parse(&user).map_err(|e| decode_err("solicited user", e))?,
        room_id: r.try_get("room_id").map_err(db_err)?,
        at_ms: r.try_get("at_ms").map_err(db_err)?,
    })
}

fn row_to_journal(r: &PgRow) -> Result<JournalEntry, StoreError> {
    let user: String = r.try_get("actor").map_err(db_err)?;
    let kind: String = r.try_get("actor_kind").map_err(db_err)?;
    let status: String = r.try_get("status").map_err(db_err)?;
    let proof: Option<serde_json::Value> = r.try_get("actor_proof").map_err(db_err)?;
    let agent: Option<String> = r.try_get("actor_agent").map_err(db_err)?;
    Ok(JournalEntry {
        call_id: r.try_get("call_id").map_err(db_err)?,
        action: r.try_get("action").map_err(db_err)?,
        actor: Actor {
            user: UserId::parse(&user).map_err(|e| decode_err("call actor", e))?,
            kind: if kind == ActorKind::Agent.as_str() {
                ActorKind::Agent
            } else {
                ActorKind::Person
            },
            proof: proof
                .map(|v| from_json::<Proof>("call proof", v))
                .transpose()?
                .unwrap_or_default(),
            agent: agent
                .map(|a| UserId::parse(&a).map_err(|e| decode_err("call agent", e)))
                .transpose()?,
        },
        input: r.try_get("input").map_err(db_err)?,
        status: CallStatus::parse(&status).ok_or_else(|| decode_err("call status", &status))?,
        reason: r.try_get("reason").map_err(db_err)?,
        output: r.try_get("output").map_err(db_err)?,
        at_ms: r.try_get("at_ms").map_err(db_err)?,
        parent_call: r.try_get("parent_call").map_err(db_err)?,
    })
}
