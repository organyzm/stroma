// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the catalog knows of an action.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use stroma_graph::KindName;

/// Which executor runs an action: `builtin`, or a capability's name (07).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ExecutorRef(pub String);

impl ExecutorRef {
    pub const BUILTIN: &'static str = "builtin";

    pub fn builtin() -> Self {
        Self(Self::BUILTIN.to_owned())
    }
}

/// A field of the input that names a node, the node's role in the call and
/// the permission the Authorizer is asked for on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetSpec {
    pub role: String,
    pub field: String,
    pub permission: String,
}

/// An action of the catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionDescriptor {
    /// e.g. `space.move`, `github.createIssue`.
    pub name: String,
    pub version: u32,
    pub summary: String,
    /// JSON Schema of the input (draft 2020-12).
    pub input_schema: Value,
    pub targets: Vec<TargetSpec>,
    pub mutates: bool,
    /// Kinds of the main target this action is offered in; `None`: any.
    pub kinds: Option<Vec<KindName>>,
    pub executor: ExecutorRef,
    /// The output is given to the caller only (`x-stroma.output = "private"`):
    /// never journaled, never written to Matrix, never kept while waiting.
    #[serde(default)]
    pub private_output: bool,
}

/// The `x-stroma` member of an action schema.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SchemaMeta {
    pub version: u32,
    #[serde(default)]
    pub mutates: bool,
    #[serde(default)]
    pub targets: Vec<TargetSpec>,
    #[serde(default)]
    pub kinds: Option<Vec<KindName>>,
    /// `journal` (default) or `private`.
    #[serde(default)]
    pub output: Option<String>,
}
