// SPDX-License-Identifier: AGPL-3.0-or-later
//! Placing nodes by the operator, outside actions (`stroma place`): a node
//! moved under another parent and optionally renamed, **even when its kind may
//! not be moved** (`move: false`). It exists for a developer who changes where a
//! kind lives after nodes were made (a person's own space that was a root and
//! now sits under her organisation): nobody may move such a node through the
//! write path, the operator ranges the existing ones once.
//!
//! Everything else of a move holds: the placement of the kinds (the parent's
//! `children`), cycles, `unique`, an archived node or parent refused. The
//! Authorizer is not asked (no person acts): checks of the model that only it
//! makes (`one_per_person`) are the caller's to keep. Each entry is one
//! transaction: the move and the rename, their changes in the outbox (the
//! daemon recomputes rooms and tuples from them, as for an action), and one
//! journal entry per change (`space.move`, `space.rename`) with the operator as
//! actor and the reason [`REASON`]. A dry run rolls back. Played again, an entry
//! already in place writes nothing.

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::actions::{ExecCtx, KeyGen, MoveInput, RenameInput, SpaceAction, execute};
use crate::actor::Actor;
use crate::change::ChangeEvent;
use crate::ids::{NodeKey, NodeRef};
use crate::kinds::KindSet;
use crate::ports::store::{CallStatus, GraphStore, JournalEntry, resolve_text};

/// The reason journaled with each change.
pub const REASON: &str = "placed by the operator (stroma place), outside actions";

/// One entry of a placement file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    /// The node: key, `slug~key` or alias.
    pub node: String,
    /// Its new parent (same forms); the node keeps no other parent it had.
    pub to: String,
    /// A new name, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// What an entry did (or would do, in a dry run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Placed {
    pub node: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<NodeKey>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<NodeKey>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<NodeKey>,
    pub moved: bool,
    pub renamed: bool,
    /// Written (false in a dry run, or when nothing changed).
    pub written: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Default)]
struct NoKeys(u64);

impl KeyGen for NoKeys {
    fn next_key(&mut self) -> NodeKey {
        // A move and a rename never make a node.
        self.0 += 1;
        NodeKey::from_entropy(self.0)
    }
}

/// Places one node. `call_id` names the journal entries (one per change, with
/// a suffix); `apply: false` rolls everything back.
pub async fn place(
    store: &dyn GraphStore,
    kinds: &KindSet,
    operator: &Actor,
    p: &Placement,
    apply: bool,
    call_id: &str,
    now_ms: i64,
) -> Placed {
    let mut out = Placed {
        node: p.node.clone(),
        key: None,
        from: None,
        to: None,
        moved: false,
        renamed: false,
        written: false,
        error: None,
    };
    let at = At {
        kinds,
        operator,
        apply,
        call_id,
        now_ms,
    };
    if let Err(e) = place_tx(store, &at, p, &mut out).await {
        out.error = Some(e);
    }
    out
}

struct At<'a> {
    kinds: &'a KindSet,
    operator: &'a Actor,
    apply: bool,
    call_id: &'a str,
    now_ms: i64,
}

async fn place_tx(
    store: &dyn GraphStore,
    at: &At<'_>,
    p: &Placement,
    out: &mut Placed,
) -> Result<(), String> {
    let mut tx = store.begin().await.map_err(|e| e.to_string())?;
    let result = steps(tx.as_mut(), at, p, out).await;
    match result {
        Ok(()) if at.apply && (out.moved || out.renamed) => {
            tx.commit().await.map_err(|e| e.to_string())?;
            out.written = true;
            Ok(())
        }
        Ok(()) => {
            let _ = tx.rollback().await;
            Ok(())
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

async fn steps(
    tx: &mut dyn crate::ports::store::GraphTx,
    at: &At<'_>,
    p: &Placement,
    out: &mut Placed,
) -> Result<(), String> {
    let node = resolve_text(tx, &p.node)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("no node {}", p.node))?;
    let to = resolve_text(tx, &p.to)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("no node {}", p.to))?;
    out.key = Some(node.key.clone());
    out.to = Some(to.key.clone());
    let current = tx
        .node(&node.key)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("no node {}", p.node))?;
    out.from = current.parents.first().cloned();
    // The operator may move a kind of `move: false`: the rest of a move holds.
    let mut open = at.kinds.clone();
    if let Some(def) = open.kinds.get_mut(&current.kind) {
        def.movable = true;
    }
    let mut keys = NoKeys::default();
    let mut todo: Vec<(&str, SpaceAction, serde_json::Value)> = Vec::new();
    if !current.parents.contains(&to.key) {
        todo.push((
            "space.move",
            SpaceAction::Move(MoveInput {
                node: NodeRef::Key(node.key.clone()),
                from: None,
                to: Some(NodeRef::Key(to.key.clone())),
            }),
            json!({"node": node.key.to_string(), "to": to.key.to_string()}),
        ));
    }
    if let Some(name) = &p.name {
        todo.push((
            "space.rename",
            SpaceAction::Rename(RenameInput {
                node: NodeRef::Key(node.key.clone()),
                name: name.clone(),
                slug: None,
                keep_slug: false,
            }),
            json!({"node": node.key.to_string(), "name": name}),
        ));
    }
    for (i, (action, step, input)) in todo.into_iter().enumerate() {
        let id = format!("{}-{i}", at.call_id);
        let mut ctx = ExecCtx {
            actor: at.operator,
            call_id: Some(&id),
            now_ms: at.now_ms,
            kinds: &open,
            keys: &mut keys,
        };
        let done = execute(tx, &mut ctx, &step)
            .await
            .map_err(|e| e.to_string())?;
        if done.changes.is_empty() {
            continue;
        }
        for c in &done.changes {
            match c {
                ChangeEvent::NodeMoved { .. } => out.moved = true,
                ChangeEvent::NodeRenamed { .. } => out.renamed = true,
                _ => {}
            }
        }
        tx.journal(&JournalEntry {
            call_id: id.clone(),
            action: action.to_owned(),
            actor: at.operator.clone(),
            input: input.clone(),
            status: CallStatus::Done,
            reason: Some(REASON.to_owned()),
            output: Some(input),
            at_ms: at.now_ms,
            parent_call: None,
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}
