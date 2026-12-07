// SPDX-License-Identifier: AGPL-3.0-or-later
//! HTTP API of Stroma, under `/_stroma/v0`.
//!
//! People authenticate with a Matrix OpenID token verified against **their own**
//! homeserver (taken from their user ID), not only the local one.
//!
//! Filled by chantier stroma-03 (see `docs/architecture.md`).

pub use stroma_actions;
pub use stroma_graph;

/// Path prefix of the versioned HTTP API.
pub const API_PREFIX: &str = "/_stroma/v0";

#[cfg(test)]
mod tests {
    #[test]
    fn api_prefix_is_versioned() {
        assert!(super::API_PREFIX.ends_with("/v0"));
    }
}
