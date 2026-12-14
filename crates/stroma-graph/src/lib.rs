// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stroma domain model: the tree of spaces.
//!
//! Pure domain code: no network, no database, and no dependency on any other
//! `stroma-*` crate (checked in CI by `ci/check-deps.py`). Storage and
//! transport plug into the ports of [`ports`]:
//!
//! - [`ports::store::GraphStore`]: transactions over nodes, edges, the
//!   ancestors table, the change outbox and the call journal (Postgres in
//!   `stroma-store`, [`mem::MemStore`] for tests);
//! - [`ports::kinds::KindSource`]: the active kind set;
//! - [`ports::impacts::ImpactProvider`]: what a change does beyond the
//!   structure (empty in v0).
//!
//! The built-in `space.*` actions live in [`actions`]; they are only ever run
//! through the single write path of `stroma-actions`.

pub mod actions;
pub mod actor;
pub mod ancestors;
pub mod change;
pub mod ids;
pub mod import;
pub mod kinds;
pub mod mem;
pub mod node;
pub mod ns;
pub mod operator;
pub mod ports;
pub mod preview;
pub mod rules;

pub use actor::{Actor, ActorKind, IdentityTrust, Proof, UserId};
pub use change::{CHANGE_FORMAT_VERSION, Change, ChangeEvent};
pub use ids::{IdError, NodeId, NodeKey, NodeRef, Resolved, Slug, SlugMatch};
pub use kinds::{HydratePolicy, KindDef, KindSet, KindsError, RoomType};
pub use node::{Hydration, KindName, Node, RoomId, RoomOrigin};
pub use rules::RuleViolation;
