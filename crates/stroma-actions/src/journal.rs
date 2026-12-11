// SPDX-License-Identifier: AGPL-3.0-or-later
//! Journal of every call: one entry per call, whatever its outcome. A call
//! that changes the graph is journaled in the same transaction as its
//! changes; any other outcome (rejected, refused, denied, held, failed) in a
//! short transaction of its own.

use serde_json::Value;
use stroma_graph::Actor;
use stroma_graph::ports::store::{CallStatus, GraphStore, JournalEntry, StoreError};

pub fn entry(
    call_id: &str,
    action: &str,
    actor: &Actor,
    input: &Value,
    at_ms: i64,
) -> JournalEntry {
    JournalEntry {
        call_id: call_id.to_owned(),
        action: action.to_owned(),
        actor: actor.clone(),
        input: input.clone(),
        status: CallStatus::Done,
        reason: None,
        output: None,
        at_ms,
        parent_call: None,
    }
}

/// Writes `entry` in a transaction of its own.
pub async fn record(store: &dyn GraphStore, entry: &JournalEntry) -> Result<(), StoreError> {
    let mut tx = store.begin().await?;
    tx.journal(entry).await?;
    tx.commit().await
}
