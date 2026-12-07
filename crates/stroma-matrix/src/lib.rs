// SPDX-License-Identifier: AGPL-3.0-or-later
//! Matrix side of Stroma: the application-service transport, the projection
//! of the graph onto Matrix spaces and rooms, adoption of existing rooms,
//! reconciliation and commands sent to @stroma in a direct message.
//!
//! Federation-ready by design: full Matrix IDs everywhere, the server of a
//! person is taken from their ID, no server name outside the configuration.
//!
//! Filled by chantier stroma-03 (see `docs/architecture.md`).

pub use stroma_actions;
pub use stroma_graph;
