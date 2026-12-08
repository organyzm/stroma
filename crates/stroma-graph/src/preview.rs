// SPDX-License-Identifier: AGPL-3.0-or-later
//! Preview of an action: `{ structure, impacts[] }`.
//!
//! The structure part is exact: the action is run in a transaction that is
//! rolled back, and the changes it would publish are returned. Impacts
//! (who gains or loses access, which capability or account follows) come
//! from an [`ImpactProvider`](crate::ports::impacts::ImpactProvider), empty
//! in v0 and filled by stroma-authz (04) and stroma-capabilities (07).

use serde::{Deserialize, Serialize};

use crate::change::ChangeEvent;
use crate::ids::NodeId;
use crate::ports::impacts::Impact;

/// What the action does to the tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructurePreview {
    pub action: String,
    pub node: Option<NodeId>,
    pub changes: Vec<ChangeEvent>,
}

/// What the Gate would say (stroma-06): an action that needs an approval is
/// suspended, and these people are asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatePreview {
    /// `allow`, `deny` or `hold`.
    pub decision: String,
    pub reason: Option<String>,
    /// For `hold`: who may decide (`manage`, or a person) and who would be
    /// asked (full Matrix IDs).
    pub approver: Option<String>,
    #[serde(default)]
    pub approvers: Vec<String>,
}

/// A full preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    pub structure: StructurePreview,
    pub impacts: Vec<Impact>,
    /// Absent when the Gate lets the call run at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<GatePreview>,
}
