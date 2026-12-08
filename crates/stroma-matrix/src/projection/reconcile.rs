// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reconciliation: Postgres is the source of truth; Matrix is corrected.
//!
//! For every room of the tree, the same comparison as the projection
//! ([`super::sync_node`]), with each difference recorded as a finding:
//! **fixed** when @stroma corrected it, **reported** when it may not (an
//! adopted room whose administrators kept the structure). In an adopted
//! space, an `m.space.child` added by hand to a room of the tree is read as
//! "add a parent" and goes through the write path as its sender; a child that
//! is not in the tree is reported (adopt it first).
//!
//! Run at start-up, every `reconcile_interval_secs`, and on any structure
//! event written in a room of the tree by someone else than @stroma.

use serde_json::json;
use stroma_actions::{CallOutcome, CallRequest, Pipeline};
use stroma_graph::actions::SPACE_ADD_PARENT;
use stroma_graph::{Actor, NodeKey, UserId};

use super::sync_node;
use crate::state::{Finding, Outcome};
use crate::{MatrixCtx, SyncError, describe_failure};

/// Reconciles the room of one node; records and returns the findings.
pub async fn reconcile_node(
    ctx: &MatrixCtx,
    pipeline: Option<&Pipeline>,
    key: &NodeKey,
) -> Result<Vec<Finding>, SyncError> {
    let report = sync_node(ctx, key).await?;
    let mut findings = report.findings;
    for (child_room, sender) in report.foreign_children {
        let mut tx = ctx.store.begin().await?;
        let parent = tx.node(key).await?;
        let child = tx.node_by_room(&child_room).await?;
        tx.rollback().await?;
        let Some(parent) = parent else {
            continue;
        };
        let Some(room_id) = parent.hydration.room_id().cloned() else {
            continue;
        };
        let (code, detail, outcome) = match child {
            None => (
                "space_child_unknown",
                format!("{sender} added {child_room}, which is not in the tree: adopt it first"),
                Outcome::Reported,
            ),
            Some(c) if c.parents.contains(&parent.key) => continue,
            Some(c) => match (pipeline, UserId::parse(&sender)) {
                (Some(pipeline), Ok(user)) => {
                    let req = CallRequest {
                        actor: Actor::person(user),
                        action: SPACE_ADD_PARENT.to_owned(),
                        input: json!({ "node": c.key.to_string(), "parent": parent.key.to_string() }),
                    };
                    match pipeline.call(req).await {
                        Ok(CallOutcome::Done { .. }) => (
                            "space_child_manual",
                            format!(
                                "{sender} put {} under {} by hand: parent added",
                                c.id(),
                                parent.id()
                            ),
                            Outcome::Fixed,
                        ),
                        Ok(CallOutcome::Held { reason, .. }) => (
                            "space_child_manual",
                            format!(
                                "{sender} put {} under {} by hand: held ({reason})",
                                c.id(),
                                parent.id()
                            ),
                            Outcome::Reported,
                        ),
                        Err(f) => (
                            "space_child_manual",
                            format!(
                                "{sender} put {} under {} by hand: {}",
                                c.id(),
                                parent.id(),
                                describe_failure(&f)
                            ),
                            Outcome::Reported,
                        ),
                    }
                }
                _ => (
                    "space_child_manual",
                    format!(
                        "{sender} put {} under {} by hand: not checked",
                        c.id(),
                        parent.id()
                    ),
                    Outcome::Reported,
                ),
            },
        };
        findings.push(Finding {
            room_id,
            node: Some(key.clone()),
            finding: code.to_owned(),
            detail,
            outcome,
        });
    }
    for f in &findings {
        tracing::info!(room = %f.room_id, finding = %f.finding, outcome = f.outcome.as_str(),
            detail = %f.detail, "reconciliation");
        if let Err(e) = ctx.state.record_finding(f).await {
            tracing::warn!(error = %e, "finding not recorded");
        }
    }
    Ok(findings)
}

/// Reconciles every room of the tree. Returns (rooms checked, findings).
pub async fn reconcile_all(
    ctx: &MatrixCtx,
    pipeline: Option<&Pipeline>,
) -> Result<(usize, usize), SyncError> {
    let mut tx = ctx.store.begin().await?;
    let nodes = tx.hydrated().await?;
    tx.rollback().await?;
    let (mut rooms, mut found) = (0, 0);
    for n in nodes {
        match reconcile_node(ctx, pipeline, &n.key).await {
            Ok(f) => {
                rooms += 1;
                found += f.len();
            }
            Err(e) if e.is_transient() => return Err(e),
            Err(e) => tracing::warn!(node = %n.id(), error = %e, "reconciliation failed"),
        }
    }
    // Command rooms: their widgets (the Tree, the capabilities').
    for room in ctx.state.command_rooms().await.map_err(SyncError::Other)? {
        match super::sync_command_room(ctx, &room).await {
            Ok(_) => {}
            Err(e) if e.is_transient() => return Err(e),
            Err(e) => {
                tracing::warn!(room = %room, error = %e, "command room widgets not reconciled")
            }
        }
    }
    Ok((rooms, found))
}
