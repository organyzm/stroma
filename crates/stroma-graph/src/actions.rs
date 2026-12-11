// SPDX-License-Identifier: AGPL-3.0-or-later
//! Built-in `space.*` actions: their names, typed inputs (the JSON schemas
//! in `actions/stroma/<id>/input.schema.json` describe the same inputs) and their execution
//! against a [`GraphTx`].
//!
//! These functions are the built-in executor's core. They are never called
//! directly by an entry (API, Matrix commands, widget, MCP): every call goes
//! through the single write path of `stroma-actions` (catalog, input schema,
//! kinds, Authorizer, Gate, then here, then journal and outbox).
//!
//! Each action resolves its references, locks the roots involved, then
//! reads and checks everything again under the lock before writing.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::actor::Actor;
use crate::ancestors::delta;
use crate::change::{CHANGE_FORMAT_VERSION, Change, ChangeEvent};
use crate::ids::{IdError, NodeId, NodeKey, NodeRef, Slug};
use crate::kinds::{HydratePolicy, KindSet};
use crate::node::{Hydration, KindName, Node, RoomId, RoomOrigin, validate_name};
use crate::ports::store::{GraphTx, StoreError};
use crate::rules::archive::{Restore, check_restore, check_writable};
use crate::rules::{RuleViolation, cycles, kinds as kind_rules};

pub const SPACE_CREATE: &str = "space.create";
pub const SPACE_RENAME: &str = "space.rename";
pub const SPACE_ADD_PARENT: &str = "space.add_parent";
pub const SPACE_REMOVE_PARENT: &str = "space.remove_parent";
pub const SPACE_MOVE: &str = "space.move";
pub const SPACE_ARCHIVE: &str = "space.archive";
pub const SPACE_RESTORE: &str = "space.restore";
pub const SPACE_SET_KIND: &str = "space.set_kind";
pub const SPACE_HYDRATE: &str = "space.hydrate";
pub const SPACE_ADOPT: &str = "space.adopt";
pub const SPACE_DESCRIBE: &str = "space.describe";

/// Longest description of a space, in characters.
pub const DESCRIPTION_MAX_CHARS: usize = 1000;

/// Every built-in graph action, in catalog order.
pub const BUILTIN_ACTIONS: [&str; 11] = [
    SPACE_CREATE,
    SPACE_RENAME,
    SPACE_ADD_PARENT,
    SPACE_REMOVE_PARENT,
    SPACE_MOVE,
    SPACE_ARCHIVE,
    SPACE_RESTORE,
    SPACE_SET_KIND,
    SPACE_HYDRATE,
    SPACE_ADOPT,
    SPACE_DESCRIBE,
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateInput {
    pub name: String,
    pub kind: KindName,
    #[serde(default)]
    pub parent: Option<NodeRef>,
    /// Defaults to a slug derived from the name.
    #[serde(default)]
    pub slug: Option<Slug>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameInput {
    pub node: NodeRef,
    pub name: String,
    /// New slug; defaults to one derived from the new name.
    #[serde(default)]
    pub slug: Option<Slug>,
    /// Keep the current slug.
    #[serde(default)]
    pub keep_slug: bool,
}

/// Describe a space (the topic of its room); an empty text removes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DescribeInput {
    pub node: NodeRef,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParentInput {
    pub node: NodeRef,
    pub parent: NodeRef,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoveInput {
    pub node: NodeRef,
    /// The parent it leaves; required when the node has several parents.
    #[serde(default)]
    pub from: Option<NodeRef>,
    /// The new parent; `null` moves the node to the top level.
    pub to: Option<NodeRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeInput {
    pub node: NodeRef,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetKindInput {
    pub node: NodeRef,
    pub kind: KindName,
}

/// Adopt an existing Matrix room as a new space (its room is attached at once;
/// the room's own power levels keep ruling it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdoptInput {
    pub room: RoomId,
    pub name: String,
    pub kind: KindName,
    #[serde(default)]
    pub parent: Option<NodeRef>,
    #[serde(default)]
    pub slug: Option<Slug>,
}

/// A built-in graph action with its typed input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpaceAction {
    Create(CreateInput),
    Rename(RenameInput),
    AddParent(ParentInput),
    RemoveParent(ParentInput),
    Move(MoveInput),
    Archive(NodeInput),
    Restore(NodeInput),
    SetKind(SetKindInput),
    Hydrate(NodeInput),
    Adopt(AdoptInput),
    Describe(DescribeInput),
}

impl SpaceAction {
    /// Parses the input of action `name`; `Ok(None)` when `name` is not a
    /// built-in graph action.
    pub fn parse(name: &str, input: &serde_json::Value) -> Result<Option<Self>, serde_json::Error> {
        let v = input.clone();
        Ok(Some(match name {
            SPACE_CREATE => Self::Create(serde_json::from_value(v)?),
            SPACE_RENAME => Self::Rename(serde_json::from_value(v)?),
            SPACE_ADD_PARENT => Self::AddParent(serde_json::from_value(v)?),
            SPACE_REMOVE_PARENT => Self::RemoveParent(serde_json::from_value(v)?),
            SPACE_MOVE => Self::Move(serde_json::from_value(v)?),
            SPACE_ARCHIVE => Self::Archive(serde_json::from_value(v)?),
            SPACE_RESTORE => Self::Restore(serde_json::from_value(v)?),
            SPACE_SET_KIND => Self::SetKind(serde_json::from_value(v)?),
            SPACE_HYDRATE => Self::Hydrate(serde_json::from_value(v)?),
            SPACE_ADOPT => Self::Adopt(serde_json::from_value(v)?),
            SPACE_DESCRIBE => Self::Describe(serde_json::from_value(v)?),
            _ => return Ok(None),
        }))
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Create(_) => SPACE_CREATE,
            Self::Rename(_) => SPACE_RENAME,
            Self::AddParent(_) => SPACE_ADD_PARENT,
            Self::RemoveParent(_) => SPACE_REMOVE_PARENT,
            Self::Move(_) => SPACE_MOVE,
            Self::Archive(_) => SPACE_ARCHIVE,
            Self::Restore(_) => SPACE_RESTORE,
            Self::SetKind(_) => SPACE_SET_KIND,
            Self::Hydrate(_) => SPACE_HYDRATE,
            Self::Adopt(_) => SPACE_ADOPT,
            Self::Describe(_) => SPACE_DESCRIBE,
        }
    }
}

/// Source of new keys (randomness is provided by the caller).
pub trait KeyGen: Send + std::fmt::Debug {
    fn next_key(&mut self) -> NodeKey;
}

/// Deterministic keys (tests, imports): 1, 2, 3…
#[derive(Debug, Clone, Default)]
pub struct SeqKeys(pub u64);

impl KeyGen for SeqKeys {
    fn next_key(&mut self) -> NodeKey {
        self.0 += 1;
        NodeKey::from_entropy(self.0)
    }
}

/// Context of one execution.
#[derive(Debug)]
pub struct ExecCtx<'a> {
    pub actor: &'a Actor,
    pub call_id: Option<&'a str>,
    pub now_ms: i64,
    pub kinds: &'a KindSet,
    pub keys: &'a mut dyn KeyGen,
}

/// What an action did (nothing, when `changes` is empty).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Executed {
    pub node: NodeId,
    pub changes: Vec<ChangeEvent>,
}

/// Why an action did not run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ActionError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error(transparent)]
    Rule(#[from] RuleViolation),
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<IdError> for ActionError {
    fn from(e: IdError) -> Self {
        Self::Invalid(e.to_string())
    }
}

/// Runs a built-in action in `tx` and appends its changes to the outbox.
/// The caller commits (or rolls back for a preview).
pub async fn execute(
    tx: &mut dyn GraphTx,
    ctx: &mut ExecCtx<'_>,
    action: &SpaceAction,
) -> Result<Executed, ActionError> {
    let done = match action {
        SpaceAction::Create(i) => {
            let parent = i.parent.as_ref();
            let slug = i.slug.as_ref();
            insert_new(tx, ctx, &i.name, &i.kind, parent, slug, None).await?
        }
        SpaceAction::Adopt(i) => {
            let parent = i.parent.as_ref();
            let slug = i.slug.as_ref();
            let room = Some(i.room.clone());
            insert_new(tx, ctx, &i.name, &i.kind, parent, slug, room).await?
        }
        SpaceAction::Rename(i) => rename(tx, i).await?,
        SpaceAction::Describe(i) => describe(tx, i).await?,
        SpaceAction::AddParent(i) => add_parent(tx, ctx.kinds, i).await?,
        SpaceAction::RemoveParent(i) => remove_parent(tx, ctx.kinds, i).await?,
        SpaceAction::Move(i) => move_node(tx, ctx.kinds, i).await?,
        SpaceAction::Archive(i) => archive(tx, ctx.kinds, i).await?,
        SpaceAction::Restore(i) => restore(tx, i).await?,
        SpaceAction::SetKind(i) => set_kind(tx, ctx.kinds, i).await?,
        SpaceAction::Hydrate(i) => hydrate(tx, ctx.kinds, i).await?,
    };
    for event in &done.changes {
        tx.append_change(&Change {
            v: CHANGE_FORMAT_VERSION,
            at_ms: ctx.now_ms,
            call_id: ctx.call_id.map(str::to_owned),
            actor: Some(ctx.actor.clone()),
            imported: false,
            event: event.clone(),
        })
        .await?;
    }
    Ok(done)
}

/// Attaches a room to a node (written by the Matrix projection, not an
/// action: the room exists already). Publishes `node.room_attached`.
pub async fn attach_room(
    tx: &mut dyn GraphTx,
    key: &NodeKey,
    room_id: RoomId,
    origin: RoomOrigin,
    now_ms: i64,
) -> Result<Node, ActionError> {
    tx.lock_for(std::slice::from_ref(key)).await?;
    let mut node = load(tx, key).await?;
    node.hydration = Hydration::Ready {
        room_id: room_id.clone(),
        origin,
    };
    tx.update_node(&node).await?;
    tx.append_change(&Change {
        v: CHANGE_FORMAT_VERSION,
        at_ms: now_ms,
        call_id: None,
        actor: None,
        imported: false,
        event: ChangeEvent::RoomAttached {
            key: key.clone(),
            room_id,
            origin,
        },
    })
    .await?;
    Ok(node)
}

async fn resolve(tx: &mut dyn GraphTx, r: &NodeRef) -> Result<NodeKey, ActionError> {
    tx.resolve(r)
        .await?
        .map(|r| r.key)
        .ok_or_else(|| ActionError::NotFound(r.to_string()))
}

async fn load(tx: &mut dyn GraphTx, key: &NodeKey) -> Result<Node, ActionError> {
    tx.node(key)
        .await?
        .ok_or_else(|| ActionError::NotFound(key.to_string()))
}

async fn writable(tx: &mut dyn GraphTx, node: &Node) -> Result<(), ActionError> {
    let archived_above = tx.has_archived_ancestor(&node.key).await?;
    Ok(check_writable(node, archived_above)?)
}

fn nothing(node: &Node) -> Executed {
    Executed {
        node: node.id(),
        changes: Vec::new(),
    }
}

/// Creates a node (`space.create`), or adopts an existing room as a new node
/// (`space.adopt`, `adopted` given).
async fn insert_new(
    tx: &mut dyn GraphTx,
    ctx: &mut ExecCtx<'_>,
    name: &str,
    kind: &KindName,
    parent: Option<&NodeRef>,
    slug: Option<&Slug>,
    adopted: Option<RoomId>,
) -> Result<Executed, ActionError> {
    let parent = match parent {
        Some(r) => Some(resolve(tx, r).await?),
        None => None,
    };
    if let Some(p) = &parent {
        tx.lock_for(std::slice::from_ref(p)).await?;
    }
    let def = kind_rules::kind_def(ctx.kinds, kind)?;
    let hydrate = def.hydrate;
    if let Some(room) = &adopted {
        kind_rules::check_hydratable(ctx.kinds, kind)?;
        if tx.node_by_room(room).await?.is_some() {
            return Err(RuleViolation::RoomTaken(room.to_string()).into());
        }
    }
    let parent_node = match &parent {
        Some(p) => {
            let n = load(tx, p).await?;
            writable(tx, &n).await?;
            Some(n)
        }
        None => None,
    };
    let parent_kinds: Vec<&KindName> = parent_node.iter().map(|n| &n.kind).collect();
    kind_rules::check_placement(ctx.kinds, kind, &parent_kinds)?;
    if let Some(p) = &parent {
        check_unique(tx, ctx.kinds, kind, p, None).await?;
    }
    let name = validate_name(name)?;
    let slug = slug.cloned().unwrap_or_else(|| Slug::from_name(&name));
    let mut key = None;
    for _ in 0..8 {
        let k = ctx.keys.next_key();
        if tx.node(&k).await?.is_none() {
            key = Some(k);
            break;
        }
    }
    let key = key.ok_or_else(|| StoreError::Conflict("no free key after 8 attempts".into()))?;
    let mut node = Node {
        key,
        slug,
        name,
        kind: kind.clone(),
        parents: Vec::new(),
        archived: false,
        hydration: match &adopted {
            Some(room_id) => Hydration::Ready {
                room_id: room_id.clone(),
                origin: RoomOrigin::Adopted,
            },
            None if hydrate == HydratePolicy::Always => Hydration::Requested,
            None => Hydration::Dormant,
        },
        version: 1,
        description: None,
    };
    tx.insert_node(&node).await?;
    if let Some(p) = &parent {
        tx.add_edge(p, &node.key).await?;
        node.parents.push(p.clone());
    }
    let mut changes = vec![ChangeEvent::NodeCreated { node: node.clone() }];
    if let Some(room_id) = adopted {
        changes.push(ChangeEvent::RoomAttached {
            key: node.key.clone(),
            room_id,
            origin: RoomOrigin::Adopted,
        });
    }
    Ok(Executed {
        node: node.id(),
        changes,
    })
}

/// A kind of `move: false` stays where it was created.
fn check_movable(kinds: &KindSet, node: &Node) -> Result<(), ActionError> {
    if kinds.get(&node.kind).is_some_and(|d| !d.movable) {
        return Err(RuleViolation::KindFixed {
            kind: node.kind.clone(),
            what: "moved",
        }
        .into());
    }
    Ok(())
}

/// A kind of `unique: true`: at most one directly under `parent` (`except`:
/// the node being placed).
async fn check_unique(
    tx: &mut dyn GraphTx,
    kinds: &KindSet,
    kind: &KindName,
    parent: &NodeKey,
    except: Option<&NodeKey>,
) -> Result<(), ActionError> {
    if !kinds.get(kind).is_some_and(|d| d.unique) {
        return Ok(());
    }
    for c in tx.children(parent).await? {
        if Some(&c) == except {
            continue;
        }
        if load(tx, &c).await?.kind == *kind {
            return Err(RuleViolation::UniqueKind {
                kind: kind.clone(),
                parent: parent.clone(),
            }
            .into());
        }
    }
    Ok(())
}

async fn rename(tx: &mut dyn GraphTx, i: &RenameInput) -> Result<Executed, ActionError> {
    let key = resolve(tx, &i.node).await?;
    tx.lock_for(std::slice::from_ref(&key)).await?;
    let mut node = load(tx, &key).await?;
    writable(tx, &node).await?;
    let name = validate_name(&i.name)?;
    let slug = if i.keep_slug {
        node.slug.clone()
    } else {
        i.slug.clone().unwrap_or_else(|| Slug::from_name(&name))
    };
    if name == node.name && slug == node.slug {
        return Ok(nothing(&node));
    }
    if slug != node.slug {
        tx.record_slug(&key, &node.slug).await?;
    }
    let old_name = std::mem::replace(&mut node.name, name.clone());
    let old_slug = std::mem::replace(&mut node.slug, slug.clone());
    tx.update_node(&node).await?;
    Ok(Executed {
        node: node.id(),
        changes: vec![ChangeEvent::NodeRenamed {
            key,
            name,
            slug,
            old_name,
            old_slug,
        }],
    })
}

async fn describe(tx: &mut dyn GraphTx, i: &DescribeInput) -> Result<Executed, ActionError> {
    let key = resolve(tx, &i.node).await?;
    tx.lock_for(std::slice::from_ref(&key)).await?;
    let mut node = load(tx, &key).await?;
    writable(tx, &node).await?;
    let text = i.description.trim();
    if text.chars().count() > DESCRIPTION_MAX_CHARS {
        return Err(ActionError::Invalid(format!(
            "description longer than {DESCRIPTION_MAX_CHARS} characters"
        )));
    }
    if text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(ActionError::Invalid(
            "description: control character".into(),
        ));
    }
    let description = (!text.is_empty()).then(|| text.to_owned());
    if description == node.description {
        return Ok(nothing(&node));
    }
    node.description.clone_from(&description);
    tx.update_node(&node).await?;
    Ok(Executed {
        node: node.id(),
        changes: vec![ChangeEvent::NodeDescribed { key, description }],
    })
}

async fn add_parent(
    tx: &mut dyn GraphTx,
    kinds: &KindSet,
    i: &ParentInput,
) -> Result<Executed, ActionError> {
    let key = resolve(tx, &i.node).await?;
    let parent = resolve(tx, &i.parent).await?;
    tx.lock_for(&[key.clone(), parent.clone()]).await?;
    let node = load(tx, &key).await?;
    let pnode = load(tx, &parent).await?;
    writable(tx, &node).await?;
    writable(tx, &pnode).await?;
    if node.parents.contains(&parent) {
        return Err(RuleViolation::AlreadyParent { parent, child: key }.into());
    }
    check_movable(kinds, &node)?;
    let parent_ancestors = tx.ancestors(&parent).await?;
    cycles::check_link(&parent, &key, &parent_ancestors)?;
    kind_rules::check_placement(kinds, &node.kind, &[&pnode.kind])?;
    check_unique(tx, kinds, &node.kind, &parent, Some(&key)).await?;
    let before = tx.ancestors(&key).await?;
    tx.add_edge(&parent, &key).await?;
    let after = tx.ancestors(&key).await?;
    let (gained, _) = delta(&before, &after);
    Ok(Executed {
        node: node.id(),
        changes: vec![ChangeEvent::ParentAdded {
            key,
            parent,
            gained,
        }],
    })
}

async fn remove_parent(
    tx: &mut dyn GraphTx,
    kinds: &KindSet,
    i: &ParentInput,
) -> Result<Executed, ActionError> {
    let key = resolve(tx, &i.node).await?;
    let parent = resolve(tx, &i.parent).await?;
    tx.lock_for(&[key.clone(), parent.clone()]).await?;
    let node = load(tx, &key).await?;
    writable(tx, &node).await?;
    check_movable(kinds, &node)?;
    if !node.parents.contains(&parent) {
        return Err(RuleViolation::NotAParent { parent, child: key }.into());
    }
    if node.parents.len() == 1 {
        return Err(RuleViolation::LastParent(key).into());
    }
    let before = tx.ancestors(&key).await?;
    tx.remove_edge(&parent, &key).await?;
    let after = tx.ancestors(&key).await?;
    let (_, lost) = delta(&before, &after);
    Ok(Executed {
        node: node.id(),
        changes: vec![ChangeEvent::ParentRemoved { key, parent, lost }],
    })
}

async fn move_node(
    tx: &mut dyn GraphTx,
    kinds: &KindSet,
    i: &MoveInput,
) -> Result<Executed, ActionError> {
    let key = resolve(tx, &i.node).await?;
    let to = match &i.to {
        Some(r) => Some(resolve(tx, r).await?),
        None => None,
    };
    let from_given = match &i.from {
        Some(r) => Some(resolve(tx, r).await?),
        None => None,
    };
    let mut lock: Vec<NodeKey> = vec![key.clone()];
    lock.extend(to.iter().cloned());
    tx.lock_for(&lock).await?;

    let node = load(tx, &key).await?;
    writable(tx, &node).await?;
    let from = match from_given {
        Some(f) if node.parents.contains(&f) => Some(f),
        Some(f) => {
            return Err(RuleViolation::NotAParent {
                parent: f,
                child: key,
            }
            .into());
        }
        None => match node.parents.as_slice() {
            [] => None,
            [only] => Some(only.clone()),
            _ => return Err(RuleViolation::AmbiguousSource(key).into()),
        },
    };
    if from == to {
        return Ok(nothing(&node));
    }
    check_movable(kinds, &node)?;
    match &to {
        Some(t) => {
            if node.parents.contains(t) {
                return Err(RuleViolation::AlreadyParent {
                    parent: t.clone(),
                    child: key,
                }
                .into());
            }
            let tnode = load(tx, t).await?;
            writable(tx, &tnode).await?;
            let t_ancestors = tx.ancestors(t).await?;
            cycles::check_link(t, &key, &t_ancestors)?;
            // The node keeps its other parents: check the new one only.
            kind_rules::check_placement(kinds, &node.kind, &[&tnode.kind])?;
            check_unique(tx, kinds, &node.kind, t, Some(&key)).await?;
        }
        None => {
            if node.parents.len() > 1 {
                // Leaving one parent of several is remove_parent, not a move to the top.
                return Err(RuleViolation::AmbiguousSource(key).into());
            }
            kind_rules::check_placement(kinds, &node.kind, &[])?;
        }
    }
    let before: BTreeSet<NodeKey> = tx.ancestors(&key).await?;
    match (&from, &to) {
        (Some(f), Some(t)) => tx.replace_edge(&key, f, t).await?,
        (Some(f), None) => tx.remove_edge(f, &key).await?,
        (None, Some(t)) => tx.add_edge(t, &key).await?,
        (None, None) => return Ok(nothing(&node)),
    }
    let after = tx.ancestors(&key).await?;
    let (gained, lost) = delta(&before, &after);
    let subtree = tx.descendants(&key).await?.len() as u64;
    Ok(Executed {
        node: node.id(),
        changes: vec![ChangeEvent::NodeMoved {
            key,
            from,
            to,
            gained,
            lost,
            subtree,
        }],
    })
}

async fn archive(
    tx: &mut dyn GraphTx,
    kinds: &KindSet,
    i: &NodeInput,
) -> Result<Executed, ActionError> {
    let key = resolve(tx, &i.node).await?;
    tx.lock_for(std::slice::from_ref(&key)).await?;
    let mut node = load(tx, &key).await?;
    if node.archived {
        return Ok(nothing(&node));
    }
    if kinds.get(&node.kind).is_some_and(|d| !d.archive) {
        return Err(RuleViolation::KindFixed {
            kind: node.kind.clone(),
            what: "archived",
        }
        .into());
    }
    writable(tx, &node).await?;
    node.archived = true;
    tx.update_node(&node).await?;
    let subtree = tx.descendants(&key).await?;
    Ok(Executed {
        node: node.id(),
        changes: vec![ChangeEvent::NodeArchived { key, subtree }],
    })
}

async fn restore(tx: &mut dyn GraphTx, i: &NodeInput) -> Result<Executed, ActionError> {
    let key = resolve(tx, &i.node).await?;
    tx.lock_for(std::slice::from_ref(&key)).await?;
    let mut node = load(tx, &key).await?;
    let archived_above = tx.has_archived_ancestor(&key).await?;
    if let Some(transfer) = tx.transfer_hold(&key).await? {
        return Err(RuleViolation::Transferred {
            node: key,
            transfer,
        }
        .into());
    }
    match check_restore(&node, archived_above)? {
        Restore::Nothing => Ok(nothing(&node)),
        Restore::Clear => {
            node.archived = false;
            tx.update_node(&node).await?;
            let subtree = tx.descendants(&key).await?;
            Ok(Executed {
                node: node.id(),
                changes: vec![ChangeEvent::NodeRestored { key, subtree }],
            })
        }
    }
}

async fn set_kind(
    tx: &mut dyn GraphTx,
    kinds: &KindSet,
    i: &SetKindInput,
) -> Result<Executed, ActionError> {
    let key = resolve(tx, &i.node).await?;
    tx.lock_for(std::slice::from_ref(&key)).await?;
    let mut node = load(tx, &key).await?;
    writable(tx, &node).await?;
    if node.kind == i.kind {
        return Ok(nothing(&node));
    }
    let mut parent_kinds = Vec::new();
    for p in &node.parents {
        parent_kinds.push(load(tx, p).await?.kind);
    }
    let mut child_kinds = Vec::new();
    for c in tx.children(&key).await? {
        child_kinds.push(load(tx, &c).await?.kind);
    }
    let parents: Vec<&KindName> = parent_kinds.iter().collect();
    let children: Vec<&KindName> = child_kinds.iter().collect();
    kind_rules::check_kind_change(kinds, &i.kind, &parents, &children)?;
    for p in node.parents.clone() {
        check_unique(tx, kinds, &i.kind, &p, Some(&key)).await?;
    }
    let new_def = kind_rules::kind_def(kinds, &i.kind)?;
    let mut changes = vec![ChangeEvent::KindChanged {
        key: key.clone(),
        from: node.kind.clone(),
        to: i.kind.clone(),
    }];
    if new_def.hydrate == HydratePolicy::Always && node.hydration == Hydration::Dormant {
        node.hydration = Hydration::Requested;
        changes.push(ChangeEvent::HydrationRequested {
            key: key.clone(),
            room: new_def.room,
        });
    }
    node.kind = i.kind.clone();
    tx.update_node(&node).await?;
    Ok(Executed {
        node: node.id(),
        changes,
    })
}

async fn hydrate(
    tx: &mut dyn GraphTx,
    kinds: &KindSet,
    i: &NodeInput,
) -> Result<Executed, ActionError> {
    let key = resolve(tx, &i.node).await?;
    tx.lock_for(std::slice::from_ref(&key)).await?;
    let mut node = load(tx, &key).await?;
    writable(tx, &node).await?;
    let room = kind_rules::check_hydratable(kinds, &node.kind)?.room;
    if node.hydration != Hydration::Dormant {
        return Ok(nothing(&node));
    }
    node.hydration = Hydration::Requested;
    tx.update_node(&node).await?;
    Ok(Executed {
        node: node.id(),
        changes: vec![ChangeEvent::HydrationRequested { key, room }],
    })
}
