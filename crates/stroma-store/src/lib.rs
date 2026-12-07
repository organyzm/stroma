// SPDX-License-Identifier: AGPL-3.0-or-later
//! Postgres storage for the Stroma graph: nodes, edges, ancestors table,
//! slug history, kind sets and the change outbox.
//!
//! Postgres is the source of truth; Matrix is a projection of it.
//! Depends only on `stroma-graph` (checked in CI by `ci/check-deps.py`).
//!
//! Filled by chantier stroma-03 (see `docs/architecture.md`).

pub use stroma_graph;
