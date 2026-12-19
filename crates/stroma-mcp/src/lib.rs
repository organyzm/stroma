// SPDX-License-Identifier: AGPL-3.0-or-later
//! Agents (stroma-10): an AI agent acts for a Matrix user, never beyond that
//! user's rights nor what they delegated.
//!
//! - [`agents`]: which accounts are agents (Stroma's namespace
//!   `@stroma_agent_*`, accounts registered with `agent.register`, and the
//!   configuration's `[agents] users`, the fallback of stroma-06);
//! - [`delegation`]: `delegation.grant` (from the person's own verified device),
//!   `delegation.revoke`, `agent.register`, `agent.unregister`, and the actions
//!   never offered to an agent;
//! - [`mandate`]: the account mandate (`[agents.mandate]`): called from a private
//!   place of a person's own root, a node's own agent acts with all her rights;
//! - [`gate`]: the delegation Gate, outermost in the write path: within the
//!   delegation the model decides, outside it the call waits for the person's
//!   approval, without a live delegation it is refused;
//! - [`oauth`]: OAuth 2.1 for MCP clients (protected resource metadata, an
//!   authorization server with PKCE, MAS for local accounts, any homeserver by
//!   its SSO and an OpenID check, token exchange of an OpenID token);
//! - [`routes`]: `GET /_stroma/v1/delegations`, the delegations an account
//!   gave and received (stroma-12);
//! - [`server`] and [`tools`]: the MCP server on `/_stroma/mcp` (streamable
//!   HTTP), its tools generated from the catalog and the OpenAPI description,
//!   every call through `/_stroma/v1` and the single write path.

pub mod agents;
pub mod delegation;
pub mod gate;
pub mod mandate;
pub mod oauth;
pub mod routes;
pub mod server;
pub mod store;
pub mod tools;
pub mod util;

use axum::Router;

pub use agents::AgentDirectory;
pub use delegation::{Delegation, DelegationExecutor, never_for_agents, with_secrets};
pub use gate::DelegationGate;
pub use mandate::{AGENT_MANDATE, Mandate, MandateConfig, MandateState, is_mandate};
pub use oauth::{MCP_PATH, MasConfig, OAUTH_PATH, OAuth, OAuthConfig};
pub use server::McpServer;
pub use store::{McpStore, MemMcpStore, PgMcpStore};
pub use tools::{Resource, Tools};

/// The routes of MCP: the server, its OAuth metadata and authorization server.
pub fn router(server: McpServer) -> Router {
    oauth::router(server.tools.oauth.clone()).merge(server::router(server))
}
