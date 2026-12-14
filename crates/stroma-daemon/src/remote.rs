// SPDX-License-Identifier: AGPL-3.0-or-later
//! Remote nodes (stroma-13, part B): a node whose parent is held by another
//! Stroma. See `docs/remote.md`.
//!
//! One Stroma holds one graph on one Matrix server; a remote link ties a node
//! of this graph to a parent in another one. Each Stroma answers only for what
//! it holds, and the link is declared on both sides, each signed with its
//! Stroma's transfer key (part A, [`crate::transfer::TransferKey`]):
//!
//! - **servers** of an organisation (`remote_servers`): written by an owner of
//!   its root; a link is offered only to one of them, with the key listed;
//! - **offer** (the parent's half, [`Remote::offer`]): an owner of the parent
//!   offers a child to a listed server (`stroma.remote.offer.v1`, signed);
//! - **accept** (the child's half, [`Remote::accept`]): the child's Stroma checks
//!   the offer, prepares the node (a new one, or one of its own moved), asks the
//!   parent's Stroma to confirm (`POST /_stroma/remote/v1/confirm`, signed), and
//!   writes only once the parent agreed: a clear status when one side fails;
//! - **roles** ([`Remote::sync_once`], the daemon's `remote` worker): the child's
//!   Stroma asks every `refresh_secs` for the roles that come down from the parent
//!   (`POST /_stroma/remote/v1/roles`, signed both ways) and applies them on the
//!   child node; past `stale_after_secs` without a valid answer, or when the
//!   parent refuses (the link removed there), they are withdrawn.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use stroma_authz::model::OWNER;
use stroma_authz::{AuthzStore, Engine, Model, PgAuthzStore, Write, WriteCtx};
use stroma_graph::node::NAME_MAX_CHARS;
use stroma_graph::ports::store::{
    CallStatus, GraphStore, GraphTx, JournalEntry, StoreError, resolve_text,
};
use stroma_graph::{
    Actor, CHANGE_FORMAT_VERSION, Change, ChangeEvent, HydratePolicy, Hydration, KindName, KindSet,
    Node, NodeKey, Slug, UserId,
};
use stroma_matrix::MatrixApi;
use stroma_store::{PgStore, PgTx};

use crate::transfer::{TransferKey, verify};

pub const OFFER_FORMAT: &str = "stroma.remote.offer.v1";
pub const CONFIRM_FORMAT: &str = "stroma.remote.confirm.v1";
pub const CONFIRMED_FORMAT: &str = "stroma.remote.confirmed.v1";
pub const ASK_FORMAT: &str = "stroma.remote.ask.v1";
pub const ROLES_FORMAT: &str = "stroma.remote.roles.v1";

pub const ROLES_PATH: &str = "/_stroma/remote/v1/roles";
pub const CONFIRM_PATH: &str = "/_stroma/remote/v1/confirm";

pub const SERVERS_ACTION: &str = "graph.remote.servers";
pub const OFFER_ACTION: &str = "graph.remote.offer";
pub const ACCEPT_ACTION: &str = "graph.remote.accept";
pub const LINK_ACTION: &str = "graph.remote.link";
pub const UNLINK_ACTION: &str = "graph.remote.unlink";

/// How far the clock of a signed request may be from ours.
const SKEW_MS: i64 = 10 * 60 * 1000;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

#[allow(clippy::needless_pass_by_value)]
fn db(e: sqlx::Error) -> String {
    e.to_string()
}

#[allow(clippy::needless_pass_by_value)]
fn st(e: StoreError) -> String {
    e.to_string()
}

/// The marker of the roles a link wrote (`role_grants.call_id`).
pub fn marker(link: &str) -> String {
    format!("remote:{link}")
}

/// A server name as Matrix writes it (host, optional port).
pub fn valid_server(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 255
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']'))
}

fn valid_key(k: &str) -> bool {
    k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit())
}

// ------------------------------------------------------------------ settings

/// `[remote]` of the configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteSettings {
    /// How often the child's Stroma asks the parent's for the roles.
    pub refresh_secs: u64,
    /// Without a valid answer for that long, the remote roles are withdrawn.
    pub stale_after_secs: u64,
    /// Timeout of one request to the other Stroma.
    pub timeout_secs: u64,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        Self {
            refresh_secs: 30,
            stale_after_secs: 300,
            timeout_secs: 10,
        }
    }
}

// ----------------------------------------------------------------- transport

/// What reaches the other Stroma: a signed document POSTed to its URL.
/// `Ok((status, body))` when it answered (a signed document, or
/// `{"refused": why}`), `Err` when it could not be reached (or something
/// else answered: a proxy without the daemon behind it).
#[async_trait]
pub trait Peer: Send + Sync {
    async fn post(&self, url: &str, path: &str, doc: &Value) -> Result<(u16, Value), String>;
}

/// The HTTP transport.
#[derive(Debug, Clone)]
pub struct HttpPeer {
    client: reqwest::Client,
}

impl HttpPeer {
    #[allow(deprecated)] // ring has no post-quantum key exchange; see stroma-matrix install_tls
    pub fn new(timeout: Duration) -> Result<Self, String> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self { client })
    }
}

#[async_trait]
impl Peer for HttpPeer {
    async fn post(&self, url: &str, path: &str, doc: &Value) -> Result<(u16, Value), String> {
        let target = format!("{}{path}", url.trim_end_matches('/'));
        let res = self
            .client
            .post(&target)
            .json(doc)
            .send()
            .await
            .map_err(|e| format!("{target} unreachable: {e}"))?;
        let status = res.status();
        let text = res.text().await.unwrap_or_default();
        match serde_json::from_str::<Value>(&text) {
            Ok(v) if status.is_success() || v.get("refused").is_some() => Ok((status.as_u16(), v)),
            _ => Err(format!(
                "{target} answered {}: {}",
                status.as_u16(),
                text.chars().take(120).collect::<String>()
            )),
        }
    }
}

// ------------------------------------------------------------------- formats

/// A node of the other side, as an offer names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerNode {
    pub server: String,
    pub key: String,
    pub name: String,
    pub kind: String,
}

/// `stroma.remote.offer.v1`: the parent's half, signed by its Stroma.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Offer {
    pub format: String,
    pub id: String,
    pub parent: PeerNode,
    /// Where the child's Stroma reaches the parent's (its public URL).
    pub url: String,
    pub child_server: String,
    /// The kinds the parent's kind allows below it.
    pub child_kinds: Vec<String>,
    /// `create` (a new node below the parent) or `move` (a node of the
    /// child's server moved below it).
    pub op: String,
    #[serde(default)]
    pub child_key: Option<String>,
    pub by: String,
    pub expires_at_ms: i64,
    pub at_ms: i64,
}

/// What the child's half writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placement {
    /// A new node below the remote parent.
    Create { name: String, kind: String },
    /// A node of this Stroma moved below the remote parent.
    Move { node: String },
}

/// An edit of the list of servers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServersEdit {
    None,
    Add { server: String, key: String },
    Remove { server: String },
}

/// A link as recorded (`remote_links`).
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct LinkRow {
    pub id: String,
    pub side: String,
    pub node: String,
    pub peer_server: String,
    pub peer_key: String,
    pub peer_url: Option<String>,
    pub remote_node: Option<String>,
    pub op: String,
    pub state: String,
    pub by_user: String,
    pub expires_at_ms: Option<i64>,
    pub last_ok_ms: Option<i64>,
    pub last_error: Option<String>,
    pub stale: bool,
    pub roles: Value,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

macro_rules! link_select {
    () => {
        "SELECT id, side, node, peer_server, peer_key, peer_url, remote_node, op, state, by_user, expires_at_ms,
    last_ok_ms, last_error, stale, roles, created_at_ms, updated_at_ms FROM remote_links"
    };
}

fn status(status: &str, why: impl Into<String>) -> Value {
    json!({ "status": status, "reason": why.into() })
}

/// A refusal of a request from the other side: (HTTP status, why).
pub type Refusal = (u16, String);

// -------------------------------------------------------------------- remote

/// What the remote commands, the routes and the worker are given.
#[derive(Clone)]
pub struct Remote {
    pub store: PgStore,
    pub matrix: Arc<dyn MatrixApi>,
    pub model: Arc<Model>,
    pub kinds: KindSet,
    /// This Stroma's transfer key: signs offers, confirmations, requests and answers.
    pub key: Option<Arc<TransferKey>>,
    /// Keys whose offers are accepted here (`[transfer] trusted_keys` and `--trust`).
    pub trusted: Vec<String>,
    pub server_name: String,
    /// This Stroma's public URL (`[api] public_url`): named in its offers.
    pub public_url: Option<String>,
    pub settings: RemoteSettings,
    pub peer: Arc<dyn Peer>,
}

impl std::fmt::Debug for Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remote")
            .field("server_name", &self.server_name)
            .field("key", &self.key)
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

impl Remote {
    fn engine(&self) -> Engine {
        let graph: Arc<dyn GraphStore> = Arc::new(self.store.clone());
        let authz: Arc<dyn AuthzStore> = Arc::new(PgAuthzStore::new(self.store.clone()));
        Engine::new(self.model.clone(), graph, authz)
    }

    fn authz(&self) -> PgAuthzStore {
        PgAuthzStore::new(self.store.clone())
    }

    async fn journal(
        tx: &mut PgTx,
        action: &str,
        by: &UserId,
        input: Value,
        output: Value,
    ) -> Result<String, String> {
        let call_id = uuid::Uuid::now_v7().to_string();
        tx.journal(&JournalEntry {
            call_id: call_id.clone(),
            action: action.to_owned(),
            actor: Actor::person(by.clone()),
            input,
            status: CallStatus::Done,
            reason: None,
            output: Some(output),
            at_ms: now_ms(),
            parent_call: None,
        })
        .await
        .map_err(st)?;
        Ok(call_id)
    }

    async fn change(
        tx: &mut PgTx,
        by: &UserId,
        call_id: &str,
        event: ChangeEvent,
    ) -> Result<(), String> {
        tx.append_change(&Change {
            v: CHANGE_FORMAT_VERSION,
            at_ms: now_ms(),
            call_id: Some(call_id.to_owned()),
            actor: Some(Actor::person(by.clone())),
            imported: false,
            event,
        })
        .await
        .map(|_| ())
        .map_err(st)
    }

    async fn resolve(&self, text: &str) -> Result<Node, String> {
        let mut tx = self.store.begin_pg().await.map_err(st)?;
        let found = match resolve_text(&mut tx, text).await.map_err(st)? {
            Some(r) => tx.node(&r.key).await.map_err(st)?,
            None => None,
        };
        let archived = match &found {
            Some(n) => n.archived || tx.has_archived_ancestor(&n.key).await.map_err(st)?,
            None => false,
        };
        let _ = tx.rollback_pg().await;
        let mut node = found.ok_or_else(|| format!("no node {text}"))?;
        // Effectively archived: reported through the flag.
        node.archived = archived;
        Ok(node)
    }

    /// Whether `by` is an owner of the node (given there or above), and its role.
    async fn owner(&self, by: &UserId, key: &NodeKey) -> Result<(bool, Option<String>), String> {
        let role = self
            .engine()
            .role_of(by, key)
            .await
            .map_err(|e| e.to_string())?;
        Ok((
            role.as_deref()
                .is_some_and(|r| self.model.includes(r, OWNER)),
            role,
        ))
    }

    async fn link(&self, id: &str) -> Result<Option<LinkRow>, String> {
        sqlx::query_as::<_, LinkRow>(concat!(link_select!(), " WHERE id = $1"))
            .bind(id)
            .fetch_optional(self.store.pool())
            .await
            .map_err(db)
    }

    // ----------------------------------------------------------- servers

    /// The servers of an organisation (`stroma remote servers`): listed by anyone,
    /// changed by an owner of the root only.
    pub async fn servers(
        &self,
        root: &str,
        by: &UserId,
        edit: ServersEdit,
    ) -> Result<Value, String> {
        let node = self.resolve(root).await?;
        if !node.parents.is_empty() {
            return Err(format!(
                "{} is not a root: the list of servers is its organisation's",
                node.id()
            ));
        }
        if edit != ServersEdit::None {
            let (ok, role) = self.owner(by, &node.key).await?;
            if !ok {
                return Err(format!(
                    "{by} is not an {OWNER} of {} (role: {}): only an {OWNER} writes its servers",
                    node.id(),
                    role.as_deref().unwrap_or("none")
                ));
            }
            let mut tx = self.store.begin_pg().await.map_err(st)?;
            let input = match &edit {
                ServersEdit::Add { server, key } => {
                    if !valid_server(server) {
                        return Err(format!("{server}: not a server name"));
                    }
                    if !valid_key(key) {
                        return Err(
                            "the key is 64 hexadecimal characters (stroma transfer key)".into()
                        );
                    }
                    if *server == self.server_name {
                        return Err(format!("{server} is this server: list the other ones"));
                    }
                    sqlx::query(
                        "INSERT INTO remote_servers (root, server_name, public_key, added_by, at_ms)
                         VALUES ($1, $2, $3, $4, $5)
                         ON CONFLICT (root, server_name) DO UPDATE SET public_key = $3, added_by = $4, at_ms = $5",
                    )
                    .bind(node.key.as_str())
                    .bind(server)
                    .bind(key.to_ascii_lowercase())
                    .bind(by.as_str())
                    .bind(now_ms())
                    .execute(&mut *tx.conn())
                    .await
                    .map_err(db)?;
                    json!({ "node": node.key.as_str(), "add": server, "key": key.to_ascii_lowercase() })
                }
                ServersEdit::Remove { server } => {
                    let n = sqlx::query(
                        "DELETE FROM remote_servers WHERE root = $1 AND server_name = $2",
                    )
                    .bind(node.key.as_str())
                    .bind(server)
                    .execute(&mut *tx.conn())
                    .await
                    .map_err(db)?
                    .rows_affected();
                    if n == 0 {
                        let _ = tx.rollback_pg().await;
                        return Err(format!(
                            "{server} is not among the servers of {}",
                            node.id()
                        ));
                    }
                    json!({ "node": node.key.as_str(), "remove": server })
                }
                ServersEdit::None => Value::Null,
            };
            Self::journal(&mut tx, SERVERS_ACTION, by, input, json!({})).await?;
            tx.commit_pg().await.map_err(st)?;
        }
        let servers = self.server_list(&node.key).await?;
        // Published in the organisation's room: its members see which servers hold its spaces.
        let mut published = false;
        if edit != ServersEdit::None
            && let Hydration::Ready { room_id, .. } = &node.hydration
        {
            let content = json!({ "servers": servers.iter().map(|s| json!({
                "server": s["server"], "key": s["key"] })).collect::<Vec<_>>() });
            match self
                .matrix
                .put_state(
                    room_id,
                    &stroma_graph::ns::event_type("servers"),
                    "",
                    &content,
                )
                .await
            {
                Ok(()) => published = true,
                Err(e) => {
                    tracing::warn!(error = %e, "remote: the list of servers not published in the room")
                }
            }
        }
        Ok(
            json!({ "node": node.id().to_string(), "key": node.key.as_str(), "server": self.server_name,
                   "servers": servers, "published": published }),
        )
    }

    async fn server_list(&self, root: &NodeKey) -> Result<Vec<Value>, String> {
        let rows: Vec<(String, String, String, i64)> = sqlx::query_as(
            "SELECT server_name, public_key, added_by, at_ms FROM remote_servers WHERE root = $1 ORDER BY server_name",
        )
        .bind(root.as_str())
        .fetch_all(self.store.pool())
        .await
        .map_err(db)?;
        Ok(rows
            .into_iter()
            .map(|(s, k, b, at)| json!({ "server": s, "key": k, "added_by": b, "at_ms": at }))
            .collect())
    }

    /// The key a root of `node` lists for `server`.
    async fn listed_key(&self, node: &NodeKey, server: &str) -> Result<Option<String>, String> {
        let roots: Vec<String> = match self.engine().path(node).await.map_err(|e| e.to_string())? {
            Some(p) => p.top_roots().iter().map(|k| k.to_string()).collect(),
            None => return Ok(None),
        };
        sqlx::query_scalar(
            "SELECT public_key FROM remote_servers WHERE root = ANY($1) AND server_name = $2 ORDER BY root LIMIT 1",
        )
        .bind(&roots)
        .bind(server)
        .fetch_optional(self.store.pool())
        .await
        .map_err(db)
    }

    // ------------------------------------------------------------- offer

    /// The parent's half (`stroma remote offer`): an owner of the parent offers a
    /// child to a server listed by its organisation. Returns the signed offer.
    pub async fn offer(
        &self,
        parent: &str,
        server: &str,
        by: &UserId,
        child: Option<&str>,
        ttl_secs: u64,
    ) -> Result<Value, String> {
        let key = self
            .key
            .as_ref()
            .ok_or("no transfer key here ([transfer] signing_key_file; stroma transfer keygen)")?;
        let url = self
            .public_url
            .clone()
            .ok_or("no [api] public_url here: the child's Stroma reaches this one there")?;
        if server == self.server_name {
            return Err(format!(
                "{server} is this server: a remote link joins two servers"
            ));
        }
        if let Some(c) = child {
            NodeKey::parse(c)
                .map_err(|e| format!("--node: {e} (the key of the node at {server})"))?;
        }
        let node = self.resolve(parent).await?;
        let (ok, role) = self.owner(by, &node.key).await?;
        if !ok {
            return Err(format!(
                "{by} is not an {OWNER} of {} (role: {}): only an {OWNER} links a remote child",
                node.id(),
                role.as_deref().unwrap_or("none")
            ));
        }
        if node.archived {
            return Err(format!("{} is archived", node.id()));
        }
        let Some(peer_key) = self.listed_key(&node.key, server).await? else {
            return Err(format!(
                "{server} is not among the servers of the organisation of {} (stroma remote servers --add, by an {OWNER})",
                node.id()
            ));
        };
        let child_kinds: Vec<String> = self
            .kinds
            .get(&node.kind)
            .map(|d| d.children.clone())
            .unwrap_or_default();
        let id = uuid::Uuid::now_v7().to_string();
        let now = now_ms();
        let expires = now + i64::try_from(ttl_secs.max(60)).unwrap_or(3600) * 1000;
        let op = if child.is_some() { "move" } else { "create" };
        let mut doc = json!({
            "format": OFFER_FORMAT,
            "id": id,
            "parent": { "server": self.server_name, "key": node.key.as_str(), "name": node.name,
                        "kind": node.kind.as_str() },
            "url": url,
            "child_server": server,
            "child_kinds": child_kinds,
            "op": op,
            "child_key": child,
            "by": by.as_str(),
            "expires_at_ms": expires,
            "at_ms": now,
        });
        key.sign(&mut doc);
        let mut tx = self.store.begin_pg().await.map_err(st)?;
        sqlx::query(
            "INSERT INTO remote_links (id, side, node, peer_server, peer_key, remote_node, op, state, by_user, offer,
               expires_at_ms, created_at_ms, updated_at_ms)
             VALUES ($1, 'parent', $2, $3, $4, $5, $6, 'offered', $7, $8, $9, $10, $10)",
        )
        .bind(&id)
        .bind(node.key.as_str())
        .bind(server)
        .bind(&peer_key)
        .bind(child)
        .bind(op)
        .bind(by.as_str())
        .bind(&doc)
        .bind(expires)
        .bind(now)
        .execute(&mut *tx.conn())
        .await
        .map_err(db)?;
        Self::journal(
            &mut tx,
            OFFER_ACTION,
            by,
            json!({ "node": node.key.as_str(), "server": server, "op": op, "child": child }),
            json!({ "link": id, "expires_at_ms": expires }),
        )
        .await?;
        tx.commit_pg().await.map_err(st)?;
        Ok(doc)
    }

    // ------------------------------------------------------------ accept

    /// The child's half (`stroma remote accept`): checks the offer, prepares the
    /// node, asks the parent's Stroma to confirm, writes only once it agreed.
    /// Always a JSON with `status`: `done`, `refused` (nothing written,
    /// nothing asked), `refused_by_parent` or `parent_unreachable` (nothing written
    /// here), `child_failed` (the parent linked, the write here failed).
    pub async fn accept(&self, offer_text: &str, by: &UserId, placement: &Placement) -> Value {
        match self.accept_in(offer_text, by, placement).await {
            Ok(v) | Err(v) => v,
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn accept_in(
        &self,
        offer_text: &str,
        by: &UserId,
        placement: &Placement,
    ) -> Result<Value, Value> {
        let refused = |why: String| status("refused", why);
        let key = self.key.as_ref().ok_or_else(|| {
            refused(
                "no transfer key here ([transfer] signing_key_file; stroma transfer keygen)".into(),
            )
        })?;
        let doc: Value =
            serde_json::from_str(offer_text).map_err(|e| refused(format!("not an offer: {e}")))?;
        let signer = verify(&doc, &self.trusted).map_err(refused)?;
        let offer: Offer = serde_json::from_value(doc.clone())
            .map_err(|e| refused(format!("not an offer: {e}")))?;
        if offer.format != OFFER_FORMAT {
            return Err(refused(format!(
                "format {} (expected {OFFER_FORMAT})",
                offer.format
            )));
        }
        if offer.child_server != self.server_name {
            return Err(refused(format!(
                "the offer is for {}, not {}",
                offer.child_server, self.server_name
            )));
        }
        let now = now_ms();
        if offer.expires_at_ms <= now {
            return Err(refused(
                "the offer expired: ask the parent's owner for another".into(),
            ));
        }
        if self.link(&offer.id).await.map_err(refused)?.is_some() {
            return Err(refused(format!("offer {} was already used here", offer.id)));
        }
        let allowed = |kind: &str| offer.child_kinds.iter().any(|k| k == kind);
        let mut tx = self.store.begin_pg().await.map_err(|e| refused(st(e)))?;
        let call_id = uuid::Uuid::now_v7().to_string();
        let child: Node = match (placement, offer.op.as_str()) {
            (Placement::Create { name, kind }, "create") => {
                let kind = KindName::parse(kind).map_err(|e| refused(e.to_string()))?;
                let Some(def) = self.kinds.get(&kind) else {
                    return Err(refused(format!("no kind {kind} here")));
                };
                if !allowed(kind.as_str()) {
                    return Err(refused(format!(
                        "a {} of {} takes no {kind} below it (it takes {})",
                        offer.parent.kind,
                        offer.parent.server,
                        offer.child_kinds.join(", ")
                    )));
                }
                let name = name.trim().to_owned();
                if name.is_empty() || name.chars().count() > NAME_MAX_CHARS {
                    return Err(refused(format!(
                        "a name of 1 to {NAME_MAX_CHARS} characters"
                    )));
                }
                let mut fresh = None;
                for _ in 0..8 {
                    let mut b = [0u8; 8];
                    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b)
                        .map_err(|_| refused("no randomness".into()))?;
                    let k = NodeKey::from_entropy(u64::from_le_bytes(b));
                    if tx.node(&k).await.map_err(|e| refused(st(e)))?.is_none() {
                        fresh = Some(k);
                        break;
                    }
                }
                let k = fresh.ok_or_else(|| refused("no free key".into()))?;
                let node = Node {
                    key: k,
                    slug: Slug::from_name(&name),
                    name,
                    kind,
                    parents: Vec::new(),
                    archived: false,
                    hydration: if def.hydrate == HydratePolicy::Always {
                        Hydration::Requested
                    } else {
                        Hydration::Dormant
                    },
                    version: 1,
                    description: None,
                };
                tx.insert_node(&node).await.map_err(|e| refused(st(e)))?;
                Self::change(
                    &mut tx,
                    by,
                    &call_id,
                    ChangeEvent::NodeCreated { node: node.clone() },
                )
                .await
                .map_err(refused)?;
                node
            }
            (Placement::Move { node }, "move") => {
                let _ = tx.rollback_pg().await;
                let n = self.resolve(node).await.map_err(refused)?;
                if let Some(c) = &offer.child_key
                    && c != n.key.as_str()
                {
                    return Err(refused(format!("the offer is for node {c}, not {}", n.key)));
                }
                if n.archived {
                    return Err(refused(format!("{} is archived", n.id())));
                }
                if !allowed(n.kind.as_str()) {
                    return Err(refused(format!(
                        "a {} of {} takes no {} below it (it takes {})",
                        offer.parent.kind,
                        offer.parent.server,
                        n.kind,
                        offer.child_kinds.join(", ")
                    )));
                }
                if self.kinds.get(&n.kind).is_some_and(|d| !d.movable) {
                    return Err(refused(format!("a {} is not moved", n.kind)));
                }
                if n.parents.len() > 1 {
                    return Err(refused(format!(
                        "{} has several parents: remove all but one first",
                        n.id()
                    )));
                }
                let (ok, role) = self.owner(by, &n.key).await.map_err(refused)?;
                if !ok {
                    return Err(refused(format!(
                        "{by} is not an {OWNER} of {} (role: {}): only an {OWNER} moves it below a remote parent",
                        n.id(),
                        role.as_deref().unwrap_or("none")
                    )));
                }
                let taken: Option<String> = sqlx::query_scalar(
                    "SELECT id FROM remote_links WHERE side = 'child' AND node = $1 AND state = 'active'",
                )
                .bind(n.key.as_str())
                .fetch_optional(self.store.pool())
                .await
                .map_err(|e| refused(db(e)))?;
                if let Some(t) = taken {
                    return Err(refused(format!(
                        "{} already has a remote parent (link {t})",
                        n.id()
                    )));
                }
                tx = self.store.begin_pg().await.map_err(|e| refused(st(e)))?;
                tx.lock_for(std::slice::from_ref(&n.key))
                    .await
                    .map_err(|e| refused(st(e)))?;
                if let Some(from) = n.parents.first() {
                    let before = tx.ancestors(&n.key).await.map_err(|e| refused(st(e)))?;
                    tx.remove_edge(from, &n.key)
                        .await
                        .map_err(|e| refused(st(e)))?;
                    let after = tx.ancestors(&n.key).await.map_err(|e| refused(st(e)))?;
                    let lost: Vec<NodeKey> = before.difference(&after).cloned().collect();
                    let subtree = tx
                        .descendants(&n.key)
                        .await
                        .map_err(|e| refused(st(e)))?
                        .len() as u64;
                    Self::change(
                        &mut tx,
                        by,
                        &call_id,
                        ChangeEvent::NodeMoved {
                            key: n.key.clone(),
                            from: Some(from.clone()),
                            to: None,
                            gained: Vec::new(),
                            lost,
                            subtree,
                        },
                    )
                    .await
                    .map_err(refused)?;
                }
                n
            }
            (Placement::Create { .. }, op) | (Placement::Move { .. }, op) => {
                let _ = tx.rollback_pg().await;
                return Err(refused(format!(
                    "the offer is a {op}: {}",
                    if op == "move" {
                        "--node <the node to move>"
                    } else {
                        "--name <name> --kind <kind>"
                    }
                )));
            }
        };
        let insert = sqlx::query(
            "INSERT INTO remote_links (id, side, node, peer_server, peer_key, peer_url, remote_node, op, state, by_user,
               offer, expires_at_ms, created_at_ms, updated_at_ms)
             VALUES ($1, 'child', $2, $3, $4, $5, $6, $7, 'active', $8, $9, NULL, $10, $10)",
        )
        .bind(&offer.id)
        .bind(child.key.as_str())
        .bind(&offer.parent.server)
        .bind(&signer)
        .bind(&offer.url)
        .bind(&offer.parent.key)
        .bind(&offer.op)
        .bind(by.as_str())
        .bind(&doc)
        .bind(now)
        .execute(&mut *tx.conn())
        .await;
        if let Err(e) = insert {
            let _ = tx.rollback_pg().await;
            return Err(refused(db(e)));
        }
        let journal = tx
            .journal(&JournalEntry {
                call_id: call_id.clone(),
                action: ACCEPT_ACTION.to_owned(),
                actor: Actor::person(by.clone()),
                input: json!({ "link": offer.id, "op": offer.op, "parent": offer.parent }),
                status: CallStatus::Done,
                reason: None,
                output: Some(json!({ "node": child.key.as_str() })),
                at_ms: now,
                parent_call: None,
            })
            .await;
        if let Err(e) = journal {
            let _ = tx.rollback_pg().await;
            return Err(refused(st(e)));
        }
        // The parent's half: nothing is written here unless it agrees.
        let mut confirm = json!({
            "format": CONFIRM_FORMAT,
            "offer": offer.id,
            "server": self.server_name,
            "child": { "server": self.server_name, "key": child.key.as_str(), "name": child.name,
                       "kind": child.kind.as_str() },
            "by": by.as_str(),
            "at_ms": now_ms(),
        });
        key.sign(&mut confirm);
        let base = json!({ "link": offer.id, "node": child.key.as_str(), "op": offer.op,
                           "parent": offer.parent });
        let with = |mut v: Value| {
            if let (Some(o), Some(b)) = (v.as_object_mut(), base.as_object()) {
                for (k, x) in b {
                    o.insert(k.clone(), x.clone());
                }
            }
            v
        };
        match self.peer.post(&offer.url, CONFIRM_PATH, &confirm).await {
            Err(e) => {
                let _ = tx.rollback_pg().await;
                Err(with(status(
                    "parent_unreachable",
                    format!("{e}: nothing written here; the offer expires at the parent"),
                )))
            }
            Ok((code, answer)) if code >= 300 || answer.get("refused").is_some() => {
                let _ = tx.rollback_pg().await;
                Err(with(status(
                    "refused_by_parent",
                    format!(
                        "{} ({code}): nothing written here",
                        answer
                            .get("refused")
                            .and_then(Value::as_str)
                            .unwrap_or("refused")
                    ),
                )))
            }
            Ok((_, answer)) => {
                let checked = verify(&answer, std::slice::from_ref(&signer)).and_then(|_| {
                    if answer.get("format").and_then(Value::as_str) == Some(CONFIRMED_FORMAT)
                        && answer.get("link").and_then(Value::as_str) == Some(offer.id.as_str())
                    {
                        Ok(())
                    } else {
                        Err("not a confirmation of this offer".to_owned())
                    }
                });
                if let Err(e) = checked {
                    let _ = tx.rollback_pg().await;
                    return Err(with(status(
                        "child_failed",
                        format!(
                            "the parent's answer: {e}; nothing written here (stroma remote unlink --link {} there)",
                            offer.id
                        ),
                    )));
                }
                match tx.commit_pg().await {
                    Ok(()) => Ok(with(json!({ "status": "done" }))),
                    Err(e) => Err(with(status(
                        "child_failed",
                        format!(
                            "the parent linked it, the write here failed ({e}): stroma remote unlink --link {} there",
                            offer.id
                        ),
                    ))),
                }
            }
        }
    }

    /// The parent's side of the confirmation (`POST /_stroma/remote/v1/confirm`).
    pub async fn on_confirm(&self, doc: &Value) -> Result<Value, Refusal> {
        let key = self
            .key
            .as_ref()
            .ok_or((503, "no transfer key at the parent".to_owned()))?;
        let id = doc
            .get("offer")
            .and_then(Value::as_str)
            .ok_or((400, "not a confirmation".to_owned()))?;
        if doc.get("format").and_then(Value::as_str) != Some(CONFIRM_FORMAT) {
            return Err((400, format!("format: expected {CONFIRM_FORMAT}")));
        }
        let link = self
            .link(id)
            .await
            .map_err(|e| (500, e))?
            .filter(|l| l.side == "parent")
            .ok_or((403, format!("no offer {id} here")))?;
        verify(doc, std::slice::from_ref(&link.peer_key)).map_err(|e| (403, e))?;
        if doc.get("server").and_then(Value::as_str) != Some(link.peer_server.as_str()) {
            return Err((403, format!("offer {id} is for {}", link.peer_server)));
        }
        let at = doc.get("at_ms").and_then(Value::as_i64).unwrap_or(0);
        let now = now_ms();
        if (now - at).abs() > SKEW_MS {
            return Err((
                403,
                "the confirmation is too old (or the clocks differ)".into(),
            ));
        }
        if link.state != "offered" {
            return Err((409, format!("offer {id} is {}", link.state)));
        }
        if link.expires_at_ms.is_some_and(|e| e <= now) {
            let _ = sqlx::query(
                "UPDATE remote_links SET state = 'expired', updated_at_ms = $2 WHERE id = $1",
            )
            .bind(id)
            .bind(now)
            .execute(self.store.pool())
            .await;
            return Err((409, format!("offer {id} expired")));
        }
        let child = doc.get("child").cloned().unwrap_or(Value::Null);
        let child_key = child
            .get("key")
            .and_then(Value::as_str)
            .and_then(|k| NodeKey::parse(k).ok())
            .ok_or((400, "child.key".to_owned()))?;
        if let Some(c) = &link.remote_node
            && c != child_key.as_str()
        {
            return Err((403, format!("offer {id} is for node {c}")));
        }
        let parent = self.resolve(&link.node).await.map_err(|e| (409, e))?;
        if parent.archived {
            return Err((409, format!("{} is archived", parent.id())));
        }
        let kind = child
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let ok_kind = KindName::parse(kind)
            .ok()
            .is_some_and(|k| self.kinds.allows_child(&parent.kind, &k));
        if !ok_kind {
            return Err((403, format!("a {} takes no {kind} below it", parent.kind)));
        }
        let offered_by = UserId::parse(&link.by_user).map_err(|e| (500, e.to_string()))?;
        let mut tx = self.store.begin_pg().await.map_err(|e| (500, st(e)))?;
        sqlx::query(
            "UPDATE remote_links SET state = 'active', remote_node = $2, updated_at_ms = $3 WHERE id = $1",
        )
        .bind(id)
        .bind(child_key.as_str())
        .bind(now)
        .execute(&mut *tx.conn())
        .await
        .map_err(|e| (500, db(e)))?;
        Self::journal(
            &mut tx,
            LINK_ACTION,
            &offered_by,
            json!({ "link": id, "node": link.node, "child": child,
                    "accepted_by": doc.get("by").cloned().unwrap_or(Value::Null) }),
            json!({ "state": "active" }),
        )
        .await
        .map_err(|e| (500, e))?;
        tx.commit_pg().await.map_err(|e| (500, st(e)))?;
        let mut answer = json!({
            "format": CONFIRMED_FORMAT,
            "link": id,
            "parent": { "server": self.server_name, "key": parent.key.as_str() },
            "child": child_key.as_str(),
            "at_ms": now,
        });
        key.sign(&mut answer);
        Ok(answer)
    }

    // ------------------------------------------------------------- roles

    /// The roles that hold below `parent`: each person's strongest role given on
    /// it or above it that reaches one level below.
    pub async fn descending_roles(
        &self,
        parent: &NodeKey,
    ) -> Result<BTreeMap<String, String>, String> {
        let engine = self.engine();
        let p = engine
            .path(parent)
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("no node {parent}"))?;
        let mut dist: HashMap<NodeKey, usize> = HashMap::new();
        dist.insert(p.node.key.clone(), 0);
        for (n, d) in &p.above {
            dist.insert(n.key.clone(), *d);
        }
        let grants = self
            .authz()
            .grants_on(&p.keys())
            .await
            .map_err(|e| e.to_string())?;
        let mut held: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for g in grants {
            let Some(d) = dist.get(&g.node) else { continue };
            if self.model.reaches(&g.role, d + 1) {
                held.entry(g.user.to_string()).or_default().push(g.role);
            }
        }
        let rank = self.model.roles_by_rank();
        Ok(held
            .into_iter()
            .filter_map(|(u, roles)| {
                rank.iter()
                    .find(|r| roles.iter().any(|h| self.model.includes(h, r)))
                    .map(|r| (u, r.clone()))
            })
            .collect())
    }

    /// The parent's side of the roles (`POST /_stroma/remote/v1/roles`): answered only
    /// to a child linked here, signed.
    pub async fn on_roles(&self, doc: &Value) -> Result<Value, Refusal> {
        let key = self
            .key
            .as_ref()
            .ok_or((503, "no transfer key at the parent".to_owned()))?;
        if doc.get("format").and_then(Value::as_str) != Some(ASK_FORMAT) {
            return Err((400, format!("format: expected {ASK_FORMAT}")));
        }
        let id = doc
            .get("link")
            .and_then(Value::as_str)
            .ok_or((400, "link".to_owned()))?;
        let link = self
            .link(id)
            .await
            .map_err(|e| (500, e))?
            .filter(|l| l.side == "parent" && l.state == "active")
            .ok_or((
                403,
                format!("no link {id} declared here (never confirmed, or unlinked by the parent's owner)"),
            ))?;
        verify(doc, std::slice::from_ref(&link.peer_key)).map_err(|e| (403, e))?;
        let now = now_ms();
        let at = doc.get("at_ms").and_then(Value::as_i64).unwrap_or(0);
        if (now - at).abs() > SKEW_MS {
            return Err((403, "the request is too old (or the clocks differ)".into()));
        }
        if doc.get("server").and_then(Value::as_str) != Some(link.peer_server.as_str())
            || doc.get("child").and_then(Value::as_str) != link.remote_node.as_deref()
            || doc.get("parent").and_then(Value::as_str) != Some(link.node.as_str())
        {
            return Err((403, format!("link {id} joins other nodes")));
        }
        let parent = NodeKey::parse(&link.node).map_err(|e| (500, e.to_string()))?;
        let roles = self.descending_roles(&parent).await.map_err(|e| (500, e))?;
        let _ = sqlx::query("UPDATE remote_links SET last_ok_ms = $2 WHERE id = $1")
            .bind(id)
            .bind(now)
            .execute(self.store.pool())
            .await;
        let mut answer = json!({
            "format": ROLES_FORMAT,
            "link": id,
            "server": self.server_name,
            "parent": link.node,
            "child": link.remote_node,
            "roles": roles.iter().map(|(u, r)| json!({ "user": u, "role": r })).collect::<Vec<_>>(),
            "at_ms": now,
        });
        key.sign(&mut answer);
        Ok(answer)
    }

    /// One pass of the child's side: every active link asks its parent.
    pub async fn sync_once(&self) -> Result<Value, String> {
        let links = sqlx::query_as::<_, LinkRow>(concat!(
            link_select!(),
            " WHERE side = 'child' AND state = 'active' ORDER BY id"
        ))
        .fetch_all(self.store.pool())
        .await
        .map_err(db)?;
        let mut out = Vec::new();
        for l in links {
            out.push(self.sync_link(&l).await);
        }
        Ok(Value::Array(out))
    }

    async fn sync_link(&self, l: &LinkRow) -> Value {
        let Some(key) = self.key.as_ref() else {
            return json!({ "link": l.id, "error": "no transfer key here" });
        };
        let mut ask = json!({
            "format": ASK_FORMAT,
            "link": l.id,
            "server": self.server_name,
            "child": l.node,
            "parent": l.remote_node,
            "at_ms": now_ms(),
        });
        key.sign(&mut ask);
        let url = l.peer_url.clone().unwrap_or_default();
        let answer = self.peer.post(&url, ROLES_PATH, &ask).await;
        let now = now_ms();
        let roles = match answer {
            Ok((code, body)) if code >= 300 || body.get("refused").is_some() => {
                // The parent says no: the link holds on one side only. At once.
                let why = format!(
                    "refused by the parent: {}",
                    body.get("refused")
                        .and_then(Value::as_str)
                        .unwrap_or("refused")
                );
                let revoked = self.withdraw(l).await;
                self.mark(l, true, Some(&why), None).await;
                return json!({ "link": l.id, "state": "refused", "error": why, "revoked": revoked });
            }
            Ok((_, body)) => match self.check_roles(l, &body, now) {
                Ok(r) => r,
                Err(e) => return self.silent(l, &e, now).await,
            },
            Err(e) => return self.silent(l, &e, now).await,
        };
        let report = self.apply(l, &roles).await;
        let list: Vec<Value> = roles
            .iter()
            .map(|(u, r)| json!({ "user": u, "role": r }))
            .collect();
        self.mark(
            l,
            false,
            report.get("error").and_then(Value::as_str),
            Some(Value::Array(list)),
        )
        .await;
        let mut r = report;
        r["link"] = json!(l.id);
        r["state"] = json!("fresh");
        r
    }

    fn check_roles(
        &self,
        l: &LinkRow,
        body: &Value,
        now: i64,
    ) -> Result<BTreeMap<String, String>, String> {
        verify(body, std::slice::from_ref(&l.peer_key))?;
        if body.get("format").and_then(Value::as_str) != Some(ROLES_FORMAT)
            || body.get("link").and_then(Value::as_str) != Some(l.id.as_str())
            || body.get("parent").and_then(Value::as_str) != l.remote_node.as_deref()
        {
            return Err("the parent's answer is not about this link".into());
        }
        let at = body.get("at_ms").and_then(Value::as_i64).unwrap_or(0);
        if (now - at).abs() > SKEW_MS {
            return Err("the parent's answer is too old (or the clocks differ)".into());
        }
        let mut out = BTreeMap::new();
        for r in body
            .get("roles")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let (Some(u), Some(role)) = (
                r.get("user").and_then(Value::as_str),
                r.get("role").and_then(Value::as_str),
            ) {
                out.insert(u.to_owned(), role.to_owned());
            }
        }
        Ok(out)
    }

    /// No valid answer: past the threshold, the remote roles are withdrawn.
    async fn silent(&self, l: &LinkRow, why: &str, now: i64) -> Value {
        let since = l.last_ok_ms.unwrap_or(l.created_at_ms);
        let threshold =
            i64::try_from(self.settings.stale_after_secs).unwrap_or(i64::MAX / 1000) * 1000;
        if now - since > threshold {
            let revoked = self.withdraw(l).await;
            self.mark(l, true, Some(why), None).await;
            json!({ "link": l.id, "state": "stale", "error": why, "revoked": revoked })
        } else {
            self.mark(l, l.stale, Some(why), None).await;
            json!({ "link": l.id, "state": "waiting", "error": why,
                    "withdrawn_in_ms": threshold - (now - since) })
        }
    }

    async fn mark(&self, l: &LinkRow, stale: bool, error: Option<&str>, roles: Option<Value>) {
        let ok = roles.is_some();
        let r = sqlx::query(
            "UPDATE remote_links SET stale = $2, last_error = $3, roles = COALESCE($4, roles),
               last_ok_ms = CASE WHEN $5 THEN $6 ELSE last_ok_ms END, updated_at_ms = $6 WHERE id = $1",
        )
        .bind(&l.id)
        .bind(stale)
        .bind(error)
        .bind(roles)
        .bind(ok)
        .bind(now_ms())
        .execute(self.store.pool())
        .await;
        if let Err(e) = r {
            tracing::warn!(link = %l.id, error = %e, "remote: link not updated");
        }
    }

    /// The roles this link wrote on its node: person → role.
    async fn owned(
        &self,
        l: &LinkRow,
    ) -> Result<(BTreeMap<String, String>, BTreeSet<String>), String> {
        let rows: Vec<(String, String, Option<String>)> =
            sqlx::query_as("SELECT subject, role, call_id FROM role_grants WHERE node = $1")
                .bind(&l.node)
                .fetch_all(self.store.pool())
                .await
                .map_err(db)?;
        let m = marker(&l.id);
        let mut owned = BTreeMap::new();
        let mut local = BTreeSet::new();
        for (u, r, c) in rows {
            if c.as_deref() == Some(m.as_str()) {
                owned.insert(u, r);
            } else {
                local.insert(u);
            }
        }
        Ok((owned, local))
    }

    fn ctx(l: &LinkRow) -> WriteCtx {
        WriteCtx {
            by: None,
            call_id: Some(marker(&l.id)),
            journal: None,
            only_if_none: false,
            ..Default::default()
        }
    }

    /// Applies the roles received on the child node. A role given here
    /// (not by the link) wins; a role unknown to this model is skipped.
    async fn apply(&self, l: &LinkRow, roles: &BTreeMap<String, String>) -> Value {
        let (owned, local) = match self.owned(l).await {
            Ok(x) => x,
            Err(e) => return json!({ "error": e }),
        };
        let Ok(node) = NodeKey::parse(&l.node) else {
            return json!({ "error": "bad node key" });
        };
        let authz = self.authz();
        let ctx = Self::ctx(l);
        let (mut granted, mut revoked) = (0, 0);
        let mut skipped = Vec::new();
        let mut errors = Vec::new();
        for (u, r) in roles {
            if !self.model.has_role(r) {
                skipped.push(format!("{u}: {r} (unknown here)"));
                continue;
            }
            if local.contains(u) {
                skipped.push(format!("{u}: a role given here"));
                continue;
            }
            if owned.get(u) == Some(r) {
                continue;
            }
            let Ok(user) = UserId::parse(u) else {
                skipped.push(format!("{u}: not a user ID"));
                continue;
            };
            match authz
                .write(
                    &Write::Grant {
                        node: node.clone(),
                        user,
                        role: r.clone(),
                    },
                    &ctx,
                )
                .await
            {
                Ok(_) => granted += 1,
                Err(e) => errors.push(format!("{u}: {e}")),
            }
        }
        for u in owned.keys() {
            if roles.get(u).is_some_and(|r| self.model.has_role(r)) {
                continue;
            }
            let Ok(user) = UserId::parse(u) else { continue };
            match authz
                .write(
                    &Write::Revoke {
                        node: node.clone(),
                        user,
                    },
                    &ctx,
                )
                .await
            {
                Ok(_) => revoked += 1,
                Err(e) => errors.push(format!("{u}: {e}")),
            }
        }
        let mut out = json!({ "granted": granted, "revoked": revoked, "skipped": skipped });
        if !errors.is_empty() {
            out["error"] = json!(errors.join("; "));
        }
        out
    }

    /// Withdraws every role this link wrote. Returns how many.
    async fn withdraw(&self, l: &LinkRow) -> usize {
        self.apply(l, &BTreeMap::new())
            .await
            .get("revoked")
            .and_then(Value::as_u64)
            .map_or(0, |n| usize::try_from(n).unwrap_or(0))
    }

    // ------------------------------------------------------- list, unlink

    /// Both sides' links and this Stroma's key.
    pub async fn list(&self) -> Result<Value, String> {
        let links =
            sqlx::query_as::<_, LinkRow>(concat!(link_select!(), " ORDER BY created_at_ms"))
                .fetch_all(self.store.pool())
                .await
                .map_err(db)?;
        Ok(json!({
            "server": self.server_name,
            "key": self.key.as_ref().map(|k| k.public_hex()),
            "settings": { "refresh_secs": self.settings.refresh_secs,
                          "stale_after_secs": self.settings.stale_after_secs },
            "links": links,
        }))
    }

    /// Removes a link on this side (an owner of its node here). On the child
    /// side, the roles it wrote are withdrawn; on the parent side, the child's
    /// Stroma is refused from its next request on.
    pub async fn unlink(&self, id: &str, by: &UserId) -> Result<Value, String> {
        let l = self
            .link(id)
            .await?
            .ok_or_else(|| format!("no link {id} here"))?;
        if l.state == "unlinked" {
            return Err(format!("link {id} is already unlinked"));
        }
        let node = NodeKey::parse(&l.node).map_err(|e| e.to_string())?;
        let (ok, role) = self.owner(by, &node).await?;
        if !ok {
            return Err(format!(
                "{by} is not an {OWNER} of {} (role: {}): only an {OWNER} removes a link",
                l.node,
                role.as_deref().unwrap_or("none")
            ));
        }
        let revoked = if l.side == "child" {
            self.withdraw(&l).await
        } else {
            0
        };
        let mut tx = self.store.begin_pg().await.map_err(st)?;
        sqlx::query("UPDATE remote_links SET state = 'unlinked', updated_at_ms = $2 WHERE id = $1")
            .bind(id)
            .bind(now_ms())
            .execute(&mut *tx.conn())
            .await
            .map_err(db)?;
        Self::journal(
            &mut tx,
            UNLINK_ACTION,
            by,
            json!({ "link": id, "side": l.side, "node": l.node }),
            json!({ "revoked": revoked }),
        )
        .await?;
        tx.commit_pg().await.map_err(st)?;
        Ok(json!({ "link": id, "side": l.side, "state": "unlinked", "revoked": revoked }))
    }
}

// -------------------------------------------------------------------- routes

/// The routes the other Stroma calls (no session: each request is signed).
pub fn router(remote: Arc<Remote>) -> axum::Router {
    use axum::routing::post;
    axum::Router::new()
        .route(ROLES_PATH, post(roles_route))
        .route(CONFIRM_PATH, post(confirm_route))
        .with_state(remote)
}

fn answer(r: Result<Value, Refusal>) -> (axum::http::StatusCode, axum::Json<Value>) {
    match r {
        Ok(v) => (axum::http::StatusCode::OK, axum::Json(v)),
        Err((code, why)) => (
            axum::http::StatusCode::from_u16(code).unwrap_or(axum::http::StatusCode::FORBIDDEN),
            axum::Json(json!({ "refused": why })),
        ),
    }
}

fn body(bytes: &[u8]) -> Result<Value, Refusal> {
    serde_json::from_slice(bytes).map_err(|e| (400, format!("not JSON: {e}")))
}

async fn roles_route(
    axum::extract::State(r): axum::extract::State<Arc<Remote>>,
    bytes: axum::body::Bytes,
) -> (axum::http::StatusCode, axum::Json<Value>) {
    let out = match body(&bytes) {
        Ok(doc) => r.on_roles(&doc).await,
        Err(e) => Err(e),
    };
    answer(out)
}

async fn confirm_route(
    axum::extract::State(r): axum::extract::State<Arc<Remote>>,
    bytes: axum::body::Bytes,
) -> (axum::http::StatusCode, axum::Json<Value>) {
    let out = match body(&bytes) {
        Ok(doc) => r.on_confirm(&doc).await,
        Err(e) => Err(e),
    };
    answer(out)
}

/// The daemon's `remote` worker: every `refresh_secs`, each child link asks
/// its parent.
pub async fn run(remote: Arc<Remote>) {
    let every = Duration::from_secs(remote.settings.refresh_secs.max(1));
    loop {
        tokio::time::sleep(every).await;
        let r = remote.clone();
        match crate::workers::pass("remote", async move { r.sync_once().await }).await {
            Some(Ok(Value::Array(v))) if !v.is_empty() => {
                for x in v {
                    if x.get("error").is_some() {
                        tracing::warn!(link = %x["link"], state = %x["state"], error = %x["error"], "remote link");
                    }
                }
            }
            Some(Err(e)) => tracing::warn!(error = %e, "remote worker: database error"),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_names() {
        assert!(valid_server("one.example"));
        assert!(valid_server("one.example:8448"));
        assert!(valid_server("[::1]:8448"));
        assert!(!valid_server(""));
        assert!(!valid_server("one.example/x"));
        assert!(!valid_server("a b"));
    }

    #[test]
    fn the_marker_names_the_link() {
        assert_eq!(marker("abc"), "remote:abc");
    }

    #[test]
    fn an_offer_reads_back() {
        let v = json!({ "format": OFFER_FORMAT, "id": "x", "parent": { "server": "one.example", "key": "k3x9a2",
            "name": "Team", "kind": "team" }, "url": "https://stroma.one.example", "child_server": "two.example",
            "child_kinds": ["team"], "op": "create", "child_key": null, "by": "@alice:one.example",
            "expires_at_ms": 2, "at_ms": 1 });
        let o: Offer = serde_json::from_value(v).unwrap();
        assert_eq!(o.parent.server, "one.example");
        assert_eq!(o.child_key, None);
    }

    #[test]
    fn defaults_bound_the_delay() {
        let s = RemoteSettings::default();
        assert!(s.stale_after_secs > s.refresh_secs);
    }
}
