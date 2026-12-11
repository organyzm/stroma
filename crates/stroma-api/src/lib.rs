// SPDX-License-Identifier: AGPL-3.0-or-later
//! HTTP API of Stroma, under `/_stroma/v1` (stroma-09: the stable version;
//! `/_stroma/v0` stays as an alias of the same routes while the widgets use it).
//!
//! - `POST /login/openid`: a Matrix OpenID token, checked against the
//!   person's **own** homeserver, exchanged for a session token.
//! - `GET /whoami`, `GET /kinds`, `GET /actions` (the catalog).
//! - `GET /nodes/{ref}`, `GET /tree?root=&cursor=&limit=` (paginated).
//! - `POST /actions/{name}` (body: the input) runs an action through the
//!   single write path; `POST /preview/{name}` previews it.
//! - `GET /search`, `GET /approvals`, `GET /calls` (stroma-09): search in the
//!   visible tree, the calls one may decide, one's own journal.
//! - `GET /openapi.json`; `GET /widgets/tree/…` serves the "Tree" widget,
//!   `GET /widgets/sdk/…` the widget SDK (`@matrix-stroma/widget-sdk`, stroma-08).
//! - [`cors`]: cross-origin calls from the widgets of capabilities.
//!
//! Every write goes through `stroma_actions::Pipeline` with the actor of the
//! session. Reading is filtered by what the person may `view` (stroma-authz).

pub mod auth;
pub mod cors;
pub mod openapi;
pub mod routes;
pub mod widgets;

use std::sync::Arc;

use axum::Router;
use stroma_actions::Pipeline;
use stroma_graph::ports::kinds::KindSource;
use stroma_graph::ports::store::GraphStore;

pub use auth::Sessions;
pub use auth::openid::{AuthError, HttpOpenId, OpenIdVerifier};
pub use stroma_actions;
pub use stroma_graph;

/// Path prefix of the versioned HTTP API (the current, stable version).
pub const API_PREFIX: &str = "/_stroma/v1";

/// The first version's prefix: an alias of the same routes, kept while the
/// widgets (their URLs in the rooms) use it.
pub const API_V0: &str = "/_stroma/v0";

/// Version of the API described by `openapi.json`.
pub const API_VERSION: &str = "1";

/// Routes written relative to the API (`/actions/{name}`…), served under
/// every prefix: `/_stroma/v1` and its alias `/_stroma/v0`.
pub fn versioned(routes: Router) -> Router {
    Router::new()
        .nest(API_PREFIX, routes.clone())
        .nest(API_V0, routes)
}

/// What the API works with.
#[derive(Debug, Clone)]
pub struct ApiState {
    pub pipeline: Arc<Pipeline>,
    pub store: Arc<dyn GraphStore>,
    pub kinds: Arc<dyn KindSource>,
    pub sessions: Sessions,
    pub verifier: Arc<dyn OpenIdVerifier>,
    /// Server name put in the `via` of matrix.to links.
    pub via: String,
    /// Who sees what (the tree and nodes are filtered by `view`).
    pub access: Arc<dyn stroma_actions::Access>,
    /// Which accounts are agents: their sessions carry the kind `agent`
    /// (their own rights; an agent acts for a person through MCP).
    pub agents: Arc<dyn stroma_actions::Agents>,
    /// Packages of received actions (`action.create`); `None`: none taken.
    pub packages: Option<Arc<dyn stroma_graph::ports::packages::PackageStore>>,
    /// The origin the widgets of received actions are served from (`[widgets] origin`),
    /// never the API's; `None`: they are not served.
    pub widgets_origin: Option<String>,
}

/// The API's routes, to merge into the daemon's router.
pub fn router(state: ApiState) -> Router {
    routes::router(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_is_versioned() {
        assert_eq!(API_PREFIX, "/_stroma/v1");
        assert_eq!(API_V0, "/_stroma/v0");
    }
}
