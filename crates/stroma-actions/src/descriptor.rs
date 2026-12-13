// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the catalog knows of an action.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use stroma_graph::KindName;

pub use crate::manifest::{ApprovalSpec, Category, ExecutorKind, Step};

/// Which executor runs an action: `builtin`, a crate's own (`authz`…), or a capability's name (07).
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
    /// The word that launches it in a command center (`!create`).
    #[serde(default)]
    pub command: Option<String>,
    /// Other words for it.
    #[serde(default)]
    pub aliases: Vec<String>,
    /// Its name for people (`Move a space`), in messages and widgets.
    #[serde(default)]
    pub label: Option<String>,
    /// What Stroma says once it is done (`{node} moved under {to}.`).
    #[serde(default)]
    pub done: Option<String>,
    /// Former names, still accepted (`capability.enable` for `action.enable`).
    #[serde(default)]
    pub former_ids: Vec<String>,
    #[serde(default)]
    pub category: Category,
    /// Journaled when it succeeds (false only for actions that change nothing: reads).
    #[serde(default = "yes")]
    pub journal: bool,
    /// What runs it, as its manifest says (`builtin`, `http`, `actions`).
    #[serde(default)]
    pub kind: ExecutorKind,
    /// Shipped by Stroma (`actions/stroma/`): neither revocable nor editable.
    #[serde(default)]
    pub socle: bool,
    /// Positional words of its command (`["kind", "name..."]`).
    #[serde(default)]
    pub args: Vec<String>,
    /// Keywords of its command (`under <x>` sets `parent`).
    #[serde(default)]
    pub keywords: BTreeMap<String, String>,
    /// Actions it calls.
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// The capability that serves it (`executor = "http"`).
    #[serde(default)]
    pub service: Option<String>,
    /// Its steps (`executor = "actions"`).
    #[serde(default)]
    pub steps: Vec<Step>,
    /// The approval it waits for, as its manifest declares it (the model's rule wins).
    #[serde(default)]
    pub approval: Option<ApprovalSpec>,
    /// Only from a checked device (added to the model's `device:`).
    #[serde(default)]
    pub device: bool,
    /// Its widget's page in its folder.
    #[serde(default)]
    pub widget: Option<String>,
}

fn yes() -> bool {
    true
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
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub done: Option<String>,
    #[serde(default)]
    pub former_ids: Vec<String>,
    #[serde(default)]
    pub category: Option<Category>,
    #[serde(default)]
    pub journal: Option<bool>,
    #[serde(default)]
    pub executor: Option<ExecutorKind>,
    #[serde(default)]
    pub socle: bool,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub keywords: BTreeMap<String, String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub steps: Vec<Step>,
    #[serde(default)]
    pub service: Option<String>,
    #[serde(default)]
    pub approval: Option<ApprovalSpec>,
    #[serde(default)]
    pub device: bool,
    #[serde(default)]
    pub widget: Option<String>,
}
