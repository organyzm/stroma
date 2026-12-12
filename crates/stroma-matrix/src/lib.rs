// SPDX-License-Identifier: AGPL-3.0-or-later
//! Matrix side of Stroma: the application-service transport, the projection
//! of the graph onto Matrix spaces and rooms, adoption of existing rooms,
//! reconciliation and commands sent to @stroma in a direct message.
//!
//! Postgres is the source of truth: this crate only *projects* the graph
//! (subscriber `projection` of the change outbox) and corrects Matrix when it
//! drifts (`projection::reconcile`). Every write to the graph made from Matrix
//! (commands, adoption, a child added by hand in an adopted room) goes through
//! `stroma_actions::Pipeline`.
//!
//! Who belongs in a room and who sees what come from the authorization model
//! (stroma-authz, 04) through the [`Access`](stroma_actions::Access) port.
//!
//! Federation-ready by design: full Matrix IDs everywhere, the server of a
//! person is taken from their ID, no server name outside the configuration.
//! Encryption-ready: nothing here reads the messages of a space's room; only
//! the command rooms (person and @stroma) are read.

pub mod adopt;
pub mod dm_commands;
pub mod events;
pub mod inbound;
pub mod levels;
pub mod names;
pub mod projection;
pub mod state;
pub mod testing;
pub mod topology;
pub mod transport;

use std::sync::Arc;

use stroma_actions::CallFailure;
use stroma_graph::actions::ActionError;
use stroma_graph::ports::kinds::KindSource;
use stroma_graph::ports::store::{GraphStore, StoreError};

pub use stroma_actions;
pub use stroma_graph;
pub use transport::client::{HttpMatrix, MatrixApi, MatrixError, StateEvent};

/// What the Matrix side works with.
#[derive(Debug, Clone)]
pub struct MatrixCtx {
    pub store: Arc<dyn GraphStore>,
    pub matrix: Arc<dyn MatrixApi>,
    pub kinds: Arc<dyn KindSource>,
    pub state: Arc<dyn state::MatrixState>,
    /// Who sees what, who belongs in a room (the model of stroma-authz).
    pub access: Arc<dyn stroma_actions::Access>,
    /// Public URL of the daemon (API and widgets); no widget when `None`.
    pub public_url: Option<String>,
    /// The widgets of capabilities a room shows (stroma-08; `NoWidgets` without capabilities).
    pub widgets: Arc<dyn stroma_actions::Widgets>,
}

/// A failure while projecting, reconciling or handling an event.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error(transparent)]
    Matrix(#[from] MatrixError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Action(#[from] ActionError),
    #[error("{0}")]
    Other(String),
}

impl SyncError {
    /// Worth retrying later (homeserver or database unavailable).
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Matrix(e) => e.is_transient(),
            Self::Store(StoreError::Retry(_) | StoreError::Backend(_)) => true,
            Self::Action(ActionError::Store(StoreError::Retry(_) | StoreError::Backend(_))) => true,
            _ => false,
        }
    }
}

/// A one-line description of a failed call, for people.
pub fn describe_failure(f: &CallFailure) -> String {
    use stroma_actions::CallError;
    match &f.error {
        CallError::Rule(r) => format!("{} ({})", r, r.code()),
        CallError::Refused(r) => format!("refused: {r}"),
        CallError::Denied(r) => format!("denied: {r}"),
        e => e.to_string(),
    }
}

/// Unix time in milliseconds.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}
