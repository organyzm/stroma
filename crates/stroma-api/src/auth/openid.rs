// SPDX-License-Identifier: AGPL-3.0-or-later
//! OpenID tokens checked against the homeserver of the person.
//!
//! The token says which server issued it (`matrix_server_name`); Stroma asks
//! **that** server who it belongs to
//! (`GET /_matrix/federation/v1/openid/userinfo`) and accepts the answer only
//! if the user ID belongs to that same server. The server is found as
//! federation does: an override from the configuration (`[openid.servers]`),
//! else `/.well-known/matrix/server`, else port 8448 (SRV records are not
//! looked up). Federation-ready by design; only one server is tested yet.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use stroma_graph::UserId;

/// Why an OpenID token was not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthError(pub String);

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AuthError {}

#[async_trait]
pub trait OpenIdVerifier: Send + Sync + fmt::Debug {
    /// The user an OpenID token from `server_name` belongs to.
    async fn verify(&self, access_token: &str, server_name: &str) -> Result<UserId, AuthError>;
}

/// A server name with an explicit port, or an IP literal: no delegation.
fn is_literal(server_name: &str) -> bool {
    if server_name.starts_with('[') {
        return true;
    }
    let host = server_name.rsplit_once(':').map_or(server_name, |(h, _)| h);
    server_name.contains(':') || host.parse::<std::net::Ipv4Addr>().is_ok()
}

/// The federation base URL of `server_name`, given what its
/// `.well-known/matrix/server` says (`m.server`), if anything.
pub fn federation_base(server_name: &str, well_known: Option<&str>) -> String {
    if is_literal(server_name) {
        return format!("https://{server_name}");
    }
    match well_known.map(str::trim).filter(|s| !s.is_empty()) {
        Some(delegated) if delegated.contains(':') && !delegated.ends_with(']') => {
            format!("https://{delegated}")
        }
        Some(delegated) => format!("https://{delegated}:8448"),
        None => format!("https://{server_name}:8448"),
    }
}

/// Checks OpenID tokens over HTTPS.
#[derive(Debug, Clone)]
pub struct HttpOpenId {
    http: reqwest::Client,
    /// Server name -> base URL, from the configuration.
    servers: BTreeMap<String, String>,
}

impl HttpOpenId {
    #[allow(deprecated)] // ring: see stroma_matrix::transport::client::install_tls
    pub fn new(servers: BTreeMap<String, String>) -> Result<Self, String> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self { http, servers })
    }

    async fn base(&self, server_name: &str) -> String {
        if let Some(b) = self.servers.get(server_name) {
            return b.trim_end_matches('/').to_owned();
        }
        if is_literal(server_name) {
            return federation_base(server_name, None);
        }
        let url = format!("https://{server_name}/.well-known/matrix/server");
        let delegated = match self.http.get(&url).send().await {
            Ok(r) if r.status().is_success() => r
                .json::<Value>()
                .await
                .ok()
                .and_then(|v| v.get("m.server").and_then(Value::as_str).map(str::to_owned)),
            _ => None,
        };
        federation_base(server_name, delegated.as_deref())
    }
}

#[async_trait]
impl OpenIdVerifier for HttpOpenId {
    async fn verify(&self, access_token: &str, server_name: &str) -> Result<UserId, AuthError> {
        if access_token.is_empty() || server_name.is_empty() {
            return Err(AuthError(
                "access_token and matrix_server_name are required".into(),
            ));
        }
        let base = self.base(server_name).await;
        let res = self
            .http
            .get(format!("{base}/_matrix/federation/v1/openid/userinfo"))
            .query(&[("access_token", access_token)])
            .send()
            .await
            .map_err(|e| AuthError(format!("cannot reach {server_name}: {e}")))?;
        if !res.status().is_success() {
            return Err(AuthError(format!(
                "{server_name} does not know this token ({})",
                res.status().as_u16()
            )));
        }
        let v: Value = res
            .json()
            .await
            .map_err(|e| AuthError(format!("bad answer from {server_name}: {e}")))?;
        let sub = v.get("sub").and_then(Value::as_str).unwrap_or_default();
        check_sub(sub, server_name)
    }
}

/// The user ID answered must belong to the server that was asked.
pub fn check_sub(sub: &str, server_name: &str) -> Result<UserId, AuthError> {
    let user = UserId::parse(sub).map_err(|e| AuthError(e.to_string()))?;
    if user.server_name() != server_name {
        return Err(AuthError(format!(
            "{server_name} answered for {user}, a user of another server"
        )));
    }
    Ok(user)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_are_found_as_federation_does() {
        assert_eq!(
            federation_base("example.org", None),
            "https://example.org:8448"
        );
        assert_eq!(
            federation_base("example.org", Some("matrix.example.org")),
            "https://matrix.example.org:8448"
        );
        assert_eq!(
            federation_base("example.org", Some("matrix.example.org:443")),
            "https://matrix.example.org:443"
        );
        assert_eq!(
            federation_base("example.org:8000", Some("x")),
            "https://example.org:8000"
        );
        assert_eq!(federation_base("10.0.0.1", None), "https://10.0.0.1");
        assert_eq!(federation_base("[::1]:8448", None), "https://[::1]:8448");
    }

    #[test]
    fn a_server_only_answers_for_its_own_users() {
        assert_eq!(
            check_sub("@alice:other.example", "other.example")
                .unwrap()
                .as_str(),
            "@alice:other.example"
        );
        assert!(check_sub("@alice:evil.example", "other.example").is_err());
        assert!(check_sub("alice", "other.example").is_err());
    }
}
