// SPDX-License-Identifier: AGPL-3.0-or-later
//! `stroma import` (oz-stroma-01): an existing graph brought into Stroma at
//! once, without creating a room again nor losing an identifier. See
//! `docs/migration.md`.
//!
//! A dry run by default: the whole import is played in transactions rolled
//! back, and a report says what would be written. With `apply`, one
//! transaction per root of the file (the nodes linked by parents in the
//! file), then one for the people (their accounts, their command rooms):
//! nodes, edges, aliases and their changes (`stroma_graph::import`), roles and
//! visibility (with their log, read by the OpenFGA tuples writer and the room
//! membership worker), capabilities (with `node.capability_changed`), sealed
//! accounts, command rooms (D68), and one journal entry `graph.import` by the
//! operator for each transaction that wrote something. Replaying a file
//! writes nothing (every row compared first) and journals nothing.
//!
//! The origin of a room is the room's: Stroma's account sent its
//! `m.room.create` → `created` (Stroma has the creator's power: levels, join
//! rules and links are rewritten by the projection, D43), else `adopted`.
//! Never `space.adopt`: in an existing organisation nobody may have the level
//! it needs (D43, oz-stroma-00). The accounts' values are sealed with the
//! daemon's key and never journaled nor printed.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::{Value, json};
use stroma_authz::model::OWNER;
use stroma_authz::{Model, Visibility, Write, WriteCtx as AuthzWriteCtx};
use stroma_capabilities::{AccountKind, Registry, SealedAccount, Sealer, SecretScope};
use stroma_graph::import::{
    CheckCtx, CheckedFile, IMPORT_ACTION, IMPORT_FORMAT, ImportFile, Match, Planned, Problem,
    WriteCtx, Written, check, plan, problem, write_nodes,
};
use stroma_graph::ports::store::{CallStatus, GraphTx, JournalEntry, StoreError, resolve_text};
use stroma_graph::{
    Actor, CHANGE_FORMAT_VERSION, Change, ChangeEvent, KindSet, NodeKey, RoomId, RoomOrigin, UserId,
};
use stroma_matrix::MatrixApi;
use stroma_matrix::adopt::{RoomFacts, room_facts};
use stroma_store::{PgStore, PgTx};

/// Meta key of the one-time import of v0 power levels (stroma-authz): set
/// by an import so that it never turns everyone in an imported room into a
/// member at the daemon's next start.
const META_V0_IMPORT: &str = stroma_authz::import::META_IMPORT;

/// What the import is given besides the file.
pub struct Importer<'a> {
    pub store: &'a PgStore,
    pub matrix: &'a dyn MatrixApi,
    pub kinds: KindSet,
    pub model: &'a Model,
    pub registry: &'a Registry,
    pub sealer: Option<&'a Sealer>,
    /// Who the import is journaled as (the operator).
    pub actor: Actor,
}

impl std::fmt::Debug for Importer<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Importer")
            .field("kinds", &self.kinds.name)
            .field("model", &self.model.name)
            .field("actor", &self.actor.user)
            .finish_non_exhaustive()
    }
}

/// The report (printed as JSON by `stroma import`).
#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub format: String,
    /// `dry-run` or `apply`.
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Nothing is written when there is any.
    pub problems: Vec<Problem>,
    pub groups: Vec<GroupReport>,
    pub people: PeopleReport,
    /// Rows written (0 in a dry run, 0 when a file is replayed).
    pub written: usize,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.problems.is_empty()
            && self.groups.iter().all(|g| g.error.is_none())
            && self.people.error.is_none()
    }
}

/// One transaction: a root of the file and the nodes below it in the file.
#[derive(Debug, Clone, Default, Serialize)]
pub struct GroupReport {
    /// The `id`s of the file's top nodes of the group.
    pub roots: Vec<String>,
    pub nodes: Vec<NodeReport>,
    pub writes: Writes,
    /// The journal entry (`action_calls.call_id`), when something was written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct NodeReport {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// `new` or `existing`.
    pub state: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub differs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    /// `created`, `adopted`, or `unknown: …` in a dry run when Stroma is not in the room yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

/// What was (or would be) written.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Writes {
    pub nodes: usize,
    pub edges: usize,
    pub aliases: usize,
    pub rooms_created: usize,
    pub rooms_adopted: usize,
    pub roles: usize,
    pub visibility: usize,
    pub capabilities: usize,
    pub accounts: usize,
    pub command_rooms: usize,
}

impl Writes {
    fn total(&self) -> usize {
        self.nodes
            + self.edges
            + self.aliases
            + self.roles
            + self.visibility
            + self.capabilities
            + self.accounts
            + self.command_rooms
    }

    fn add(&mut self, w: &Written) {
        self.nodes += w.nodes;
        self.edges += w.edges;
        self.aliases += w.aliases;
        self.rooms_created += w.rooms_created;
        self.rooms_adopted += w.rooms_adopted;
    }
}

/// People's accounts and command rooms (no root: a transaction of their own).
#[derive(Debug, Clone, Default, Serialize)]
pub struct PeopleReport {
    pub writes: Writes,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn db(e: sqlx::Error) -> StoreError {
    if let Some(d) = e.as_database_error()
        && matches!(d.code().as_deref(), Some("40P01" | "40001"))
    {
        return StoreError::Retry(d.message().to_owned());
    }
    StoreError::Backend(e.to_string())
}

impl Importer<'_> {
    /// The model's roles and the loaded capabilities, for [`check`].
    pub fn check_ctx(&self) -> CheckCtx {
        CheckCtx {
            roles: self.model.roles.keys().cloned().collect(),
            owner_role: OWNER.to_owned(),
            capabilities: self
                .registry
                .services()
                .map(|s| {
                    let m = &s.manifest;
                    let declared = if m.account == AccountKind::User && m.secrets.is_empty() {
                        None
                    } else {
                        Some(m.secrets.keys().cloned().collect::<BTreeSet<String>>())
                    };
                    (m.name.clone(), declared)
                })
                .collect(),
        }
    }

    /// Checks, plans and (with `apply`) writes the file. Never fails: what
    /// went wrong is in the report.
    pub async fn run(&self, file: &ImportFile, apply: bool) -> Report {
        let mut report = Report {
            format: IMPORT_FORMAT.to_owned(),
            mode: if apply { "apply" } else { "dry-run" }.to_owned(),
            source: file.source.clone(),
            ..Report::default()
        };
        let checked = match check(file, &self.kinds, &self.check_ctx()) {
            Ok(c) => c,
            Err(p) => {
                report.problems = p;
                return report;
            }
        };
        let planned = match self.plan_now(&checked).await {
            Ok(p) => p,
            Err(p) => {
                report.problems = p;
                return report;
            }
        };
        let mut problems = Vec::new();
        let rooms = self.rooms(&checked, &planned, apply, &mut problems).await;
        self.check_people(file, &checked, apply, &mut problems)
            .await;
        if !problems.is_empty() {
            report.problems = problems;
            return report;
        }
        for group in &checked.groups {
            let g = self.group(file, &checked, group, &rooms, apply).await;
            if g.call_id.is_some() {
                report.written += g.writes.total();
            }
            report.groups.push(g);
        }
        report.people = self.people(file, &checked, apply).await;
        if report.people.call_id.is_some() {
            report.written += report.people.writes.total();
        }
        report
    }

    async fn plan_now(&self, file: &CheckedFile) -> Result<Vec<Planned>, Vec<Problem>> {
        let store_problem = |e: StoreError| vec![problem("store", "store", e.to_string())];
        let mut tx = self.store.begin_pg().await.map_err(store_problem)?;
        let out = plan(&mut tx, file, &self.kinds).await;
        let _ = tx.rollback_pg().await;
        out
    }

    /// Who created each room of a new node, read from Matrix (as Stroma's
    /// account; with `apply`, Stroma joins the rooms it cannot read yet).
    async fn rooms(
        &self,
        file: &CheckedFile,
        planned: &[Planned],
        apply: bool,
        problems: &mut Vec<Problem>,
    ) -> BTreeMap<RoomId, Result<RoomOrigin, String>> {
        let mut out = BTreeMap::new();
        for p in planned {
            let Some(c) = file.node(p.index) else {
                continue;
            };
            let Some(room) = &c.room else {
                continue;
            };
            if !matches!(p.state, Match::New) {
                continue;
            }
            match self.facts(room, apply).await {
                Ok(f) => {
                    if let Some(want) = c.origin
                        && want != f.origin
                    {
                        problems.push(problem(
                            c.at(),
                            "origin",
                            format!(
                                "{room} was created by {}: it imports as {}, the file says {}",
                                f.creator,
                                f.origin.as_str(),
                                want.as_str()
                            ),
                        ));
                    }
                    out.insert(room.clone(), Ok(f.origin));
                }
                Err(e) if apply => problems.push(problem(c.at(), "room", e)),
                Err(e) => {
                    out.insert(room.clone(), Err(e));
                }
            }
        }
        out
    }

    async fn facts(&self, room: &RoomId, apply: bool) -> Result<RoomFacts, String> {
        match room_facts(self.matrix, room, false).await {
            Ok(f) => Ok(f),
            Err(e) if apply => room_facts(self.matrix, room, true)
                .await
                .map_err(|j| format!("{e}; {j}")),
            Err(e) => Err(e),
        }
    }

    /// Command rooms Stroma must be in (and that no one else has), accounts
    /// of spaces already in Stroma.
    async fn check_people(
        &self,
        file: &ImportFile,
        checked: &CheckedFile,
        apply: bool,
        problems: &mut Vec<Problem>,
    ) {
        for (i, c) in file.command_rooms.iter().enumerate() {
            let at = format!("command_rooms[{i}]");
            let Ok(room) = RoomId::parse(&c.room) else {
                continue;
            };
            let owner: Result<Option<String>, sqlx::Error> =
                sqlx::query_scalar("SELECT user_id FROM command_rooms WHERE room_id = $1")
                    .bind(room.as_str())
                    .fetch_optional(self.store.pool())
                    .await;
            match owner {
                Ok(Some(u)) if u != c.user => problems.push(problem(
                    &at,
                    "conflict",
                    format!("{room} is already the command room of {u}"),
                )),
                Ok(_) => {}
                Err(e) => problems.push(problem(&at, "store", e.to_string())),
            }
            if let Err(e) = self.facts(&room, apply).await
                && apply
            {
                problems.push(problem(&at, "room", e));
            }
        }
        for (i, a) in file.accounts.iter().enumerate() {
            let Some(space) = &a.space else {
                continue;
            };
            if checked.by_id(space).is_some() {
                continue;
            }
            let found = async {
                let mut tx = self.store.begin_pg().await?;
                let r = resolve_text(&mut tx, space).await;
                let _ = tx.rollback_pg().await;
                r
            }
            .await;
            match found {
                Ok(Some(_)) => {}
                Ok(None) => problems.push(problem(
                    format!("accounts[{i}]"),
                    "unknown_parent",
                    format!("space {space}: no such node"),
                )),
                Err(e) => problems.push(problem(format!("accounts[{i}]"), "store", e.to_string())),
            }
        }
        if !file.accounts.is_empty() && self.sealer.is_none() {
            problems.push(problem(
                "accounts",
                "no_key",
                "no secrets key configured ([capabilities] secrets_key_file): accounts cannot be sealed",
            ));
        }
    }

    /// One root of the file, in its own transaction (retried on a
    /// serialization failure).
    async fn group(
        &self,
        raw: &ImportFile,
        file: &CheckedFile,
        group: &[usize],
        rooms: &BTreeMap<RoomId, Result<RoomOrigin, String>>,
        apply: bool,
    ) -> GroupReport {
        let roots = group
            .iter()
            .filter_map(|i| file.node(*i))
            .filter(|c| c.parents.iter().all(Result::is_err))
            .map(|c| c.id.as_str().to_owned())
            .collect();
        let mut last = None;
        for _ in 0..3 {
            match self.group_once(raw, file, group, rooms, apply).await {
                Ok(mut r) => {
                    r.roots = roots;
                    return r;
                }
                Err(StoreError::Retry(e)) => last = Some(e),
                Err(e) => {
                    last = Some(e.to_string());
                    break;
                }
            }
        }
        GroupReport {
            roots,
            error: last,
            ..GroupReport::default()
        }
    }

    async fn group_once(
        &self,
        raw: &ImportFile,
        file: &CheckedFile,
        group: &[usize],
        rooms: &BTreeMap<RoomId, Result<RoomOrigin, String>>,
        apply: bool,
    ) -> Result<GroupReport, StoreError> {
        let mut tx = self.store.begin_pg().await?;
        match self.group_in(&mut tx, raw, file, group, rooms, apply).await {
            Ok(rep) => {
                if apply && rep.call_id.is_some() {
                    tx.commit_pg().await?;
                } else {
                    tx.rollback_pg().await?;
                }
                Ok(rep)
            }
            Err(e) => {
                let _ = tx.rollback_pg().await;
                Err(e)
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn group_in(
        &self,
        tx: &mut PgTx,
        raw: &ImportFile,
        file: &CheckedFile,
        group: &[usize],
        rooms: &BTreeMap<RoomId, Result<RoomOrigin, String>>,
        apply: bool,
    ) -> Result<GroupReport, StoreError> {
        // Planned again under this transaction (another writer may have run).
        let planned = plan(tx, file, &self.kinds).await.map_err(|p| {
            StoreError::Conflict(
                p.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; "),
            )
        })?;
        let by_index: BTreeMap<usize, Planned> =
            planned.into_iter().map(|p| (p.index, p)).collect();
        let call_id = uuid::Uuid::now_v7().to_string();
        let now = now_ms();
        // A room Stroma cannot read yet (a dry run) is counted as adopted.
        let origins: BTreeMap<RoomId, RoomOrigin> = rooms
            .iter()
            .map(|(r, o)| (r.clone(), *o.as_ref().unwrap_or(&RoomOrigin::Adopted)))
            .collect();
        let mut keys = stroma_actions::RandomKeys;
        let mut ctx = WriteCtx {
            actor: &self.actor,
            call_id: &call_id,
            now_ms: now,
            kinds: &self.kinds,
            keys: &mut keys,
            origins: &origins,
        };
        let written = write_nodes(tx, file, group, &by_index, &mut ctx).await?;
        let mut writes = Writes::default();
        writes.add(&written);
        let mut nodes = Vec::new();
        for i in group {
            let (Some(c), Some(p), Some(key)) =
                (file.node(*i), by_index.get(i), written.keys.get(i))
            else {
                continue;
            };
            // Roles and visibility (stroma-authz: row, log, invariants).
            let actx = AuthzWriteCtx {
                by: Some(self.actor.user.clone()),
                call_id: Some(call_id.clone()),
                journal: None,
                only_if_none: false,
                ..Default::default()
            };
            for (user, role) in &c.roles {
                let w = Write::Grant {
                    node: key.clone(),
                    user: user.clone(),
                    role: role.clone(),
                };
                if authz(stroma_authz::store::pg::write_in(tx, &w, &actx, key).await)?.is_some() {
                    writes.roles += 1;
                }
            }
            if let Some(v) = c.visibility.as_deref().and_then(Visibility::parse) {
                let w = Write::SetVisibility {
                    node: key.clone(),
                    visibility: v,
                };
                if authz(stroma_authz::store::pg::write_in(tx, &w, &actx, key).await)?.is_some() {
                    writes.visibility += 1;
                }
            }
            for cap in &c.capabilities {
                if self.install(tx, key, cap, &call_id, now).await? {
                    writes.capabilities += 1;
                }
            }
            // Accounts of this node's space.
            for a in raw
                .accounts
                .iter()
                .filter(|a| a.space.as_deref() == Some(c.id.as_str()))
            {
                let scope = SecretScope::Space(key.clone());
                if self
                    .account(
                        tx,
                        scope,
                        &a.capability,
                        &a.instance,
                        &a.fields,
                        &call_id,
                        now,
                    )
                    .await?
                {
                    writes.accounts += 1;
                }
            }
            let (state, differs) = match &p.state {
                Match::New => ("new", Vec::new()),
                Match::Existing { differs, .. } => ("existing", differs.clone()),
            };
            let origin = c.room.as_ref().map(|r| match rooms.get(r) {
                Some(Ok(o)) => o.as_str().to_owned(),
                Some(Err(e)) => format!("unknown: {e}"),
                None => "existing".to_owned(),
            });
            nodes.push(NodeReport {
                id: c.id.as_str().to_owned(),
                key: Some(key.to_string()),
                state: state.to_owned(),
                differs,
                room: c.room.as_ref().map(ToString::to_string),
                origin,
            });
        }
        let mut rep = GroupReport {
            nodes,
            writes,
            ..GroupReport::default()
        };
        if rep.writes.total() > 0 {
            let ids: Vec<&str> = group
                .iter()
                .filter_map(|i| file.node(*i))
                .map(|c| c.id.as_str())
                .collect();
            self.journal(
                tx,
                &call_id,
                now,
                json!({ "source": raw.source, "nodes": ids }),
                &rep.writes,
            )
            .await?;
            if apply {
                rep.call_id = Some(call_id);
            } else {
                // A dry run says what would be written, and is rolled back.
                rep.call_id = None;
            }
        }
        Ok(rep)
    }

    /// The people's part: their own accounts, their command rooms (D68), and
    /// the mark that keeps the v0 import of power levels from running.
    async fn people(&self, raw: &ImportFile, file: &CheckedFile, apply: bool) -> PeopleReport {
        let mut last = None;
        for _ in 0..3 {
            let res = async {
                let mut tx = self.store.begin_pg().await?;
                match self.people_in(&mut tx, raw, file).await {
                    Ok((writes, call_id)) => {
                        if apply && writes.total() > 0 {
                            tx.commit_pg().await?;
                            Ok(PeopleReport {
                                writes,
                                call_id: Some(call_id),
                                error: None,
                            })
                        } else {
                            tx.rollback_pg().await?;
                            Ok(PeopleReport {
                                writes,
                                call_id: None,
                                error: None,
                            })
                        }
                    }
                    Err(e) => {
                        let _ = tx.rollback_pg().await;
                        Err(e)
                    }
                }
            }
            .await;
            match res {
                Ok(r) => return r,
                Err(StoreError::Retry(e)) => last = Some(e),
                Err(e) => {
                    last = Some(e.to_string());
                    break;
                }
            }
        }
        PeopleReport {
            error: last,
            ..PeopleReport::default()
        }
    }

    async fn people_in(
        &self,
        tx: &mut PgTx,
        raw: &ImportFile,
        file: &CheckedFile,
    ) -> Result<(Writes, String), StoreError> {
        let call_id = uuid::Uuid::now_v7().to_string();
        let now = now_ms();
        let mut writes = Writes::default();
        for a in &raw.accounts {
            let scope = match (&a.space, &a.user) {
                (Some(s), _) if file.by_id(s).is_some() => continue,
                (Some(s), _) => {
                    let Some(r) = resolve_text(tx, s).await? else {
                        return Err(StoreError::NotFound(format!("space {s}")));
                    };
                    tx.lock_for(std::slice::from_ref(&r.key)).await?;
                    SecretScope::Space(r.key)
                }
                (None, Some(u)) => SecretScope::User(
                    UserId::parse(u).map_err(|e| StoreError::Backend(e.to_string()))?,
                ),
                (None, None) => continue,
            };
            if self
                .account(
                    tx,
                    scope,
                    &a.capability,
                    &a.instance,
                    &a.fields,
                    &call_id,
                    now,
                )
                .await?
            {
                writes.accounts += 1;
            }
        }
        for c in &raw.command_rooms {
            let done = sqlx::query(
                "INSERT INTO command_rooms (room_id, user_id) VALUES ($1, $2) ON CONFLICT (room_id) DO NOTHING",
            )
            .bind(&c.room)
            .bind(&c.user)
            .execute(&mut *tx.conn())
            .await
            .map_err(db)?;
            writes.command_rooms += usize::try_from(done.rows_affected()).unwrap_or(0);
        }
        if !raw.nodes.is_empty() {
            // Not counted: a mark, not data of the file.
            sqlx::query(
                "INSERT INTO authz_meta (key, value) VALUES ($1, $2) ON CONFLICT (key) DO NOTHING",
            )
            .bind(META_V0_IMPORT)
            .bind(json!({ "skipped": "graph.import", "at_ms": now }))
            .execute(&mut *tx.conn())
            .await
            .map_err(db)?;
        }
        if writes.total() > 0 {
            self.journal(
                tx,
                &call_id,
                now,
                json!({ "source": raw.source, "people": true }),
                &writes,
            )
            .await?;
        }
        Ok((writes, call_id))
    }

    /// A capability enabled (or disabled) on a node: written when it differs,
    /// with its change (the rooms of the subtree get or lose its widget).
    async fn install(
        &self,
        tx: &mut PgTx,
        node: &NodeKey,
        cap: &stroma_graph::import::ImportCapability,
        call_id: &str,
        now: i64,
    ) -> Result<bool, StoreError> {
        let have: Option<(bool, Value)> = sqlx::query_as(
            "SELECT enabled, settings FROM capability_installs WHERE node = $1 AND capability = $2 AND instance = $3",
        )
        .bind(node.as_str())
        .bind(&cap.capability)
        .bind(&cap.instance)
        .fetch_optional(&mut *tx.conn())
        .await
        .map_err(db)?;
        if have.as_ref() == Some(&(cap.enabled, cap.settings.clone())) {
            return Ok(false);
        }
        sqlx::query(
            "INSERT INTO capability_installs (node, capability, instance, enabled, settings, by_user, call_id,
               updated_at_ms) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (node, capability, instance) DO UPDATE SET enabled = EXCLUDED.enabled,
               settings = EXCLUDED.settings, by_user = EXCLUDED.by_user, call_id = EXCLUDED.call_id,
               updated_at_ms = EXCLUDED.updated_at_ms",
        )
        .bind(node.as_str())
        .bind(&cap.capability)
        .bind(&cap.instance)
        .bind(cap.enabled)
        .bind(&cap.settings)
        .bind(self.actor.user.as_str())
        .bind(call_id)
        .bind(now)
        .execute(&mut *tx.conn())
        .await
        .map_err(db)?;
        tx.append_change(&Change {
            v: CHANGE_FORMAT_VERSION,
            at_ms: now,
            call_id: Some(call_id.to_owned()),
            actor: Some(self.actor.clone()),
            imported: true,
            event: ChangeEvent::CapabilityChanged {
                key: node.clone(),
                capability: cap.capability.clone(),
                instance: cap.instance.clone(),
                enabled: cap.enabled,
            },
        })
        .await?;
        Ok(true)
    }

    /// An account sealed with the daemon's key; nothing written when the
    /// sealed values are already these.
    #[allow(clippy::too_many_arguments)]
    async fn account(
        &self,
        tx: &mut PgTx,
        scope: SecretScope,
        capability: &str,
        instance: &str,
        fields: &BTreeMap<String, String>,
        call_id: &str,
        now: i64,
    ) -> Result<bool, StoreError> {
        let sealer = self.sealer.ok_or_else(|| {
            StoreError::Backend(
                "no secrets key configured ([capabilities] secrets_key_file)".into(),
            )
        })?;
        let aad = SealedAccount::aad(&scope, capability, instance);
        let plain = serde_json::to_vec(fields).map_err(|e| StoreError::Backend(e.to_string()))?;
        let have: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT sealed FROM capability_secrets WHERE scope = $1 AND owner = $2 AND capability = $3 AND instance = $4",
        )
        .bind(scope.kind())
        .bind(scope.owner())
        .bind(capability)
        .bind(instance)
        .fetch_optional(&mut *tx.conn())
        .await
        .map_err(db)?;
        if let Some(h) = have
            && sealer.open(&aad, &h).ok().as_deref() == Some(plain.as_slice())
        {
            return Ok(false);
        }
        let sealed = sealer
            .seal(&aad, &plain)
            .map_err(|e| StoreError::Backend(e.to_string()))?;
        let names: Vec<String> = fields.keys().cloned().collect();
        sqlx::query(
            "INSERT INTO capability_secrets (scope, owner, capability, instance, sealed, fields, by_user,
               call_id, updated_at_ms) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (scope, owner, capability, instance) DO UPDATE SET sealed = EXCLUDED.sealed,
               fields = EXCLUDED.fields, by_user = EXCLUDED.by_user, call_id = EXCLUDED.call_id,
               updated_at_ms = EXCLUDED.updated_at_ms",
        )
        .bind(scope.kind())
        .bind(scope.owner())
        .bind(capability)
        .bind(instance)
        .bind(&sealed)
        .bind(&names)
        .bind(self.actor.user.as_str())
        .bind(call_id)
        .bind(now)
        .execute(&mut *tx.conn())
        .await
        .map_err(db)?;
        Ok(true)
    }

    /// The journal entry of one transaction of the import (never a value of
    /// an account: only counts and identifiers).
    async fn journal(
        &self,
        tx: &mut PgTx,
        call_id: &str,
        now: i64,
        input: Value,
        writes: &Writes,
    ) -> Result<(), StoreError> {
        tx.journal(&JournalEntry {
            call_id: call_id.to_owned(),
            action: IMPORT_ACTION.to_owned(),
            actor: self.actor.clone(),
            input,
            status: CallStatus::Done,
            reason: None,
            output: Some(serde_json::to_value(writes).unwrap_or(Value::Null)),
            at_ms: now,
            parent_call: None,
        })
        .await
    }
}

fn authz<T>(r: Result<T, stroma_authz::AuthzError>) -> Result<T, StoreError> {
    r.map_err(|e| match e {
        stroma_authz::AuthzError::Store(s) => s,
        other => StoreError::Conflict(other.to_string()),
    })
}
