// SPDX-License-Identifier: AGPL-3.0-or-later
//! A small OpenFGA HTTP client: the model, writes by batch, checks, reads.

use std::collections::BTreeSet;
use std::fmt;
use std::time::Duration;

use serde_json::{Value, json};

use crate::tuple::Tuple;

/// Tuples per write request (OpenFGA's default limit: writes and deletes together).
pub const BATCH: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("openfga: {0}")]
pub struct FgaError(pub String);

/// Where OpenFGA is.
#[derive(Clone)]
pub struct FgaConfig {
    pub api_url: String,
    pub store_id: String,
    /// When unset, the daemon writes the compiled model (once per change).
    pub model_id: Option<String>,
    pub token: Option<String>,
}

impl fmt::Debug for FgaConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FgaConfig")
            .field("api_url", &self.api_url)
            .field("store_id", &self.store_id)
            .field("model_id", &self.model_id)
            .field("token", &self.token.as_ref().map(|_| "***"))
            .finish()
    }
}

/// The client, bound to one store and (once known) one model.
#[derive(Clone)]
pub struct Fga {
    http: reqwest::Client,
    config: FgaConfig,
    model_id: std::sync::Arc<std::sync::RwLock<Option<String>>>,
}

impl fmt::Debug for Fga {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Fga").field("config", &self.config).finish()
    }
}

fn tuple_key(t: &Tuple) -> Value {
    json!({ "user": t.subject, "relation": t.relation, "object": t.object })
}

impl Fga {
    pub fn new(config: FgaConfig) -> Result<Self, FgaError> {
        // reqwest is built without a TLS provider: the same one as the Matrix client.
        stroma_matrix::transport::client::install_tls();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| FgaError(e.to_string()))?;
        let model_id = std::sync::Arc::new(std::sync::RwLock::new(config.model_id.clone()));
        Ok(Self {
            http,
            config,
            model_id,
        })
    }

    pub fn store_id(&self) -> &str {
        &self.config.store_id
    }

    pub fn model_id(&self) -> Option<String> {
        self.model_id
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn set_model_id(&self, id: String) {
        *self
            .model_id
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(id);
    }

    fn url(&self, path: &str) -> String {
        format!(
            "{}/stores/{}{path}",
            self.config.api_url.trim_end_matches('/'),
            self.config.store_id
        )
    }

    async fn post(&self, url: String, body: Value) -> Result<Value, FgaError> {
        let mut req = self.http.post(&url).json(&body);
        if let Some(t) = &self.config.token {
            req = req.bearer_auth(t);
        }
        let res = req.send().await.map_err(|e| FgaError(e.to_string()))?;
        let status = res.status();
        let text = res.text().await.map_err(|e| FgaError(e.to_string()))?;
        if !status.is_success() {
            return Err(FgaError(format!(
                "{status}: {}",
                text.chars().take(300).collect::<String>()
            )));
        }
        serde_json::from_str(&text).map_err(|e| FgaError(e.to_string()))
    }

    /// Creates a store (tests and first installs); returns its ID.
    pub async fn create_store(
        api_url: &str,
        token: Option<&str>,
        name: &str,
    ) -> Result<String, FgaError> {
        stroma_matrix::transport::client::install_tls();
        let http = reqwest::Client::new();
        let mut req = http
            .post(format!("{}/stores", api_url.trim_end_matches('/')))
            .json(&json!({ "name": name }));
        if let Some(t) = token {
            req = req.bearer_auth(t);
        }
        let v: Value = req
            .send()
            .await
            .map_err(|e| FgaError(e.to_string()))?
            .error_for_status()
            .map_err(|e| FgaError(e.to_string()))?
            .json()
            .await
            .map_err(|e| FgaError(e.to_string()))?;
        v.get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| FgaError(format!("no store id in {v}")))
    }

    /// Writes an authorization model; returns its ID (and uses it from now on).
    pub async fn write_model(&self, model: &Value) -> Result<String, FgaError> {
        let v = self
            .post(self.url("/authorization-models"), model.clone())
            .await?;
        let id = v
            .get("authorization_model_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| FgaError(format!("no model id in {v}")))?;
        self.set_model_id(id.clone());
        Ok(id)
    }

    /// Writes and deletes in batches of [`BATCH`]; `done` is called after each
    /// batch that OpenFGA accepted. Stops at the first refused batch.
    pub async fn write<F, Fut>(
        &self,
        add: &[Tuple],
        remove: &[Tuple],
        mut done: F,
    ) -> Result<usize, FgaError>
    where
        F: FnMut(Vec<Tuple>, Vec<Tuple>) -> Fut,
        Fut: std::future::Future<Output = Result<(), FgaError>>,
    {
        let mut ops: Vec<(bool, &Tuple)> = remove.iter().map(|t| (false, t)).collect();
        ops.extend(add.iter().map(|t| (true, t)));
        let mut written = 0;
        for chunk in ops.chunks(BATCH) {
            let adds: Vec<Tuple> = chunk
                .iter()
                .filter(|(a, _)| *a)
                .map(|(_, t)| (*t).clone())
                .collect();
            let dels: Vec<Tuple> = chunk
                .iter()
                .filter(|(a, _)| !*a)
                .map(|(_, t)| (*t).clone())
                .collect();
            let mut body = json!({});
            if !adds.is_empty() {
                body["writes"] = json!({ "tuple_keys": adds.iter().map(tuple_key).collect::<Vec<_>>(), "on_duplicate": "ignore" });
            }
            if !dels.is_empty() {
                body["deletes"] = json!({ "tuple_keys": dels.iter().map(tuple_key).collect::<Vec<_>>(), "on_missing": "ignore" });
            }
            if let Some(m) = self.model_id() {
                body["authorization_model_id"] = json!(m);
            }
            self.post(self.url("/write"), body).await?;
            written += chunk.len();
            done(adds, dels).await?;
        }
        Ok(written)
    }

    /// `user` has `relation` on `object`.
    pub async fn check(&self, user: &str, relation: &str, object: &str) -> Result<bool, FgaError> {
        let mut body = json!({
            "tuple_key": { "user": user, "relation": relation, "object": object },
            "consistency": "HIGHER_CONSISTENCY",
        });
        if let Some(m) = self.model_id() {
            body["authorization_model_id"] = json!(m);
        }
        let v = self.post(self.url("/check"), body).await?;
        Ok(v.get("allowed").and_then(Value::as_bool).unwrap_or(false))
    }

    /// Every tuple of the store whose object is of type `node`.
    pub async fn read_all(&self) -> Result<BTreeSet<Tuple>, FgaError> {
        let mut out = BTreeSet::new();
        let mut token = String::new();
        loop {
            // The whole store (a type alone needs a user in OpenFGA's Read): node tuples kept.
            let mut body = json!({ "page_size": 100 });
            if !token.is_empty() {
                body["continuation_token"] = json!(token);
            }
            let v = self.post(self.url("/read"), body).await?;
            for t in v
                .get("tuples")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let k = &t["key"];
                let s = |f: &str| {
                    k.get(f)
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                };
                if !s("object").starts_with("node:") {
                    continue;
                }
                out.insert(Tuple {
                    object: s("object"),
                    relation: s("relation"),
                    subject: s("user"),
                });
            }
            token = v
                .get("continuation_token")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if token.is_empty() {
                return Ok(out);
            }
        }
    }
}
