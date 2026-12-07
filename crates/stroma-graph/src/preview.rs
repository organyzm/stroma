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

/// A full preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    pub structure: StructurePreview,
    pub impacts: Vec<Impact>,
}
