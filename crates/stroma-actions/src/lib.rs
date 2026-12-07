// SPDX-License-Identifier: AGPL-3.0-or-later
//! The single write path of Stroma.
//!
//! Every action, built-in (`space.*`, `member.*`, …) or from a capability,
//! goes through the same pipeline: catalog → input schema → kinds →
//! Authorizer → Gate (Allow | Deny | Hold) → executor → journal and change outbox.
//!
//! Filled by chantier stroma-03 (see `docs/architecture.md`).

pub use stroma_graph;
pub use stroma_store;
