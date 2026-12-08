// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the Matrix side keeps besides the graph: the command rooms (a person
//! and @stroma in a direct message) and the findings of reconciliation.
//! Postgres in the daemon; [`MemMatrixState`] for tests.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use stroma_graph::{NodeKey, RoomId, UserId};

/// What reconciliation did about a difference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// @stroma corrected it.
    Fixed,
    /// @stroma may not correct it (an adopted room): reported only.
    Reported,
}

impl Outcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Reported => "reported",
        }
    }
}

/// One difference between the graph and a room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub room_id: RoomId,
    pub node: Option<NodeKey>,
    /// Stable code, e.g. `node_state`, `power_levels`, `space_child`.
    pub finding: String,
    pub detail: String,
    pub outcome: Outcome,
}

#[async_trait]
pub trait MatrixState: Send + Sync + fmt::Debug {
    /// The person a command room belongs to.
    async fn command_room(&self, room: &RoomId) -> Result<Option<UserId>, String>;
    async fn set_command_room(&self, room: &RoomId, user: &UserId) -> Result<(), String>;
    /// The command rooms of a person.
    async fn command_rooms_of(&self, user: &UserId) -> Result<Vec<RoomId>, String>;
    /// Every command room (their widgets are reconciled too).
    async fn command_rooms(&self) -> Result<Vec<RoomId>, String>;
    async fn record_finding(&self, finding: &Finding) -> Result<(), String>;
}

/// In memory, for tests.
#[derive(Debug, Clone, Default)]
pub struct MemMatrixState {
    inner: Arc<Mutex<MemInner>>,
}

#[derive(Debug, Default)]
struct MemInner {
    rooms: BTreeMap<RoomId, UserId>,
    findings: Vec<Finding>,
}

impl MemMatrixState {
    pub fn findings(&self) -> Vec<Finding> {
        self.inner
            .lock()
            .map(|m| m.findings.clone())
            .unwrap_or_default()
    }
}

#[async_trait]
impl MatrixState for MemMatrixState {
    async fn command_room(&self, room: &RoomId) -> Result<Option<UserId>, String> {
        Ok(self
            .inner
            .lock()
            .map_err(|e| e.to_string())?
            .rooms
            .get(room)
            .cloned())
    }

    async fn set_command_room(&self, room: &RoomId, user: &UserId) -> Result<(), String> {
        self.inner
            .lock()
            .map_err(|e| e.to_string())?
            .rooms
            .insert(room.clone(), user.clone());
        Ok(())
    }

    async fn command_rooms_of(&self, user: &UserId) -> Result<Vec<RoomId>, String> {
        Ok(self
            .inner
            .lock()
            .map_err(|e| e.to_string())?
            .rooms
            .iter()
            .filter(|(_, u)| *u == user)
            .map(|(r, _)| r.clone())
            .collect())
    }

    async fn command_rooms(&self) -> Result<Vec<RoomId>, String> {
        Ok(self
            .inner
            .lock()
            .map_err(|e| e.to_string())?
            .rooms
            .keys()
            .cloned()
            .collect())
    }

    async fn record_finding(&self, finding: &Finding) -> Result<(), String> {
        self.inner
            .lock()
            .map_err(|e| e.to_string())?
            .findings
            .push(finding.clone());
        Ok(())
    }
}
