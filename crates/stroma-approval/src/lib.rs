// SPDX-License-Identifier: AGPL-3.0-or-later
//! Human approval (stroma-06): the first flow.
//!
//! The core (stroma-actions) keeps a held call and its invariants: who may
//! decide, from which device, until when, and that it runs once. This crate
//! adds what can be replaced without touching that security:
//!
//! - [`ApprovalGate`]: the Gate that answers Hold for the actions the model
//!   lists under `approvals:` (`{ by: manage }`, `{ by: self, when: agent }`);
//!   whoever already holds `by` (a person, never an agent) runs at once;
//! - [`flow`]: the minimal flow format (`schemas/flows/flow.v1.schema.json`):
//!   a trigger (a call held, a call settled, a change of the graph) and steps
//!   (solicit, wait, remind, notify, expire, cancel), with delays;
//! - [`Runner`]: runs the flows of held calls; the default flow
//!   (`stroma/default/approval`, `models/flows/approval.yaml`) asks the
//!   holders of `by` in their Impulse rooms, reminds them after 48 h
//!   and expires the call after 7 days.
//!
//! - [`access`]: `access.request` (stroma-08), a person asks the holders of
//!   `grant` for a right (a widget in read-only); Stroma tells them, grants nothing.
//!
//! A flow orchestrates; it never decides. A decision is the action
//! `approval.decide`, from a person's verified device (stroma-requests); a flow
//! that names a decision step is refused by the core (`Decider::Flow`), and the
//! attempt is recorded. No general flow engine here: stroma-flows will open the
//! format to developers.

pub mod access;
pub mod flow;
pub mod gate;
pub mod rules;
pub mod runner;

pub use access::AccessRequestExecutor;
pub use flow::{Flow, FlowError, Flows, Step};
pub use gate::{ApprovalGate, StandingGate};
pub use rules::{By, Policy, Rule, Rules, When};
pub use runner::{Notifier, Report, Runner};
