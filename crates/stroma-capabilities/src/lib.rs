// SPDX-License-Identifier: AGPL-3.0-or-later
//! Capabilities: actions on the outside world, written by a developer in any
//! language as an HTTP service and declared by a manifest (`capability.toml`).
//!
//! - [`manifest`]: the manifest (actions, input schemas, the permission each
//!   requires, approval, the account it uses, `reads`, `subscribe`, `calls`).
//! - [`registry`]: the capabilities the daemon loaded; their actions join the
//!   one catalog of `stroma-actions` (same pipeline as `space.*`).
//! - [`executor`]: the HTTP executor (signed call, call ID as idempotency key,
//!   the account's secrets opened only to be sent) and [`mgmt`], the executor
//!   of `capability.enable`, `capability.disable`, `capability.copy` (the same
//!   installation on another space, its account sealed again), `account.set`,
//!   `account.connect` and `account.disconnect`.
//! - [`gate`]: a capability runs only where it is enabled (on the node or
//!   above); one that reads messages is refused in an encrypted room.
//! - [`impacts`]: the `secrets` impacts of a preview (which account a call
//!   would use; never a value).
//! - [`relay`]: changes of the graph relayed to subscribed capabilities by
//!   signed webhooks.
//! - [`widgets`]: the widgets of capabilities, in the rooms of the spaces
//!   where they are enabled and in the command centers (stroma-08).
//! - [`api`]: `/_stroma/v0/capabilities`, `/_stroma/v0/accounts` (OAuth
//!   connection of per-user accounts).
//!
//! Secrets are sealed in Postgres ([`seal`]), never readable back, never
//! journaled (write-only fields of the action schemas), never in a Matrix
//! message.

pub mod api;
pub mod defaults;
pub mod executor;
pub mod gate;
pub mod impacts;
pub mod manifest;
pub mod mgmt;
pub mod oauth;
pub mod registry;
pub mod relay;
pub mod resolve;
pub mod seal;
pub mod sign;
pub mod store;
pub mod widgets;

pub use defaults::KindCapabilities;
pub use executor::HttpExecutor;
pub use gate::CapabilityGate;
pub use impacts::SecretsImpacts;
pub use manifest::{AccountKind, ActionDecl, ApprovalDecl, Manifest, ManifestError};
pub use mgmt::{CapabilitiesExecutor, EXECUTOR as MGMT_EXECUTOR};
pub use oauth::{HttpOAuth, OAuthClient, OAuthProvider};
pub use registry::{Registry, Service};
pub use relay::Relay;
pub use seal::Sealer;
pub use sign::Signer;
pub use store::{CapStore, Install, MemCapStore, PgCapStore, SealedAccount, SecretScope};
pub use widgets::CapabilityWidgets;

/// An HTTP client (rustls with the ring provider, installed once).
#[allow(deprecated)] // ring: see stroma_matrix::transport::client::install_tls
pub(crate) fn http_client() -> reqwest::Client {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::new()
}

/// The instance of a capability when a call names none.
pub const DEFAULT_INSTANCE: &str = "default";
