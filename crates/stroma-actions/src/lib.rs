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
pub mod descriptor;
pub mod executor;
pub mod journal;
pub mod pipeline;
pub mod ports;

pub use catalog::{Catalog, CatalogError};
pub use descriptor::{ActionDescriptor, ExecutorRef, TargetSpec};
pub use executor::{
    BuiltinExecutor, ExecCall, ExecError, ExecMode, ExecOutput, Executor, RandomKeys,
};
pub use pipeline::{CallError, CallFailure, CallOutcome, CallRequest, Pipeline, PipelineBuilder};
pub use ports::access::{Access, AccessError, Audience, Explanation, OpenAccess};
pub use ports::authorizer::{Authorizer, AuthzDecision, AuthzRequest, AuthzTarget, PermitAll};
pub use ports::gate::{Gate, GateDecision, GateRequest, OpenGate};
pub use stroma_graph;
