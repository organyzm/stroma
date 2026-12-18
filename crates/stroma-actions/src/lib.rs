// SPDX-License-Identifier: AGPL-3.0-or-later
//! The single write path of Stroma.
//!
//! Every action, built-in (`space.*`, later `member.*`, …) or from a
//! capability, goes through the same [`Pipeline`]: catalog → input schema →
//! kinds → [`Authorizer`] → [`Gate`] (Allow | Deny | Hold) → [`Executor`] →
//! journal and change outbox.
//!
//! Insertion points, replaced later without touching this crate: the
//! Authorizer (Matrix power levels in stroma-matrix, then stroma-authz), the
//! Gate (always Allow in v0, approval in stroma-approval), the
//! ImpactProvider of previews (none in v0), and executors (built-in here,
//! HTTP in stroma-capabilities). The daemon chooses them in `wiring.rs`.

pub mod catalog;
pub mod composed;
pub mod descriptor;
pub mod executor;
pub mod held;
pub mod journal;
pub mod manifest;
pub mod pipeline;
pub mod ports;
pub mod reads;
pub mod received;
pub mod say;

pub use catalog::{Catalog, CatalogError};
pub use descriptor::{ActionDescriptor, ExecutorRef, TargetSpec};
pub use executor::{
    BuiltinExecutor, ExecCall, ExecError, ExecMode, ExecOutput, Executor, RandomKeys,
};
pub use held::{APPROVAL_DECIDE, CORE_EXECUTOR, Decider, Decision, HeldError};
pub use manifest::{ActionManifest, ApprovalSpec, Category, ExecutorKind, ManifestError, Step};
pub use pipeline::{
    CallError, CallFailure, CallOutcome, CallRequest, Clock, Pipeline, PipelineBuilder, SystemClock,
};
pub use ports::access::{Access, AccessError, Audience, Explanation, OpenAccess};
pub use ports::agents::{Agents, NoAgents};
pub use ports::authorizer::{Authorizer, AuthzDecision, AuthzRequest, AuthzTarget, PermitAll};
pub use ports::gate::{Gate, GateDecision, GateRequest, Hold, OpenGate};
pub use ports::names::{Names, NoNames, person_name};
pub use ports::widgets::{CAPABILITY_WIDGET_PREFIX, NoWidgets, WidgetSpec, Widgets};
pub use stroma_graph;
pub use stroma_graph::ports::standing::{MemStandings, Standings};

/// Actions renamed since they were first published: (former name, current name).
/// The catalog resolves the former names (their manifests' `former_ids`); models,
/// approval rules and delegations written with them keep applying.
pub const RENAMED: [(&str, &str); 3] = [
    ("action.enable", "capability.enable"),
    ("action.disable", "capability.disable"),
    ("action.copy", "capability.copy"),
];

/// The former names of action `name`.
pub fn former_names(name: &str) -> impl Iterator<Item = &'static str> + '_ {
    RENAMED
        .iter()
        .filter(move |(_, now)| *now == name)
        .map(|(former, _)| *former)
}
