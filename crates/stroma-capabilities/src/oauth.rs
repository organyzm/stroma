// SPDX-License-Identifier: AGPL-3.0-or-later
//! Per-user accounts connected by OAuth 2 (authorization code): Stroma sends the
//! person to the provider (`authorize_url`, with a one-use `state` bound to them),
//! the provider sends them back to `/_stroma/v0/accounts/callback`, Stroma exchanges
//! the code at `token_url` and keeps what the provider answered as the person's sealed
//! account of that capability (`account.connect`, through the write path). The client
//! secret comes from the daemon's configuration. Behind a trait: a provider with
//! another flow implements [`OAuthProvider`].

use std::fmt;

use async_trait::async_trait;
use serde_json::Value;

#[async_trait]
pub trait OAuthProvider: Send + Sync + fmt::Debug {
    /// Where to send the person.
    fn authorize_url(&self, state: &str, redirect_uri: &str) -> String;
    /// The account's fields for a code (access token, refresh token…), as strings.
    async fn exchange(
        &self,
        code: &str,
        redirect_uri: &str,
    ) -> Result<serde_json::Map<String, Value>, String>;
}

/// A provider's endpoints and client.
#[derive(Clone)]
pub struct OAuthClient {
    pub authorize_url: String,
    pub token_url: String,
    pub client_id: String,
    pub client_secret: String,
    pub scopes: Vec<String>,
}

impl fmt::Debug for OAuthClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthClient")
            .field("authorize_url", &self.authorize_url)
            .field("token_url", &self.token_url)
            .field("client_id", &self.client_id)
            .field("scopes", &self.scopes)
            .finish_non_exhaustive()
    }
}

/// The standard authorization-code flow over HTTP.
#[derive(Debug, Clone)]
pub struct HttpOAuth {
    client: OAuthClient,
    http: reqwest::Client,
}

impl HttpOAuth {
    pub fn new(client: OAuthClient) -> Self {
        Self {
            client,
            http: crate::http_client(),
        }
    }
}

#[async_trait]
impl OAuthProvider for HttpOAuth {
    fn authorize_url(&self, state: &str, redirect_uri: &str) -> String {
        let scope = self.client.scopes.join(" ");
        let params = [
            ("response_type", "code"),
            ("client_id", self.client.client_id.as_str()),
            ("redirect_uri", redirect_uri),
            ("state", state),
            ("scope", scope.as_str()),
        ];
        match reqwest::Url::parse_with_params(&self.client.authorize_url, params) {
            Ok(u) => u.to_string(),
            Err(_) => self.client.authorize_url.clone(),
        }
    }

    async fn exchange(
        &self,
        code: &str,
        redirect_uri: &str,
    ) -> Result<serde_json::Map<String, Value>, String> {
        let res = self
            .http
            .post(&self.client.token_url)
            .timeout(std::time::Duration::from_secs(20))
            .header("accept", "application/json")
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", redirect_uri),
                ("client_id", self.client.client_id.as_str()),
                ("client_secret", self.client.client_secret.as_str()),
            ])
            .send()
            .await
            .map_err(|e| format!("token endpoint unreachable: {e}"))?;
        let status = res.status();
        let body: Value = res
            .json()
            .await
            .map_err(|_| format!("token endpoint answered {status} without JSON"))?;
        if !status.is_success() {
            return Err(format!(
                "token endpoint answered {status}: {}",
                body.get("error").and_then(Value::as_str).unwrap_or("?")
            ));
        }
        let obj = body
            .as_object()
            .ok_or("token endpoint answered no object")?;
        if !obj.contains_key("access_token") {
            return Err("token endpoint answered no access_token".into());
        }
        // Keep strings only (numbers such as expires_in become strings).
        Ok(obj
            .iter()
            .filter_map(|(k, v)| match v {
                Value::String(s) => Some((k.clone(), Value::String(s.clone()))),
                Value::Number(n) => Some((k.clone(), Value::String(n.to_string()))),
                _ => None,
            })
            .collect())
    }
}
