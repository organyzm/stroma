// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stroma domain model: the tree of spaces.
//!
//! Pure domain code: no I/O, no Matrix, no database, and no dependency on any
//! other `stroma-*` crate (checked in CI by `ci/check-deps.py`). The storage
//! and transport crates plug into the ports this crate defines.
//!
//! Filled by chantier stroma-03 (see `docs/architecture.md`).

pub mod ns;
