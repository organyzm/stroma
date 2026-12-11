// SPDX-License-Identifier: AGPL-3.0-or-later
//! Import of an existing graph (oz-stroma-01): a developer who already has
//! rooms and an organisation brings them into Stroma at once, without
//! creating a room again nor losing an identifier.
//!
//! The format (`stroma.import.v1`, `schemas/import.v1.json`) lists nodes
//! (fixed or drawn key, slug, name, kind, ordered parents, archive flag,
//! room, aliases, roles, visibility, capabilities), accounts of capabilities
//! and command rooms. This module holds the part of the graph:
//!
//! - [`check`]: what can be said from the file alone (identifiers, kinds and
//!   their placement, cycles, an owner on every root…), nothing written;
//! - [`plan`]: each node matched against the store (by key, alias or room:
//!   replaying a file matches what it wrote the first time), the parents
//!   already in Stroma resolved and checked;
//! - [`write_nodes`]: the new nodes of one group (one root of the file) in a
//!   transaction: nodes, edges (the ancestors table follows), aliases and
//!   their changes in the outbox (`node.created`, `node.room_attached`).
//!
//! Roles, visibility, capabilities, accounts and command rooms are written
//! by the daemon in the same transaction (`stroma-daemon/src/import.rs`): they
//! live in the tables of other crates. The node's `id` in the file is its
//! former identifier: it is recorded as an alias (D46).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::actions::KeyGen;
use crate::actor::{Actor, UserId};
use crate::ancestors::has_cycle;
use crate::change::{CHANGE_FORMAT_VERSION, Change, ChangeEvent};
use crate::ids::{Alias, NodeKey, Slug, check_ref_text};
use crate::kinds::{HydratePolicy, KindSet};
use crate::node::{Hydration, KindName, Node, RoomId, RoomOrigin, validate_name};
use crate::ports::store::{GraphTx, StoreError, resolve_text};
use crate::rules::kinds as kind_rules;

/// The format this module reads.
pub const IMPORT_FORMAT: &str = "stroma.import.v1";
/// The name an import is journaled under (`action_calls.action`).
pub const IMPORT_ACTION: &str = "graph.import";
/// Visibilities a node may be given.
pub const VISIBILITIES: [&str; 3] = ["private", "internal", "public"];
/// Default instance of a capability.
pub const DEFAULT_INSTANCE: &str = "default";

/// An import file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportFile {
    /// [`IMPORT_FORMAT`].
    pub format: String,
    /// Free text naming where the graph comes from (journaled).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default)]
    pub nodes: Vec<ImportNode>,
    #[serde(default)]
    pub accounts: Vec<ImportAccount>,
    #[serde(default)]
    pub command_rooms: Vec<ImportCommandRoom>,
}

/// A node of the file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportNode {
    /// The node's identifier in the file and in the system it comes from:
    /// other nodes name it in `parents`; recorded as an alias.
    pub id: String,
    /// A fixed key; drawn when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Derived from the name when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    pub name: String,
    pub kind: String,
    /// Ordered (the first is the carrier): `id`s of the file, or references
    /// to nodes already in Stroma (key, `slug~key` or alias).
    #[serde(default)]
    pub parents: Vec<String>,
    #[serde(default)]
    pub archived: bool,
    /// The node's existing room (kept: same ID, members, history).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    /// What the file expects of the room (checked against the room itself):
    /// `created` when Stroma's account created it, `adopted` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<RoomOrigin>,
    /// The node's room on the server it comes from (a transfer,
    /// `stroma.package.v1`): no room is kept, a new one is created here and
    /// its `m.room.create` names that one as its predecessor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predecessor: Option<String>,
    /// More former identifiers.
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<String>,
    /// Matrix user ID → role of the model.
    #[serde(default)]
    pub roles: BTreeMap<String, String>,
    #[serde(default)]
    pub capabilities: Vec<ImportCapability>,
}

/// A capability enabled (or disabled) on a node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportCapability {
    pub capability: String,
    #[serde(default = "default_instance")]
    pub instance: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default = "empty_object")]
    pub settings: Value,
}

fn default_instance() -> String {
    DEFAULT_INSTANCE.to_owned()
}

fn yes() -> bool {
    true
}

fn empty_object() -> Value {
    Value::Object(serde_json::Map::new())
}

/// An account of a capability: a space's (`space`: an `id` of the file or a
/// node of Stroma) or a person's (`user`). Its fields are sealed at import
/// and never journaled nor printed.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportAccount {
    pub capability: String,
    #[serde(default = "default_instance")]
    pub instance: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    pub fields: BTreeMap<String, String>,
}

impl fmt::Debug for ImportAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImportAccount")
            .field("capability", &self.capability)
            .field("instance", &self.instance)
            .field("space", &self.space)
            .field("user", &self.user)
            .field("fields", &self.fields.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// A room where a person talks to Stroma (D68: Organyzm's account rooms).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportCommandRoom {
    pub room: String,
    pub user: String,
}

/// Something wrong with the file: nothing is written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// Where: `nodes[3] web`, `accounts[0]`, `command_rooms[1]`…
    pub at: String,
    /// Stable code: `invalid`, `duplicate`, `unknown_parent`, `cycle`,
    /// `kind_not_allowed`, `no_owner`, `conflict`…
    pub code: String,
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {} ({})", self.at, self.message, self.code)
    }
}

pub fn problem(at: impl Into<String>, code: &str, message: impl Into<String>) -> Problem {
    Problem {
        at: at.into(),
        code: code.to_owned(),
        message: message.into(),
    }
}

/// What the file is checked against besides the kinds: the model's roles
/// and the loaded capabilities.
#[derive(Debug, Clone, Default)]
pub struct CheckCtx {
    pub roles: BTreeSet<String>,
    /// The role that must hold every root (`owner`).
    pub owner_role: String,
    /// Loaded capabilities → the account fields they declare (`None`: any,
    /// an account connected by OAuth).
    pub capabilities: BTreeMap<String, Option<BTreeSet<String>>>,
}

/// A node of the file, checked and typed.
#[derive(Debug, Clone, PartialEq)]
pub struct Checked {
    pub index: usize,
    pub id: Alias,
    pub key: Option<NodeKey>,
    pub slug: Slug,
    pub name: String,
    pub kind: KindName,
    /// Parents in order: in the file (`Ok(index)`) or in Stroma (`Err(text)`).
    pub parents: Vec<Result<usize, String>>,
    pub archived: bool,
    pub room: Option<RoomId>,
    pub origin: Option<RoomOrigin>,
    /// The room it had on the server it comes from (a transfer).
    pub predecessor: Option<RoomId>,
    /// `id` first, then `aliases`.
    pub aliases: Vec<Alias>,
    pub visibility: Option<String>,
    pub roles: BTreeMap<UserId, String>,
    pub capabilities: Vec<ImportCapability>,
}

impl Checked {
    /// `nodes[i] id`, for messages.
    pub fn at(&self) -> String {
        format!("nodes[{}] {}", self.index, self.id)
    }
}

/// The file, checked: its nodes and the groups written together.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckedFile {
    pub nodes: Vec<Checked>,
    /// Groups of node indexes linked by parents in the file, each written in
    /// one transaction ("one transaction per root"), parents first.
    pub groups: Vec<Vec<usize>>,
}

impl CheckedFile {
    pub fn node(&self, index: usize) -> Option<&Checked> {
        self.nodes.iter().find(|c| c.index == index)
    }

    /// The index of the node whose `id` is `id`.
    pub fn by_id(&self, id: &str) -> Option<usize> {
        self.nodes
            .iter()
            .find(|c| c.id.as_str() == id)
            .map(|c| c.index)
    }
}

/// Checks what can be checked from the file alone.
pub fn check(
    file: &ImportFile,
    kinds: &KindSet,
    ctx: &CheckCtx,
) -> Result<CheckedFile, Vec<Problem>> {
    let mut out = Vec::new();
    if file.format != IMPORT_FORMAT {
        out.push(problem(
            "format",
            "invalid",
            format!("expected {IMPORT_FORMAT:?}, got {:?}", file.format),
        ));
    }
    let mut by_id: BTreeMap<String, usize> = BTreeMap::new();
    for (i, n) in file.nodes.iter().enumerate() {
        if let Some(j) = by_id.insert(n.id.clone(), i) {
            out.push(problem(
                format!("nodes[{i}] {}", n.id),
                "duplicate",
                format!("the same id as nodes[{j}]"),
            ));
        }
    }
    let mut checked = Vec::new();
    let mut aliases_seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut keys_seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut rooms_seen: BTreeMap<String, usize> = BTreeMap::new();
    for (i, n) in file.nodes.iter().enumerate() {
        let at = format!("nodes[{i}] {}", n.id);
        let mut bad = |code: &str, msg: String| out.push(problem(at.clone(), code, msg));
        let id = Alias::parse(&n.id);
        if let Err(e) = &id {
            bad("invalid", format!("id: {e}"));
        }
        let mut aliases = Vec::new();
        if let Ok(a) = &id {
            aliases.push(a.clone());
        }
        for a in &n.aliases {
            match Alias::parse(a) {
                Ok(a) if aliases.contains(&a) => {}
                Ok(a) => aliases.push(a),
                Err(e) => bad("invalid", format!("alias: {e}")),
            }
        }
        for a in &aliases {
            if let Some(j) = aliases_seen.insert(a.as_str().to_owned(), i)
                && j != i
            {
                bad("duplicate", format!("alias {a} also names nodes[{j}]"));
            }
        }
        let key = match n.key.as_deref().map(NodeKey::parse) {
            None => None,
            Some(Ok(k)) => {
                if let Some(j) = keys_seen.insert(k.as_str().to_owned(), i) {
                    bad("duplicate", format!("key {k} also given to nodes[{j}]"));
                }
                Some(k)
            }
            Some(Err(e)) => {
                bad("invalid", format!("key: {e}"));
                None
            }
        };
        let name = match validate_name(&n.name) {
            Ok(s) => s,
            Err(e) => {
                bad("invalid", format!("name: {e}"));
                n.name.clone()
            }
        };
        let slug = match n.slug.as_deref().map(Slug::parse) {
            None => Slug::from_name(&name),
            Some(Ok(s)) => s,
            Some(Err(e)) => {
                bad("invalid", format!("slug: {e}"));
                Slug::from_name(&name)
            }
        };
        let kind = match KindName::parse(&n.kind) {
            Ok(k) if kinds.get(&k).is_some() => Some(k),
            Ok(k) => {
                bad("unknown_kind", format!("unknown kind {k}"));
                None
            }
            Err(e) => {
                bad("invalid", format!("kind: {e}"));
                None
            }
        };
        let mut parents = Vec::new();
        let mut seen_parents = BTreeSet::new();
        let mut parents_ok = true;
        for p in &n.parents {
            if !seen_parents.insert(p.clone()) {
                bad("duplicate", format!("parent {p} twice"));
                parents_ok = false;
                continue;
            }
            if p == &n.id {
                bad("cycle", "the node is its own parent".to_owned());
                parents_ok = false;
                continue;
            }
            match by_id.get(p) {
                Some(j) => parents.push(Ok(*j)),
                None => match check_ref_text(p) {
                    Ok(()) => parents.push(Err(p.clone())),
                    Err(_) => {
                        bad(
                            "unknown_parent",
                            format!("parent {p}: neither an id of the file nor a node reference"),
                        );
                        parents_ok = false;
                    }
                },
            }
        }
        let room = match n.room.as_deref().map(RoomId::parse) {
            None => None,
            Some(Ok(r)) => {
                if let Some(j) = rooms_seen.insert(r.as_str().to_owned(), i) {
                    bad("duplicate", format!("room {r} also given to nodes[{j}]"));
                }
                if let Some(k) = &kind
                    && let Err(e) = kind_rules::check_hydratable(kinds, k)
                {
                    bad(e.code(), e.to_string());
                }
                Some(r)
            }
            Some(Err(e)) => {
                bad("invalid", format!("room: {e}"));
                None
            }
        };
        if n.origin.is_some() && room.is_none() {
            bad("invalid", "origin without a room".to_owned());
        }
        let predecessor = match n.predecessor.as_deref().map(RoomId::parse) {
            None => None,
            Some(Ok(r)) => {
                if room.is_some() {
                    bad(
                        "invalid",
                        "a room and a predecessor: a transferred node gets a new room".to_owned(),
                    );
                }
                if let Some(k) = &kind
                    && let Err(e) = kind_rules::check_hydratable(kinds, k)
                {
                    bad(e.code(), e.to_string());
                }
                Some(r)
            }
            Some(Err(e)) => {
                bad("invalid", format!("predecessor: {e}"));
                None
            }
        };
        if let Some(v) = &n.visibility
            && !VISIBILITIES.contains(&v.as_str())
        {
            bad(
                "invalid",
                format!("visibility {v:?} (one of {})", VISIBILITIES.join(", ")),
            );
        }
        let mut roles = BTreeMap::new();
        for (u, r) in &n.roles {
            match UserId::parse(u) {
                Ok(user) => {
                    if !ctx.roles.contains(r) {
                        bad(
                            "unknown_role",
                            format!("{u}: role {r:?} is not in the model"),
                        );
                    }
                    roles.insert(user, r.clone());
                }
                Err(e) => bad("invalid", format!("roles: {e}")),
            }
        }
        if n.parents.is_empty() && !n.roles.values().any(|r| *r == ctx.owner_role) {
            bad(
                "no_owner",
                format!("a root needs an {} (every root keeps one)", ctx.owner_role),
            );
        }
        let mut caps_seen = BTreeSet::new();
        for c in &n.capabilities {
            if !ctx.capabilities.contains_key(&c.capability) {
                bad(
                    "unknown_capability",
                    format!("capability {} is not loaded", c.capability),
                );
            }
            if !valid_instance(&c.instance) {
                bad("invalid", format!("instance {:?}", c.instance));
            }
            if !c.settings.is_object() {
                bad(
                    "invalid",
                    format!("{}: settings must be an object", c.capability),
                );
            }
            if !caps_seen.insert((c.capability.clone(), c.instance.clone())) {
                bad(
                    "duplicate",
                    format!("capability {} ({}) twice", c.capability, c.instance),
                );
            }
        }
        if let (Ok(id), Some(kind), true) = (id, kind, parents_ok) {
            checked.push(Checked {
                index: i,
                id,
                key,
                slug,
                name,
                kind,
                parents,
                archived: n.archived,
                room,
                origin: n.origin,
                predecessor,
                aliases,
                visibility: n.visibility.clone(),
                roles,
                capabilities: n.capabilities.clone(),
            });
        }
    }
    // Placement at the top level and under the parents of the file (the
    // parents already in Stroma are checked by plan).
    let kind_of: BTreeMap<usize, &KindName> = checked.iter().map(|c| (c.index, &c.kind)).collect();
    for c in &checked {
        let in_file: Vec<&KindName> = c
            .parents
            .iter()
            .filter_map(|p| p.as_ref().ok().and_then(|j| kind_of.get(j).copied()))
            .collect();
        if (c.parents.is_empty() || !in_file.is_empty())
            && let Err(e) = kind_rules::check_placement(kinds, &c.kind, &in_file)
        {
            out.push(problem(c.at(), e.code(), e.to_string()));
        }
    }
    // Cycles among the nodes of the file.
    let fake = |i: usize| NodeKey::from_entropy(i as u64 + 1);
    let parents_map: BTreeMap<NodeKey, Vec<NodeKey>> = checked
        .iter()
        .map(|c| {
            (
                fake(c.index),
                c.parents
                    .iter()
                    .filter_map(|p| p.as_ref().ok().map(|j| fake(*j)))
                    .collect(),
            )
        })
        .collect();
    if has_cycle(&parents_map) {
        out.push(problem(
            "nodes",
            "cycle",
            "the parents of the file close a cycle",
        ));
    }
    check_accounts(file, ctx, &by_id, &mut out);
    let mut command_seen = BTreeSet::new();
    for (i, c) in file.command_rooms.iter().enumerate() {
        let at = format!("command_rooms[{i}]");
        match RoomId::parse(&c.room) {
            Ok(r) => {
                if rooms_seen.contains_key(r.as_str()) {
                    out.push(problem(
                        &at,
                        "conflict",
                        format!("{r} is the room of a node"),
                    ));
                }
                if !command_seen.insert(r.as_str().to_owned()) {
                    out.push(problem(&at, "duplicate", format!("{r} twice")));
                }
            }
            Err(e) => out.push(problem(&at, "invalid", format!("room: {e}"))),
        }
        if let Err(e) = UserId::parse(&c.user) {
            out.push(problem(&at, "invalid", format!("user: {e}")));
        }
    }
    if !out.is_empty() {
        return Err(out);
    }
    let groups = groups(&checked);
    Ok(CheckedFile {
        nodes: checked,
        groups,
    })
}

fn check_accounts(
    file: &ImportFile,
    ctx: &CheckCtx,
    by_id: &BTreeMap<String, usize>,
    out: &mut Vec<Problem>,
) {
    let mut seen = BTreeSet::new();
    for (i, a) in file.accounts.iter().enumerate() {
        let at = format!("accounts[{i}]");
        match (&a.space, &a.user) {
            (Some(s), None) => {
                if !by_id.contains_key(s) && check_ref_text(s).is_err() {
                    out.push(problem(&at, "unknown_parent", format!("space {s}")));
                }
            }
            (None, Some(u)) => {
                if let Err(e) = UserId::parse(u) {
                    out.push(problem(&at, "invalid", format!("user: {e}")));
                }
            }
            _ => out.push(problem(&at, "invalid", "give either space or user")),
        }
        let owner = a
            .space
            .clone()
            .or_else(|| a.user.clone())
            .unwrap_or_default();
        if !seen.insert((owner, a.capability.clone(), a.instance.clone())) {
            out.push(problem(&at, "duplicate", "the same account twice"));
        }
        match ctx.capabilities.get(&a.capability) {
            None => out.push(problem(
                &at,
                "unknown_capability",
                format!("capability {} is not loaded", a.capability),
            )),
            Some(declared) => {
                if a.fields.is_empty() {
                    out.push(problem(&at, "invalid", "the account has no field"));
                }
                if let Some(declared) = declared {
                    for f in a.fields.keys() {
                        if !declared.contains(f) {
                            out.push(problem(
                                &at,
                                "invalid",
                                format!("{} has no account field {f}", a.capability),
                            ));
                        }
                    }
                }
            }
        }
        if !valid_instance(&a.instance) {
            out.push(problem(
                &at,
                "invalid",
                format!("instance {:?}", a.instance),
            ));
        }
    }
}

fn valid_instance(s: &str) -> bool {
    let mut b = s.bytes();
    s.len() <= 40
        && b.next().is_some_and(|c| c.is_ascii_lowercase())
        && b.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
}

/// Nodes linked by parents in the file, each group parents first (by depth
/// in the file, then file order); groups in file order.
fn groups(nodes: &[Checked]) -> Vec<Vec<usize>> {
    let pos: BTreeMap<usize, usize> = nodes
        .iter()
        .enumerate()
        .map(|(p, c)| (c.index, p))
        .collect();
    let mut up: Vec<usize> = (0..nodes.len()).collect();
    fn find(up: &mut [usize], x: usize) -> usize {
        let mut r = x;
        while up[r] != r {
            r = up[r];
        }
        let mut y = x;
        while up[y] != r {
            let next = up[y];
            up[y] = r;
            y = next;
        }
        r
    }
    for (p, c) in nodes.iter().enumerate() {
        for parent in c.parents.iter().filter_map(|x| x.as_ref().ok()) {
            if let Some(q) = pos.get(parent) {
                let (a, b) = (find(&mut up, p), find(&mut up, *q));
                if a != b {
                    up[a] = b;
                }
            }
        }
    }
    let depth = depths(nodes, &pos);
    let mut by_root: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for p in 0..nodes.len() {
        let r = find(&mut up, p);
        by_root.entry(r).or_default().push(p);
    }
    let mut out: Vec<Vec<usize>> = by_root
        .into_values()
        .map(|mut g| {
            g.sort_by_key(|p| (depth[*p], nodes[*p].index));
            g.into_iter().map(|p| nodes[p].index).collect()
        })
        .collect();
    out.sort_by_key(|g| g.iter().min().copied());
    out
}

/// Depth of each node (by position) in the file: 0 without a parent of the
/// file. The file has no cycle (checked before).
fn depths(nodes: &[Checked], pos: &BTreeMap<usize, usize>) -> Vec<usize> {
    fn of(p: usize, nodes: &[Checked], pos: &BTreeMap<usize, usize>, depth: &mut [usize]) -> usize {
        if depth[p] != usize::MAX {
            return depth[p];
        }
        // Marks the node while it is computed: a cycle (never here) ends at 0.
        depth[p] = 0;
        let parents: Vec<usize> = nodes[p]
            .parents
            .iter()
            .filter_map(|x| x.as_ref().ok().and_then(|j| pos.get(j).copied()))
            .collect();
        let d = parents
            .into_iter()
            .map(|q| of(q, nodes, pos, depth) + 1)
            .max()
            .unwrap_or(0);
        depth[p] = d;
        d
    }
    let mut depth = vec![usize::MAX; nodes.len()];
    for p in 0..nodes.len() {
        of(p, nodes, pos, &mut depth);
    }
    depth
}

/// How a node of the file stands against the store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Match {
    /// Not in Stroma: written by the import.
    New,
    /// Already in Stroma (by key, alias or room): left as it is.
    Existing {
        key: NodeKey,
        /// What differs from the file (reported, never written).
        differs: Vec<String>,
    },
}

/// One node of the plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Planned {
    pub index: usize,
    pub id: String,
    #[serde(flatten)]
    pub state: Match,
    /// Parents already in Stroma: the text of the file and the node.
    #[serde(skip)]
    pub outside: Vec<(String, NodeKey)>,
    /// Aliases not recorded yet.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub new_aliases: Vec<String>,
}

/// Matches every node of the file against the store and checks the parents
/// already in Stroma. `Err` lists the problems (nothing written).
pub async fn plan(
    tx: &mut dyn GraphTx,
    file: &CheckedFile,
    kinds: &KindSet,
) -> Result<Vec<Planned>, Vec<Problem>> {
    let mut out = Vec::new();
    let mut problems = Vec::new();
    let mut taken: BTreeMap<NodeKey, usize> = BTreeMap::new();
    for c in &file.nodes {
        match plan_one(tx, c, kinds).await {
            Ok(p) => {
                if let Match::Existing { key, .. } = &p.state
                    && let Some(j) = taken.insert(key.clone(), c.index)
                {
                    problems.push(problem(
                        c.at(),
                        "conflict",
                        format!("matches the same node {key} as nodes[{j}]"),
                    ));
                }
                out.push(p);
            }
            Err(StepError::Problem(p)) => problems.push(p),
            Err(StepError::Store(e)) => problems.push(problem(c.at(), "store", e.to_string())),
        }
    }
    if problems.is_empty() {
        Ok(out)
    } else {
        Err(problems)
    }
}

enum StepError {
    Problem(Problem),
    Store(StoreError),
}

impl From<StoreError> for StepError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}

async fn plan_one(
    tx: &mut dyn GraphTx,
    c: &Checked,
    kinds: &KindSet,
) -> Result<Planned, StepError> {
    let fail = |code: &str, msg: String| StepError::Problem(problem(c.at(), code, msg));
    // Which node of Stroma it is, if any: by key, then by alias, then by room.
    let mut found: Option<(NodeKey, &'static str)> = None;
    if let Some(k) = &c.key
        && tx.node(k).await?.is_some()
    {
        found = Some((k.clone(), "key"));
    }
    let mut new_aliases = Vec::new();
    for a in &c.aliases {
        match tx.alias(a).await? {
            Some(k) => match &found {
                Some((f, how)) if *f != k => {
                    return Err(fail(
                        "conflict",
                        format!("alias {a} names {k}, but its {how} names {f}"),
                    ));
                }
                Some(_) => {}
                None => found = Some((k, "alias")),
            },
            None => new_aliases.push(a.as_str().to_owned()),
        }
    }
    if let Some(room) = &c.room
        && let Some(n) = tx.node_by_room(room).await?
    {
        match &found {
            Some((f, how)) if *f != n.key => {
                return Err(fail(
                    "conflict",
                    format!(
                        "room {room} is the room of {}, but its {how} names {f}",
                        n.id()
                    ),
                ));
            }
            Some(_) => {}
            None => found = Some((n.key, "room")),
        }
    }
    // An alias must not be the key of another node (it would never resolve).
    for a in &c.aliases {
        if let Ok(k) = NodeKey::parse(a.as_str())
            && tx.node(&k).await?.is_some()
            && found.as_ref().is_none_or(|(f, _)| *f != k)
        {
            return Err(fail(
                "conflict",
                format!("alias {a} is the key of another node"),
            ));
        }
    }
    // Parents already in Stroma.
    let mut outside = Vec::new();
    for p in c.parents.iter().filter_map(|p| p.as_ref().err()) {
        let Some(res) = resolve_text(tx, p).await? else {
            return Err(fail("unknown_parent", format!("parent {p}: no such node")));
        };
        outside.push((p.clone(), res.key));
    }
    let state = match found {
        Some((key, _)) => {
            let Some(n) = tx.node(&key).await? else {
                return Err(fail("store", format!("{key} vanished")));
            };
            if n.kind != c.kind {
                return Err(fail(
                    "conflict",
                    format!(
                        "{} exists with kind {}, the file says {}",
                        n.id(),
                        n.kind,
                        c.kind
                    ),
                ));
            }
            let mut differs = Vec::new();
            if n.name != c.name {
                differs.push(format!("name {:?} (file: {:?})", n.name, c.name));
            }
            if n.archived != c.archived {
                differs.push(format!("archived {} (file: {})", n.archived, c.archived));
            }
            if n.hydration.room_id() != c.room.as_ref() {
                differs.push(format!(
                    "room {:?} (file: {:?})",
                    n.hydration.room_id().map(RoomId::as_str),
                    c.room.as_ref().map(RoomId::as_str)
                ));
            }
            for (text, k) in &outside {
                if !n.parents.contains(k) {
                    differs.push(format!("not under {text}"));
                }
            }
            Match::Existing { key, differs }
        }
        None => {
            // Placement under the parents already in Stroma, none archived.
            let mut parent_kinds = Vec::new();
            for (text, k) in &outside {
                let Some(pn) = tx.node(k).await? else {
                    return Err(fail(
                        "unknown_parent",
                        format!("parent {text}: no such node"),
                    ));
                };
                if pn.archived || tx.has_archived_ancestor(k).await? {
                    return Err(fail(
                        "ancestor_archived",
                        format!("parent {text} is archived: restore it first"),
                    ));
                }
                parent_kinds.push(pn.kind);
            }
            if !parent_kinds.is_empty() {
                let refs: Vec<&KindName> = parent_kinds.iter().collect();
                if let Err(e) = kind_rules::check_placement(kinds, &c.kind, &refs) {
                    return Err(fail(e.code(), e.to_string()));
                }
            }
            Match::New
        }
    };
    Ok(Planned {
        index: c.index,
        id: c.id.as_str().to_owned(),
        state,
        outside,
        new_aliases,
    })
}

/// Context of a write.
#[derive(Debug)]
pub struct WriteCtx<'a> {
    pub actor: &'a Actor,
    pub call_id: &'a str,
    pub now_ms: i64,
    pub kinds: &'a KindSet,
    pub keys: &'a mut dyn KeyGen,
    /// The origin of each room of the file, as read from Matrix.
    pub origins: &'a BTreeMap<RoomId, RoomOrigin>,
}

/// What [`write_nodes`] wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Written {
    /// The key of every node of the group (new or existing), by index.
    #[serde(skip)]
    pub keys: BTreeMap<usize, NodeKey>,
    pub nodes: usize,
    pub edges: usize,
    pub aliases: usize,
    pub rooms_created: usize,
    pub rooms_adopted: usize,
}

impl Written {
    pub fn any(&self) -> bool {
        self.nodes + self.edges + self.aliases > 0
    }
}

/// Writes the nodes of one group in `tx` (parents first): new nodes with
/// their edges, aliases, and their changes in the outbox. Existing nodes get
/// only the aliases they lack: nothing else is written for them.
pub async fn write_nodes(
    tx: &mut dyn GraphTx,
    file: &CheckedFile,
    group: &[usize],
    plan: &BTreeMap<usize, Planned>,
    ctx: &mut WriteCtx<'_>,
) -> Result<Written, StoreError> {
    let mut w = Written::default();
    // The roots above the nodes already in Stroma, locked first.
    let mut lock: Vec<NodeKey> = Vec::new();
    for i in group {
        if let Some(p) = plan.get(i) {
            lock.extend(p.outside.iter().map(|(_, k)| k.clone()));
            if let Match::Existing { key, .. } = &p.state {
                lock.push(key.clone());
            }
        }
    }
    if !lock.is_empty() {
        tx.lock_for(&lock).await?;
    }
    for i in group {
        let (Some(c), Some(p)) = (file.node(*i), plan.get(i)) else {
            continue;
        };
        let key = match &p.state {
            Match::Existing { key, .. } => key.clone(),
            Match::New => write_new(tx, c, p, &mut w, ctx).await?,
        };
        for a in &p.new_aliases {
            let alias = Alias::parse(a).map_err(|e| StoreError::Backend(e.to_string()))?;
            tx.add_alias(&alias, &key).await?;
            w.aliases += 1;
        }
        w.keys.insert(*i, key);
    }
    Ok(w)
}

async fn write_new(
    tx: &mut dyn GraphTx,
    c: &Checked,
    p: &Planned,
    w: &mut Written,
    ctx: &mut WriteCtx<'_>,
) -> Result<NodeKey, StoreError> {
    let key = match &c.key {
        Some(k) => k.clone(),
        None => free_key(tx, ctx.keys).await?,
    };
    let hydration = match &c.room {
        Some(room) => {
            let origin = *ctx
                .origins
                .get(room)
                .ok_or_else(|| StoreError::Conflict(format!("origin of {room} unknown")))?;
            match origin {
                RoomOrigin::Created => w.rooms_created += 1,
                RoomOrigin::Adopted => w.rooms_adopted += 1,
            }
            Hydration::Ready {
                room_id: room.clone(),
                origin,
            }
        }
        // A transferred node that had a room gets a new one (its predecessor
        // is recorded below, read when the room is created).
        None if c.predecessor.is_some() => Hydration::Requested,
        None => match ctx.kinds.get(&c.kind).map(|d| d.hydrate) {
            Some(HydratePolicy::Always) => Hydration::Requested,
            _ => Hydration::Dormant,
        },
    };
    let mut node = Node {
        key: key.clone(),
        slug: c.slug.clone(),
        name: c.name.clone(),
        kind: c.kind.clone(),
        parents: Vec::new(),
        archived: c.archived,
        hydration,
        version: 1,
        description: None,
    };
    tx.insert_node(&node).await?;
    w.nodes += 1;
    if let Some(room) = &c.predecessor {
        tx.set_predecessor(&key, room).await?;
    }
    for parent in &c.parents {
        let pk = match parent {
            Ok(j) => w.keys.get(j).cloned().ok_or_else(|| {
                StoreError::Conflict(format!("{}: parent nodes[{j}] is not written yet", c.at()))
            })?,
            Err(text) => p
                .outside
                .iter()
                .find(|(t, _)| t == text)
                .map(|(_, k)| k.clone())
                .ok_or_else(|| StoreError::NotFound(text.clone()))?,
        };
        tx.add_edge(&pk, &key).await?;
        node.parents.push(pk);
        w.edges += 1;
    }
    let mut events = vec![ChangeEvent::NodeCreated { node: node.clone() }];
    if let Hydration::Ready { room_id, origin } = &node.hydration {
        events.push(ChangeEvent::RoomAttached {
            key: key.clone(),
            room_id: room_id.clone(),
            origin: *origin,
        });
    }
    for event in events {
        tx.append_change(&Change {
            v: CHANGE_FORMAT_VERSION,
            at_ms: ctx.now_ms,
            call_id: Some(ctx.call_id.to_owned()),
            actor: Some(ctx.actor.clone()),
            imported: true,
            event,
        })
        .await?;
    }
    Ok(key)
}

async fn free_key(tx: &mut dyn GraphTx, keys: &mut dyn KeyGen) -> Result<NodeKey, StoreError> {
    for _ in 0..8 {
        let k = keys.next_key();
        let as_alias = Alias::parse(k.as_str()).map_err(|e| StoreError::Backend(e.to_string()))?;
        if tx.node(&k).await?.is_none() && tx.alias(&as_alias).await?.is_none() {
            return Ok(k);
        }
    }
    Err(StoreError::Conflict("no free key after 8 attempts".into()))
}
