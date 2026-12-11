// SPDX-License-Identifier: AGPL-3.0-or-later
//! Transfer of a branch from one Stroma to another (stroma-13, part A). See
//! `docs/transfer.md`.
//!
//! The unit is a branch: a node and everything below it (an organisation is
//! only the highest branch). Matrix does not move a room (in a room v12 the
//! creator keeps its power): the destination creates new rooms, each naming the
//! old one as its predecessor, and the source puts a tombstone in each old room
//! pointing to the new one.
//!
//! - **Export** (source, [`Transfers::export`]): the operator, for an owner of
//!   the branch (`--as`), writes a package `stroma.package.v1` signed with this
//!   Stroma's Ed25519 key: the branch as a `stroma.import.v1` file (keys,
//!   aliases, kinds, roles — the roles inherited from above the branch brought
//!   onto its root, so that everyone keeps the same rights —, visibility,
//!   capabilities), the old room of each node, the journal of the branch
//!   (action, actor, status, time: never an input), the accounts of the
//!   capabilities by their field names only (their owners set them again at
//!   the destination), and the data of the capabilities that carry their own
//!   (`transfer = true`). By default the export freezes the branch: its root is
//!   archived (its rooms become read-only), and restoring it is refused while
//!   the transfer holds.
//! - **Import** (destination, [`Transfers::import_package`]): the signature is
//!   checked against the keys trusted here, then the file is imported by the
//!   same path as `stroma import` (`crate::import::Importer`): same keys,
//!   former identifiers as aliases, a dry run by default, replayed without
//!   writing. The journal of the source is kept (`stroma transfer history`).
//! - **Receipt** (destination) once the new rooms exist, signed; **close**
//!   (source) with it: the tombstones. **Rollback** (source) before the close
//!   or within the retention; **purge** (source) after it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use stroma_authz::model::OWNER;
use stroma_authz::{Engine, Model, PgAuthzStore};
use stroma_capabilities::Registry;
use stroma_graph::import::{ImportCapability, ImportFile, ImportNode};
use stroma_graph::ports::store::{
    CallStatus, GraphStore, GraphTx, JournalEntry, StoreError, resolve_text,
};
use stroma_graph::{
    Actor, CHANGE_FORMAT_VERSION, Change, ChangeEvent, Node, NodeKey, RoomId, UserId,
};
use stroma_matrix::MatrixApi;
use stroma_store::{PgStore, PgTx};

use crate::import::{Importer, Report};

pub const PACKAGE_FORMAT: &str = "stroma.package.v1";
pub const RECEIPT_FORMAT: &str = "stroma.receipt.v1";
pub const EXPORT_ACTION: &str = "graph.transfer.export";
pub const IMPORT_ACTION: &str = "graph.transfer.import";
pub const CLOSE_ACTION: &str = "graph.transfer.close";
pub const ROLLBACK_ACTION: &str = "graph.transfer.rollback";
pub const PURGE_ACTION: &str = "graph.transfer.purge";

const DAY_MS: i64 = 86_400_000;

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

// ---------------------------------------------------------------- signatures

/// This Stroma's Ed25519 key (`[transfer] signing_key`): signs its packages
/// and receipts.
pub struct TransferKey(Ed25519KeyPair);

impl std::fmt::Debug for TransferKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("TransferKey")
            .field(&self.public_hex())
            .finish()
    }
}

impl TransferKey {
    /// From its seed: 64 hexadecimal characters.
    pub fn from_seed_hex(seed: &str) -> Result<Self, String> {
        let bytes = hex::decode(seed.trim())
            .map_err(|_| "the transfer key is 64 hexadecimal characters".to_owned())?;
        if bytes.len() != 32 {
            return Err("the transfer key is 64 hexadecimal characters".into());
        }
        Ed25519KeyPair::from_seed_unchecked(&bytes)
            .map(Self)
            .map_err(|e| format!("transfer key: {e}"))
    }

    /// A new key: its seed (to keep secret) and the key.
    pub fn generate() -> Result<(String, Self), String> {
        let mut seed = [0u8; 32];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut seed)
            .map_err(|_| "no randomness".to_owned())?;
        let hexed = hex::encode(seed);
        Ok((hexed.clone(), Self::from_seed_hex(&hexed)?))
    }

    pub fn public_hex(&self) -> String {
        hex::encode(self.0.public_key().as_ref())
    }

    /// Signs a document (an object): its canonical form without `signature`;
    /// the signature is added as `{"alg": "ed25519", "key", "value"}`.
    pub fn sign(&self, doc: &mut Value) {
        if let Some(o) = doc.as_object_mut() {
            o.remove("signature");
        }
        let sig = self.0.sign(canonical(doc).as_bytes());
        if let Some(o) = doc.as_object_mut() {
            o.insert(
                "signature".into(),
                json!({ "alg": "ed25519", "key": self.public_hex(), "value": hex::encode(sig.as_ref()) }),
            );
        }
    }
}

/// The canonical form signed: JSON with the keys of every object sorted, no
/// space.
pub fn canonical(v: &Value) -> String {
    match v {
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap_or_default(),
                        canonical(&o[k])
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// Checks the signature of a document against the trusted keys; returns the
/// key that signed it.
pub fn verify(doc: &Value, trusted: &[String]) -> Result<String, String> {
    let sig = doc
        .get("signature")
        .ok_or_else(|| "not signed".to_owned())?;
    if sig.get("alg").and_then(Value::as_str) != Some("ed25519") {
        return Err("signature: alg must be ed25519".into());
    }
    let key = sig
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !trusted.iter().any(|t| t.eq_ignore_ascii_case(&key)) {
        return Err(format!(
            "signed by {key}, a key not trusted here (--trust or [transfer] trusted_keys)"
        ));
    }
    let value = sig.get("value").and_then(Value::as_str).unwrap_or_default();
    let (Ok(k), Ok(s)) = (hex::decode(&key), hex::decode(value)) else {
        return Err("signature: not hexadecimal".into());
    };
    let mut unsigned = doc.clone();
    if let Some(o) = unsigned.as_object_mut() {
        o.remove("signature");
    }
    UnparsedPublicKey::new(&ED25519, k)
        .verify(canonical(&unsigned).as_bytes(), &s)
        .map_err(|_| "bad signature: the document was changed after it was signed".to_owned())?;
    Ok(key)
}

fn sha256_hex(text: &str) -> String {
    hex::encode(ring::digest::digest(&ring::digest::SHA256, text.as_bytes()).as_ref())
}

// ------------------------------------------------------------------- formats

/// Where a package comes from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// The source's Matrix server name.
    pub server_name: String,
    /// Stroma's account there.
    pub stroma: String,
}

/// The data a capability gave for one of its installations in the branch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityData {
    pub capability: String,
    pub instance: String,
    /// The node's key.
    pub node: String,
    pub data: Value,
}

/// An account of a capability in the branch: its field names only, to set
/// again at the destination (never a value).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretRef {
    pub capability: String,
    pub instance: String,
    /// The node's key (an account of a space).
    pub space: String,
    pub fields: Vec<String>,
    /// `redeposit`: its owners set it again at the destination.
    pub mode: String,
}

/// `stroma.package.v1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Package {
    pub format: String,
    pub id: String,
    pub created_at_ms: i64,
    pub source: Source,
    /// The key of the branch's root.
    pub root: String,
    /// The owner the export was made for.
    pub by: String,
    /// Whether the source froze the branch (the last synchronisation).
    pub frozen: bool,
    /// The branch, as `stroma import` reads it.
    pub import: ImportFile,
    /// The journal of the branch at the source, oldest first.
    #[serde(default)]
    pub history: Vec<Value>,
    #[serde(default)]
    pub capability_data: Vec<CapabilityData>,
    #[serde(default)]
    pub secrets: Vec<SecretRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<Value>,
}

/// `stroma.receipt.v1`: the destination's new rooms.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub format: String,
    pub package: String,
    pub server_name: String,
    /// The root's key.
    pub root: String,
    /// Node key → its new room.
    pub rooms: BTreeMap<String, String>,
    pub at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<Value>,
}

// ------------------------------------------------------------------- reports

/// What `stroma export` says (the package itself goes to its file).
#[derive(Debug, Clone, Default, Serialize)]
pub struct ExportReport {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    pub nodes: usize,
    pub rooms: usize,
    pub roles: usize,
    /// Roles brought onto the root from above the branch.
    pub roles_inherited: usize,
    pub history: usize,
    pub capability_data: usize,
    /// Accounts to set again at the destination (field names only).
    pub redeposit: Vec<SecretRef>,
    /// Parents outside the branch, dropped (a node of several parents).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parents_dropped: Vec<String>,
    pub frozen: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

impl ExportReport {
    fn refused(why: impl Into<String>) -> Self {
        Self {
            refused: Some(why.into()),
            ..Self::default()
        }
    }
}

/// What `stroma import` of a package says.
#[derive(Debug, Clone, Default, Serialize)]
pub struct PackageReport {
    pub format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub import: Option<Report>,
    pub history: usize,
    pub capability_data: Vec<Value>,
    pub redeposit: Vec<SecretRef>,
}

impl PackageReport {
    pub fn ok(&self) -> bool {
        self.refused.is_none()
            && self.import.as_ref().is_some_and(Report::ok)
            && self
                .capability_data
                .iter()
                .all(|c| c.get("error").is_none())
    }
}

// ----------------------------------------------------------------- transfers

/// What the transfer commands are given.
pub struct Transfers<'a> {
    pub store: &'a PgStore,
    pub matrix: &'a dyn MatrixApi,
    pub model: &'a Model,
    pub registry: &'a Registry,
    /// This Stroma's key (export, receipt).
    pub key: Option<&'a TransferKey>,
    /// Keys trusted here (configuration and `--trust`).
    pub trusted: Vec<String>,
    pub server_name: String,
    pub retention_days: u32,
}

impl std::fmt::Debug for Transfers<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transfers")
            .field("server_name", &self.server_name)
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

/// A transfer as recorded (`transfers`).
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct TransferRow {
    pub package_id: String,
    pub direction: String,
    pub root: String,
    pub state: String,
    pub by_user: String,
    pub peer: Option<String>,
    pub peer_key: Option<String>,
    pub was_archived: bool,
    pub package_sha256: String,
    pub rooms: Value,
    pub created_at_ms: i64,
    pub closed_at_ms: Option<i64>,
    pub updated_at_ms: i64,
}

/// The columns of a [`TransferRow`].
macro_rules! row_select {
    () => {
        "SELECT package_id, direction, root, state, by_user, peer, peer_key, was_archived, package_sha256,
    rooms, created_at_ms, closed_at_ms, updated_at_ms FROM transfers"
    };
}

/// Old rooms of a package's nodes: key → `{"old": room}`.
fn old_rooms(file: &ImportFile) -> BTreeMap<String, Value> {
    file.nodes
        .iter()
        .filter_map(|n| {
            n.predecessor
                .as_ref()
                .map(|r| (n.id.clone(), json!({ "old": r })))
        })
        .collect()
}

impl Transfers<'_> {
    fn engine(&self) -> Engine {
        let graph: Arc<dyn GraphStore> = Arc::new(self.store.clone());
        let authz: Arc<dyn stroma_authz::AuthzStore> =
            Arc::new(PgAuthzStore::new(self.store.clone()));
        Engine::new(Arc::new(self.model.clone()), graph, authz)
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

    async fn row(&self, package: &str) -> Result<TransferRow, String> {
        let mut tx = self.store.begin_pg().await.map_err(st)?;
        let row =
            sqlx::query_as::<_, TransferRow>(concat!(row_select!(), " WHERE package_id = $1"))
                .bind(package)
                .fetch_optional(&mut *tx.conn())
                .await
                .map_err(db)?;
        let _ = tx.rollback_pg().await;
        row.ok_or_else(|| format!("no transfer {package} here"))
    }

    /// Every transfer recorded here, newest first.
    pub async fn list(&self) -> Result<Vec<TransferRow>, String> {
        let mut tx = self.store.begin_pg().await.map_err(st)?;
        let rows = sqlx::query_as::<_, TransferRow>(concat!(
            row_select!(),
            " ORDER BY created_at_ms DESC"
        ))
        .fetch_all(&mut *tx.conn())
        .await
        .map_err(db)?;
        let _ = tx.rollback_pg().await;
        Ok(rows)
    }

    /// The source's journal of a transfer imported here.
    pub async fn history(&self, package: &str) -> Result<Vec<Value>, String> {
        self.row(package).await?;
        let mut tx = self.store.begin_pg().await.map_err(st)?;
        let rows = sqlx::query_scalar(
            "SELECT entry FROM transfer_history WHERE package_id = $1 ORDER BY seq",
        )
        .bind(package)
        .fetch_all(&mut *tx.conn())
        .await
        .map_err(db)?;
        let _ = tx.rollback_pg().await;
        Ok(rows)
    }

    /// `stroma export`: the package of the branch under `root` (its text, to
    /// write to a file) and what was done. Refused when `by` is not an owner of
    /// the root, when the branch is already held by a transfer, when this
    /// Stroma has no key.
    pub async fn export(
        &self,
        root: &str,
        by: &UserId,
        freeze: bool,
    ) -> (ExportReport, Option<String>) {
        let Some(key) = self.key else {
            return (
                ExportReport::refused(
                    "no transfer key here ([transfer] signing_key_file; stroma transfer keygen)",
                ),
                None,
            );
        };
        match self.export_in(key, root, by, freeze).await {
            Ok(x) => x,
            Err(e) => (ExportReport::refused(e), None),
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn export_in(
        &self,
        key: &TransferKey,
        root: &str,
        by: &UserId,
        freeze: bool,
    ) -> Result<(ExportReport, Option<String>), String> {
        // Who may: an owner of the root (by inheritance too).
        let mut tx = self.store.begin_pg().await.map_err(st)?;
        let resolved = resolve_text(&mut tx, root)
            .await
            .map_err(st)?
            .ok_or_else(|| format!("no node {root}"))?;
        let _ = tx.rollback_pg().await;
        let root_key = resolved.key.clone();
        let engine = self.engine();
        let role = engine
            .role_of(by, &root_key)
            .await
            .map_err(|e| e.to_string())?;
        if !role
            .as_deref()
            .is_some_and(|r| self.model.includes(r, OWNER))
        {
            return Ok((
                ExportReport::refused(format!(
                    "{by} is not an {OWNER} of {} (role: {}): only an {OWNER} transfers a branch",
                    resolved.canonical,
                    role.as_deref().unwrap_or("none")
                )),
                None,
            ));
        }

        let mut tx = self.store.begin_pg().await.map_err(st)?;
        tx.lock_for(std::slice::from_ref(&root_key))
            .await
            .map_err(st)?;
        if let Some(t) = tx.transfer_hold(&root_key).await.map_err(st)? {
            let _ = tx.rollback_pg().await;
            return Ok((
                ExportReport::refused(format!(
                    "{} is already held by transfer {t} (roll it back first)",
                    resolved.canonical
                )),
                None,
            ));
        }
        let root_node = tx
            .node(&root_key)
            .await
            .map_err(st)?
            .ok_or_else(|| format!("no node {root}"))?;
        let mut nodes: Vec<Node> = vec![root_node.clone()];
        nodes.extend(tx.nodes_below(&root_key).await.map_err(st)?);
        let keys: Vec<String> = nodes.iter().map(|n| n.key.to_string()).collect();
        let in_branch: BTreeSet<String> = keys.iter().cloned().collect();

        // Roles, visibility, capabilities of the branch.
        let grants: Vec<(String, String, String)> =
            sqlx::query_as("SELECT node, subject, role FROM role_grants WHERE node = ANY($1)")
                .bind(&keys)
                .fetch_all(&mut *tx.conn())
                .await
                .map_err(db)?;
        let mut roles: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for (n, u, r) in grants {
            roles.entry(n).or_default().insert(u, r);
        }
        let vis: BTreeMap<String, String> = sqlx::query_as::<_, (String, String)>(
            "SELECT node, visibility FROM node_visibility WHERE node = ANY($1)",
        )
        .bind(&keys)
        .fetch_all(&mut *tx.conn())
        .await
        .map_err(db)?
        .into_iter()
        .collect();
        let installs: Vec<(String, String, String, bool, Value)> = sqlx::query_as(
            "SELECT node, capability, instance, enabled, settings FROM capability_installs
             WHERE node = ANY($1) ORDER BY node, capability, instance",
        )
        .bind(&keys)
        .fetch_all(&mut *tx.conn())
        .await
        .map_err(db)?;
        let secrets: Vec<(String, String, String, Vec<String>)> = sqlx::query_as(
            "SELECT owner, capability, instance, fields FROM capability_secrets
             WHERE scope = 'space' AND owner = ANY($1) ORDER BY owner, capability, instance",
        )
        .bind(&keys)
        .fetch_all(&mut *tx.conn())
        .await
        .map_err(db)?;

        // The roles that hold on the root from above the branch: brought onto
        // the root (each person's strongest), so that the rights stay the same
        // once the branch has no parent.
        let mut roles_inherited = 0;
        let ancestors: Vec<String> = tx
            .ancestors(&root_key)
            .await
            .map_err(st)?
            .into_iter()
            .map(|k| k.to_string())
            .collect();
        if !ancestors.is_empty() {
            let above: Vec<String> = sqlx::query_scalar(
                "SELECT DISTINCT subject FROM role_grants WHERE node = ANY($1) ORDER BY subject",
            )
            .bind(&ancestors)
            .fetch_all(&mut *tx.conn())
            .await
            .map_err(db)?;
            for u in above {
                let Ok(user) = UserId::parse(&u) else {
                    continue;
                };
                let Some(r) = engine
                    .role_of(&user, &root_key)
                    .await
                    .map_err(|e| e.to_string())?
                else {
                    continue;
                };
                let at_root = roles.entry(root_key.to_string()).or_default();
                let stronger = match at_root.get(&u) {
                    None => true,
                    Some(have) => have != &r && self.model.includes(&r, have),
                };
                if stronger {
                    at_root.insert(u, r);
                    roles_inherited += 1;
                }
            }
        }
        let mut root_vis = vis.get(root_key.as_str()).cloned();
        if root_vis.is_none() && !ancestors.is_empty() {
            root_vis = Some(
                engine
                    .effective_visibility(&root_key)
                    .await
                    .map_err(|e| e.to_string())?
                    .as_str()
                    .to_owned(),
            );
        }

        // The nodes as `stroma import` reads them.
        let mut file_nodes = Vec::new();
        let mut parents_dropped = Vec::new();
        let mut rooms = 0;
        for n in &nodes {
            let is_root = n.key == root_key;
            let mut parents = Vec::new();
            if !is_root {
                for p in &n.parents {
                    if in_branch.contains(p.as_str()) {
                        parents.push(p.to_string());
                    } else {
                        parents_dropped.push(format!("{} under {p}", n.key));
                    }
                }
            }
            let predecessor = n.hydration.room_id().map(ToString::to_string);
            if predecessor.is_some() {
                rooms += 1;
            }
            let aliases: Vec<String> = tx
                .aliases(&n.key)
                .await
                .map_err(st)?
                .into_iter()
                .map(|a| a.as_str().to_owned())
                .filter(|a| a != n.key.as_str())
                .collect();
            file_nodes.push(ImportNode {
                id: n.key.to_string(),
                key: Some(n.key.to_string()),
                slug: Some(n.slug.to_string()),
                name: n.name.clone(),
                kind: n.kind.to_string(),
                parents,
                archived: n.archived,
                room: None,
                origin: None,
                predecessor,
                aliases,
                visibility: if is_root {
                    root_vis.clone()
                } else {
                    vis.get(n.key.as_str()).cloned()
                },
                roles: roles.remove(n.key.as_str()).unwrap_or_default(),
                capabilities: installs
                    .iter()
                    .filter(|i| i.0 == n.key.as_str())
                    .map(|i| ImportCapability {
                        capability: i.1.clone(),
                        instance: i.2.clone(),
                        enabled: i.3,
                        settings: i.4.clone(),
                    })
                    .collect(),
            });
        }
        let roles_count = file_nodes.iter().map(|n| n.roles.len()).sum();

        // The journal of the branch: the calls whose input or changes name one
        // of its nodes (action, actor, status, time; never an input).
        let history: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('call_id', a.call_id, 'action', a.action, 'actor', a.actor,
                 'actor_kind', a.actor_kind, 'status', a.status, 'at_ms', a.at_ms)
             FROM action_calls a
             WHERE EXISTS (SELECT 1 FROM unnest($1::text[]) k WHERE a.input::text LIKE '%' || k || '%')
                OR a.call_id IN (SELECT o.change->>'call_id' FROM outbox o
                   WHERE o.change->'event'->>'key' = ANY($1) OR o.change->'event'->'node'->>'key' = ANY($1))
             ORDER BY a.at_ms, a.call_id",
        )
        .bind(&keys)
        .fetch_all(&mut *tx.conn())
        .await
        .map_err(db)?;

        let package_id = uuid::Uuid::now_v7().to_string();
        // The capabilities that carry their own data.
        let mut capability_data = Vec::new();
        for (node, cap, instance, enabled, _) in &installs {
            let Some(s) = self.registry.get(cap) else {
                continue;
            };
            if !*enabled || !s.manifest.transfer {
                continue;
            }
            let body = json!({ "package": package_id, "node": node, "instance": instance,
                               "source": self.server_name });
            let data = post_capability(s, "transfer/export", &body)
                .await
                .map_err(|e| format!("{cap} cannot export its data of {node}: {e}"))?;
            capability_data.push(CapabilityData {
                capability: cap.clone(),
                instance: instance.clone(),
                node: node.clone(),
                data: data.get("data").cloned().unwrap_or(data),
            });
        }
        let redeposit: Vec<SecretRef> = secrets
            .into_iter()
            .map(|(owner, capability, instance, fields)| SecretRef {
                capability,
                instance,
                space: owner,
                fields,
                mode: "redeposit".into(),
            })
            .collect();

        let package = Package {
            format: PACKAGE_FORMAT.into(),
            id: package_id.clone(),
            created_at_ms: now_ms(),
            source: Source {
                server_name: self.server_name.clone(),
                stroma: self.matrix.me().to_string(),
            },
            root: root_key.to_string(),
            by: by.to_string(),
            frozen: freeze,
            import: ImportFile {
                format: stroma_graph::import::IMPORT_FORMAT.into(),
                source: Some(format!(
                    "transfer {package_id} from {} ({})",
                    self.server_name, resolved.canonical
                )),
                nodes: file_nodes,
                accounts: Vec::new(),
                command_rooms: Vec::new(),
            },
            history,
            capability_data,
            secrets: redeposit.clone(),
            signature: None,
        };
        let mut doc = serde_json::to_value(&package).map_err(|e| e.to_string())?;
        key.sign(&mut doc);
        let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
        let sha = sha256_hex(&text);

        // The freeze (the last synchronisation) and the record, journaled.
        let call_id = Self::journal(
            &mut tx,
            EXPORT_ACTION,
            by,
            json!({ "node": resolved.canonical.to_string(), "package": package_id }),
            json!({ "nodes": package.import.nodes.len(), "rooms": rooms,
                    "history": package.history.len(), "frozen": freeze, "sha256": sha }),
        )
        .await?;
        if freeze && !root_node.archived {
            let mut n = root_node.clone();
            n.archived = true;
            tx.update_node(&n).await.map_err(st)?;
            let subtree = tx.descendants(&root_key).await.map_err(st)?;
            Self::change(
                &mut tx,
                by,
                &call_id,
                ChangeEvent::NodeArchived {
                    key: root_key.clone(),
                    subtree,
                },
            )
            .await?;
        }
        let now = now_ms();
        sqlx::query(
            "INSERT INTO transfers (package_id, direction, root, state, by_user, was_archived, package_sha256,
               rooms, created_at_ms, updated_at_ms) VALUES ($1, 'out', $2, $3, $4, $5, $6, $7, $8, $8)",
        )
        .bind(&package_id)
        .bind(root_key.as_str())
        .bind(if freeze { "frozen" } else { "exported" })
        .bind(by.as_str())
        .bind(root_node.archived)
        .bind(&sha)
        .bind(json!(old_rooms(&package.import)))
        .bind(now)
        .execute(&mut *tx.conn())
        .await
        .map_err(db)?;
        tx.commit_pg().await.map_err(st)?;

        let report = ExportReport {
            ok: true,
            refused: None,
            package: Some(package_id),
            root: Some(resolved.canonical.to_string()),
            nodes: package.import.nodes.len(),
            rooms,
            roles: roles_count,
            roles_inherited,
            history: package.history.len(),
            capability_data: package.capability_data.len(),
            redeposit,
            parents_dropped,
            frozen: freeze,
            public_key: Some(key.public_hex()),
            sha256: Some(sha),
        };
        Ok((report, Some(text)))
    }

    /// `stroma import` of a package: checked (signature, trusted key), then
    /// imported as a `stroma.import.v1` file by `importer`; with `apply`, the
    /// transfer is recorded with the source's journal, and the capabilities
    /// that carry their own data get it.
    pub async fn import_package(
        &self,
        importer: &Importer<'_>,
        text: &str,
        under: Option<&str>,
        apply: bool,
    ) -> PackageReport {
        let mut report = PackageReport {
            format: PACKAGE_FORMAT.into(),
            ..PackageReport::default()
        };
        let doc: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                report.refused = Some(format!("not a package: {e}"));
                return report;
            }
        };
        match verify(&doc, &self.trusted) {
            Ok(k) => report.signed_by = Some(k),
            Err(e) => {
                report.refused = Some(e);
                return report;
            }
        }
        let pkg: Package = match serde_json::from_value(doc) {
            Ok(p) => p,
            Err(e) => {
                report.refused = Some(format!("not a {PACKAGE_FORMAT} package: {e}"));
                return report;
            }
        };
        if pkg.format != PACKAGE_FORMAT {
            report.refused = Some(format!("format {} (expected {PACKAGE_FORMAT})", pkg.format));
            return report;
        }
        if pkg.source.server_name == self.server_name {
            report.refused =
                Some("this package comes from this server: a transfer goes to another one".into());
            return report;
        }
        report.package = Some(pkg.id.clone());
        report.source = Some(pkg.source.clone());
        report.history = pkg.history.len();
        report.redeposit.clone_from(&pkg.secrets);
        let mut file = pkg.import.clone();
        if let Some(u) = under {
            for n in &mut file.nodes {
                if n.id == pkg.root {
                    n.parents = vec![u.to_owned()];
                }
            }
        }
        let imported = importer.run(&file, apply).await;
        let ok = imported.ok();
        report.import = Some(imported);
        if !ok || !apply {
            return report;
        }
        match self.record_import(&pkg, text, importer).await {
            Err(e) => {
                report.refused = Some(format!("imported, but the transfer is not recorded: {e}"));
                return report;
            }
            // Replayed: the capabilities got their data the first time.
            Ok(false) => return report,
            Ok(true) => {}
        }
        for c in &pkg.capability_data {
            let Some(s) = self.registry.get(&c.capability) else {
                report
                    .capability_data
                    .push(json!({ "capability": c.capability, "node": c.node,
                    "error": "this capability is not loaded here" }));
                continue;
            };
            let body = json!({ "package": pkg.id, "node": c.node, "instance": c.instance,
                               "source": pkg.source.server_name, "data": c.data });
            match post_capability(s, "transfer/import", &body).await {
                Ok(_) => report
                    .capability_data
                    .push(json!({ "capability": c.capability,
                    "instance": c.instance, "node": c.node, "imported": true })),
                Err(e) => report
                    .capability_data
                    .push(json!({ "capability": c.capability,
                    "instance": c.instance, "node": c.node, "error": e })),
            }
        }
        report
    }

    /// The transfer recorded at the destination (once: a replay changes
    /// nothing); whether it is new.
    async fn record_import(
        &self,
        pkg: &Package,
        text: &str,
        importer: &Importer<'_>,
    ) -> Result<bool, String> {
        let mut tx = self.store.begin_pg().await.map_err(st)?;
        let now = now_ms();
        let inserted = sqlx::query(
            "INSERT INTO transfers (package_id, direction, root, state, by_user, peer, peer_key, package_sha256,
               rooms, created_at_ms, updated_at_ms)
             VALUES ($1, 'in', $2, 'imported', $3, $4, $5, $6, $7, $8, $8) ON CONFLICT (package_id) DO NOTHING",
        )
        .bind(&pkg.id)
        .bind(&pkg.root)
        .bind(&pkg.by)
        .bind(&pkg.source.server_name)
        .bind(
            pkg.signature
                .as_ref()
                .and_then(|s| s.get("key"))
                .and_then(Value::as_str),
        )
        .bind(sha256_hex(text))
        .bind(json!(old_rooms(&pkg.import)))
        .bind(now)
        .execute(&mut *tx.conn())
        .await
        .map_err(db)?
        .rows_affected();
        if inserted == 0 {
            let _ = tx.rollback_pg().await;
            return Ok(false);
        }
        for (i, h) in pkg.history.iter().enumerate() {
            sqlx::query(
                "INSERT INTO transfer_history (package_id, seq, entry) VALUES ($1, $2, $3)",
            )
            .bind(&pkg.id)
            .bind(i32::try_from(i).unwrap_or(i32::MAX))
            .bind(h)
            .execute(&mut *tx.conn())
            .await
            .map_err(db)?;
        }
        Self::journal(
            &mut tx,
            IMPORT_ACTION,
            &importer.actor.user,
            json!({ "package": pkg.id, "source": pkg.source.server_name, "root": pkg.root }),
            json!({ "nodes": pkg.import.nodes.len(), "history": pkg.history.len() }),
        )
        .await?;
        tx.commit_pg().await.map_err(st)?;
        Ok(true)
    }

    /// `stroma transfer receipt` (destination): the new rooms, signed. Refused
    /// while a node that had a room has no new one yet.
    pub async fn receipt(&self, package: &str) -> Result<String, String> {
        let key = self
            .key
            .ok_or("no transfer key here ([transfer] signing_key_file)")?;
        let row = self.row(package).await?;
        if row.direction != "in" {
            return Err(format!("{package} was not imported here"));
        }
        let mut tx = self.store.begin_pg().await.map_err(st)?;
        let mut rooms = BTreeMap::new();
        let mut missing = Vec::new();
        let mut map = row.rooms.as_object().cloned().unwrap_or_default();
        for (k, v) in &mut map {
            let nk = NodeKey::parse(k).map_err(|e| e.to_string())?;
            let room = tx
                .node(&nk)
                .await
                .map_err(st)?
                .and_then(|n| n.hydration.room_id().cloned());
            match room {
                Some(r) => {
                    rooms.insert(k.clone(), r.to_string());
                    v["new"] = json!(r.as_str());
                }
                None => missing.push(k.clone()),
            }
        }
        if !missing.is_empty() {
            let _ = tx.rollback_pg().await;
            return Err(format!(
                "no new room yet for {} (the projection creates them; try again)",
                missing.join(", ")
            ));
        }
        sqlx::query("UPDATE transfers SET rooms = $2, updated_at_ms = $3 WHERE package_id = $1")
            .bind(package)
            .bind(Value::Object(map))
            .bind(now_ms())
            .execute(&mut *tx.conn())
            .await
            .map_err(db)?;
        tx.commit_pg().await.map_err(st)?;
        let receipt = Receipt {
            format: RECEIPT_FORMAT.into(),
            package: package.to_owned(),
            server_name: self.server_name.clone(),
            root: row.root,
            rooms,
            at_ms: now_ms(),
            signature: None,
        };
        let mut doc = serde_json::to_value(&receipt).map_err(|e| e.to_string())?;
        key.sign(&mut doc);
        serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())
    }

    /// `stroma transfer close --receipt` (source): a tombstone in each old room
    /// pointing to its new one; the branch stays archived.
    pub async fn close(&self, receipt_text: &str) -> Result<Value, String> {
        let doc: Value =
            serde_json::from_str(receipt_text).map_err(|e| format!("not a receipt: {e}"))?;
        let signer = verify(&doc, &self.trusted)?;
        let r: Receipt = serde_json::from_value(doc).map_err(|e| format!("not a receipt: {e}"))?;
        if r.format != RECEIPT_FORMAT {
            return Err(format!("format {} (expected {RECEIPT_FORMAT})", r.format));
        }
        let row = self.row(&r.package).await?;
        if row.direction != "out" || row.root != r.root {
            return Err(format!("{} was not exported from here", r.package));
        }
        if row.state != "frozen" {
            return Err(format!(
                "transfer {} is {}: only a frozen export is closed (export without --no-freeze)",
                r.package, row.state
            ));
        }
        let mut map = row.rooms.as_object().cloned().unwrap_or_default();
        let mut tombstones = 0;
        for (k, v) in &mut map {
            let (Some(old), Some(new)) = (
                v.get("old").and_then(Value::as_str).map(str::to_owned),
                r.rooms.get(k),
            ) else {
                continue;
            };
            let old_id = RoomId::parse(&old).map_err(|e| e.to_string())?;
            self.matrix
                .put_state(
                    &old_id,
                    "m.room.tombstone",
                    "",
                    &json!({ "body": format!("This space moved to {}.", r.server_name),
                             "replacement_room": new }),
                )
                .await
                .map_err(|e| format!("tombstone in {old}: {e}"))?;
            v["new"] = json!(new);
            tombstones += 1;
        }
        let mut tx = self.store.begin_pg().await.map_err(st)?;
        let now = now_ms();
        sqlx::query(
            "UPDATE transfers SET state = 'closed', peer = $2, peer_key = $3, rooms = $4, closed_at_ms = $5,
               updated_at_ms = $5 WHERE package_id = $1",
        )
        .bind(&r.package)
        .bind(&r.server_name)
        .bind(&signer)
        .bind(Value::Object(map))
        .bind(now)
        .execute(&mut *tx.conn())
        .await
        .map_err(db)?;
        let by = UserId::parse(&row.by_user).map_err(|e| e.to_string())?;
        Self::journal(
            &mut tx,
            CLOSE_ACTION,
            &by,
            json!({ "package": r.package, "to": r.server_name }),
            json!({ "tombstones": tombstones }),
        )
        .await?;
        tx.commit_pg().await.map_err(st)?;
        Ok(
            json!({ "package": r.package, "state": "closed", "to": r.server_name,
                   "tombstones": tombstones, "retention_days": self.retention_days }),
        )
    }

    /// `stroma transfer rollback` (source): the branch as it was before the
    /// export, the tombstones lifted. Before the close, or within the
    /// retention after it.
    pub async fn rollback(&self, package: &str) -> Result<Value, String> {
        let row = self.row(package).await?;
        if row.direction != "out" {
            return Err(format!("{package} was not exported from here"));
        }
        let now = now_ms();
        match row.state.as_str() {
            "frozen" | "exported" => {}
            "closed" => {
                let until = row.closed_at_ms.unwrap_or(0) + i64::from(self.retention_days) * DAY_MS;
                if now > until {
                    return Err(format!(
                        "transfer {package} was closed more than {} days ago: no rollback",
                        self.retention_days
                    ));
                }
            }
            s => return Err(format!("transfer {package} is {s}: nothing to roll back")),
        }
        let mut lifted = 0;
        if row.state == "closed"
            && let Some(map) = row.rooms.as_object()
        {
            for v in map.values() {
                let (Some(old), Some(_)) = (
                    v.get("old").and_then(Value::as_str),
                    v.get("new").and_then(Value::as_str),
                ) else {
                    continue;
                };
                let old_id = RoomId::parse(old).map_err(|e| e.to_string())?;
                self.matrix
                    .put_state(&old_id, "m.room.tombstone", "", &json!({}))
                    .await
                    .map_err(|e| format!("tombstone in {old}: {e}"))?;
                lifted += 1;
            }
        }
        let by = UserId::parse(&row.by_user).map_err(|e| e.to_string())?;
        let root = NodeKey::parse(&row.root).map_err(|e| e.to_string())?;
        let mut tx = self.store.begin_pg().await.map_err(st)?;
        tx.lock_for(std::slice::from_ref(&root)).await.map_err(st)?;
        sqlx::query(
            "UPDATE transfers SET state = 'rolled_back', updated_at_ms = $2 WHERE package_id = $1",
        )
        .bind(package)
        .bind(now)
        .execute(&mut *tx.conn())
        .await
        .map_err(db)?;
        let call_id = Self::journal(
            &mut tx,
            ROLLBACK_ACTION,
            &by,
            json!({ "package": package }),
            json!({ "tombstones_lifted": lifted }),
        )
        .await?;
        let mut restored = false;
        if let Some(mut n) = tx.node(&root).await.map_err(st)?
            && n.archived
            && !row.was_archived
        {
            n.archived = false;
            tx.update_node(&n).await.map_err(st)?;
            let subtree = tx.descendants(&root).await.map_err(st)?;
            Self::change(
                &mut tx,
                &by,
                &call_id,
                ChangeEvent::NodeRestored { key: root, subtree },
            )
            .await?;
            restored = true;
        }
        tx.commit_pg().await.map_err(st)?;
        Ok(
            json!({ "package": package, "state": "rolled_back", "restored": restored,
                   "tombstones_lifted": lifted }),
        )
    }

    /// `stroma transfer purge` (source): once the retention is over (or
    /// `now_anyway`), the accounts and capabilities of the branch are erased
    /// here. Its rooms and roles stay: their history stays readable behind the
    /// tombstones.
    pub async fn purge(&self, package: &str, now_anyway: bool) -> Result<Value, String> {
        let row = self.row(package).await?;
        if row.direction != "out" || row.state != "closed" {
            return Err(format!(
                "transfer {package} is {} ({}): only a closed transfer is purged",
                row.state, row.direction
            ));
        }
        let now = now_ms();
        let until = row.closed_at_ms.unwrap_or(0) + i64::from(self.retention_days) * DAY_MS;
        if now < until && !now_anyway {
            return Err(format!(
                "transfer {package} may still be rolled back for {} more day(s): purge --now to purge it before",
                (until - now) / DAY_MS + 1
            ));
        }
        let by = UserId::parse(&row.by_user).map_err(|e| e.to_string())?;
        let root = NodeKey::parse(&row.root).map_err(|e| e.to_string())?;
        let mut tx = self.store.begin_pg().await.map_err(st)?;
        tx.lock_for(std::slice::from_ref(&root)).await.map_err(st)?;
        let mut keys = vec![root.to_string()];
        keys.extend(
            tx.descendants(&root)
                .await
                .map_err(st)?
                .into_iter()
                .map(|k| k.to_string()),
        );
        let secrets =
            sqlx::query("DELETE FROM capability_secrets WHERE scope = 'space' AND owner = ANY($1)")
                .bind(&keys)
                .execute(&mut *tx.conn())
                .await
                .map_err(db)?
                .rows_affected();
        let installs: Vec<(String, String, String)> = sqlx::query_as(
            "DELETE FROM capability_installs WHERE node = ANY($1) RETURNING node, capability, instance",
        )
        .bind(&keys)
        .fetch_all(&mut *tx.conn())
        .await
        .map_err(db)?;
        sqlx::query(
            "UPDATE transfers SET state = 'purged', updated_at_ms = $2 WHERE package_id = $1",
        )
        .bind(package)
        .bind(now)
        .execute(&mut *tx.conn())
        .await
        .map_err(db)?;
        let call_id = Self::journal(
            &mut tx,
            PURGE_ACTION,
            &by,
            json!({ "package": package, "before_retention": now < until }),
            json!({ "accounts": secrets, "capabilities": installs.len() }),
        )
        .await?;
        for (node, capability, instance) in &installs {
            let key = NodeKey::parse(node).map_err(|e| e.to_string())?;
            Self::change(
                &mut tx,
                &by,
                &call_id,
                ChangeEvent::CapabilityChanged {
                    key,
                    capability: capability.clone(),
                    instance: instance.clone(),
                    enabled: false,
                },
            )
            .await?;
        }
        tx.commit_pg().await.map_err(st)?;
        Ok(
            json!({ "package": package, "state": "purged", "accounts": secrets,
                   "capabilities": installs.len() }),
        )
    }
}

/// A signed call to a capability's transfer endpoint (as its actions are
/// called): `POST <url>/<path>`.
async fn post_capability(
    s: &stroma_capabilities::Service,
    path: &str,
    body: &Value,
) -> Result<Value, String> {
    let bytes = serde_json::to_vec(body).map_err(|e| e.to_string())?;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    let call_id = uuid::Uuid::now_v7().to_string();
    let res = reqwest::Client::new()
        .post(format!("{}/{path}", s.url))
        .timeout(std::time::Duration::from_secs(60))
        .header("content-type", "application/json")
        .header(
            stroma_capabilities::sign::SIGNATURE_HEADER,
            s.signer.sign(ts, &bytes),
        )
        .header(stroma_capabilities::sign::CALL_ID_HEADER, &call_id)
        .header(stroma_capabilities::sign::IDEMPOTENCY_HEADER, &call_id)
        .body(bytes)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    let json: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status.is_success() {
        Ok(json)
    } else {
        Err(format!(
            "{} answered {}: {}",
            s.manifest.name,
            status.as_u16(),
            json.get("error")
                .and_then(Value::as_str)
                .map_or_else(|| text.chars().take(200).collect(), str::to_owned)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> TransferKey {
        TransferKey::from_seed_hex(&"11".repeat(32)).unwrap()
    }

    #[test]
    fn canonical_sorts_keys_at_every_level() {
        let v = json!({ "b": 1, "a": { "d": [ { "z": 1, "y": "x" } ], "c": null } });
        assert_eq!(
            canonical(&v),
            r#"{"a":{"c":null,"d":[{"y":"x","z":1}]},"b":1}"#
        );
    }

    #[test]
    fn a_signed_document_verifies_and_a_changed_one_does_not() {
        let k = key();
        let mut doc = json!({ "format": PACKAGE_FORMAT, "root": "abcd", "nodes": [1, 2] });
        k.sign(&mut doc);
        let trusted = vec![k.public_hex()];
        assert_eq!(verify(&doc, &trusted).unwrap(), k.public_hex());
        // The same document read back from its text.
        let text = serde_json::to_string_pretty(&doc).unwrap();
        let back: Value = serde_json::from_str(&text).unwrap();
        assert!(verify(&back, &trusted).is_ok());
        let mut changed = back.clone();
        changed["root"] = json!("abce");
        let e = verify(&changed, &trusted).unwrap_err();
        assert!(e.contains("bad signature"), "{e}");
        let mut unsigned = back;
        unsigned.as_object_mut().unwrap().remove("signature");
        assert_eq!(verify(&unsigned, &trusted).unwrap_err(), "not signed");
    }

    #[test]
    fn a_key_not_trusted_is_refused() {
        let k = key();
        let mut doc = json!({ "a": 1 });
        k.sign(&mut doc);
        let (_, other) = TransferKey::generate().unwrap();
        let e = verify(&doc, &[other.public_hex()]).unwrap_err();
        assert!(e.contains("not trusted"), "{e}");
        // Another key's signature under the trusted key's name.
        let mut forged = doc.clone();
        let mut by_other = json!({ "a": 1 });
        other.sign(&mut by_other);
        forged["signature"]["value"] = by_other["signature"]["value"].clone();
        assert!(verify(&forged, &[k.public_hex()]).is_err());
    }

    #[test]
    fn keys_are_64_hex_characters() {
        assert!(TransferKey::from_seed_hex("abcd").is_err());
        assert!(TransferKey::from_seed_hex(&"zz".repeat(32)).is_err());
        let (seed, k) = TransferKey::generate().unwrap();
        assert_eq!(seed.len(), 64);
        assert_eq!(k.public_hex().len(), 64);
        assert_eq!(
            TransferKey::from_seed_hex(&seed).unwrap().public_hex(),
            k.public_hex()
        );
    }

    #[test]
    fn a_package_round_trips_and_never_carries_an_account_value() {
        let pkg = Package {
            format: PACKAGE_FORMAT.into(),
            id: "p1".into(),
            created_at_ms: 1,
            source: Source {
                server_name: "one.example".into(),
                stroma: "@stroma:one.example".into(),
            },
            root: "abcd".into(),
            by: "@alice:one.example".into(),
            frozen: true,
            import: ImportFile {
                format: stroma_graph::import::IMPORT_FORMAT.into(),
                source: None,
                nodes: Vec::new(),
                accounts: Vec::new(),
                command_rooms: Vec::new(),
            },
            history: vec![json!({ "action": "space.create" })],
            capability_data: Vec::new(),
            secrets: vec![SecretRef {
                capability: "mail".into(),
                instance: "default".into(),
                space: "abcd".into(),
                fields: vec!["smtp_url".into()],
                mode: "redeposit".into(),
            }],
            signature: None,
        };
        let k = key();
        let mut doc = serde_json::to_value(&pkg).unwrap();
        k.sign(&mut doc);
        assert!(verify(&doc, &[k.public_hex()]).is_ok());
        let back: Package = serde_json::from_value(doc.clone()).unwrap();
        assert_eq!(back.secrets, pkg.secrets);
        assert!(back.signature.is_some());
        assert!(doc["import"]["accounts"].as_array().unwrap().is_empty());
    }
}
