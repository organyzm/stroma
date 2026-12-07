// SPDX-License-Identifier: AGPL-3.0-or-later
//! Impacts of an action beyond the structure, shown in its preview.
//! Insertion point, empty in v0: stroma-authz (04) adds who gains or loses
//! access, stroma-capabilities (07) which capabilities and accounts follow.

use std::fmt;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::actor::Actor;
use crate::preview::StructurePreview;

/// One impact, e.g. `{ kind: "access.lost", summary: "Tom loses access", subjects: ["@tom:acme.example"] }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Impact {
    pub kind: String,
    pub summary: String,
    #[serde(default)]
    pub subjects: Vec<String>,
}

#[async_trait]
pub trait ImpactProvider: Send + Sync + fmt::Debug {
    async fn impacts(&self, actor: &Actor, structure: &StructurePreview) -> Vec<Impact>;
}

/// v0: no impact beyond the structure.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoImpacts;

#[async_trait]
impl ImpactProvider for NoImpacts {
    async fn impacts(&self, _actor: &Actor, _structure: &StructurePreview) -> Vec<Impact> {
        Vec::new()
    }
}
