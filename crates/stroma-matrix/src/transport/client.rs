// SPDX-License-Identifier: AGPL-3.0-or-later
//! Client side of the transport: how Stroma writes to Matrix, as `@stroma`
//! (the application-service account, no device).
//!
//! [`MatrixApi`] is the port the projection, reconciliation, commands and
//! the power-level authorizer use; [`HttpMatrix`] implements it with the
//! client-server API and the `as_token`; [`crate::testing::FakeMatrix`]
//! implements it in memory for tests. A bot transport (`bot.rs`, an
//! ordinary account) can implement the same port later.
//!
//! Federation-ready: rooms and users of any server are named by their full
//! IDs; nothing here assumes they live on the homeserver Stroma talks to.

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_graph::{RoomId, UserId};

/// A failed call to the homeserver.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("matrix {status} {errcode}: {message}")]
pub struct MatrixError {
    /// HTTP status; 0 when the homeserver could not be reached.
    pub status: u16,
    pub errcode: String,
    pub message: String,
}

impl MatrixError {
    pub fn new(status: u16, errcode: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            errcode: errcode.to_owned(),
            message: message.into(),
        }
    }

    fn network(e: impl fmt::Display) -> Self {
        Self::new(0, "M_NETWORK", e.to_string())
    }

    /// Worth retrying later (network, rate limit, server error).
    pub fn is_transient(&self) -> bool {
        self.status == 0 || self.status == 429 || self.status >= 500
    }

    pub fn is_forbidden(&self) -> bool {
        self.status == 403
    }
}

/// One state event of a room.
#[derive(Debug, Clone, PartialEq)]
pub struct StateEvent {
    pub event_type: String,
    pub state_key: String,
    pub sender: String,
    pub content: Value,
}

/// What Stroma does on Matrix, as `@stroma`.
#[async_trait]
pub trait MatrixApi: Send + Sync + fmt::Debug {
    /// The account Stroma acts as (`@stroma:<server_name>`).
    fn me(&self) -> &UserId;
    /// Server name put in the `via` of the links Stroma writes.
    fn via(&self) -> &str;
    async fn create_room(&self, body: &Value) -> Result<RoomId, MatrixError>;
    /// The whole current state of a room.
    async fn room_state(&self, room: &RoomId) -> Result<Vec<StateEvent>, MatrixError>;
    /// The content of one state event; `None` when absent.
    async fn state_event(
        &self,
        room: &RoomId,
        event_type: &str,
        state_key: &str,
    ) -> Result<Option<Value>, MatrixError>;
    async fn put_state(
        &self,
        room: &RoomId,
        event_type: &str,
        state_key: &str,
        content: &Value,
    ) -> Result<(), MatrixError>;
    async fn invite(&self, room: &RoomId, user: &UserId) -> Result<(), MatrixError>;
    async fn kick(&self, room: &RoomId, user: &UserId, reason: &str) -> Result<(), MatrixError>;
    /// Joins a room by ID or alias; returns its ID.
    async fn join(&self, room: &str) -> Result<RoomId, MatrixError>;
    /// Sends a message event; returns its event ID.
    async fn send(
        &self,
        room: &RoomId,
        event_type: &str,
        content: &Value,
    ) -> Result<String, MatrixError>;
    /// The display name of `user` on their homeserver (stroma-18); `None` without one.
    async fn display_name(&self, _user: &UserId) -> Result<Option<String>, MatrixError> {
        Ok(None)
    }
}

/// Installs the TLS provider (ring) once per process. Idempotent. Ring has
/// no post-quantum key exchange (aws-lc has, but needs a C build too heavy
/// for small hosts); revisit when ring gains it.
#[allow(deprecated)]
pub fn install_tls() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Percent-encodes a path segment (everything but unreserved characters).
pub fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The client-server API, with the application-service token.
#[derive(Clone)]
pub struct HttpMatrix {
    http: reqwest::Client,
    base: String,
    token: String,
    me: UserId,
    via: String,
}

impl fmt::Debug for HttpMatrix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpMatrix")
            .field("base", &self.base)
            .field("me", &self.me)
            .field("token", &"***")
            .finish()
    }
}

/// Attempts on rate limiting (429), waiting what the homeserver asks.
const RATE_LIMIT_ATTEMPTS: usize = 5;

impl HttpMatrix {
    pub fn new(
        homeserver_url: &str,
        as_token: &str,
        me: UserId,
        via: &str,
    ) -> Result<Self, String> {
        install_tls();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            http,
            base: homeserver_url.trim_end_matches('/').to_owned(),
            token: as_token.to_owned(),
            me,
            via: via.to_owned(),
        })
    }

    async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, MatrixError> {
        let url = format!("{}{}", self.base, path);
        for attempt in 1..=RATE_LIMIT_ATTEMPTS {
            let mut req = self
                .http
                .request(method.clone(), &url)
                .bearer_auth(&self.token);
            if let Some(b) = body {
                req = req.json(b);
            }
            let res = req.send().await.map_err(MatrixError::network)?;
            let status = res.status().as_u16();
            let value: Value = res.json().await.unwrap_or(Value::Null);
            if (200..300).contains(&status) {
                return Ok(value);
            }
            if status == 429 && attempt < RATE_LIMIT_ATTEMPTS {
                let wait = value
                    .get("retry_after_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(1000)
                    .clamp(100, 10_000);
                tokio::time::sleep(Duration::from_millis(wait)).await;
                continue;
            }
            return Err(MatrixError::new(
                status,
                value
                    .get("errcode")
                    .and_then(Value::as_str)
                    .unwrap_or("M_UNKNOWN"),
                value.get("error").and_then(Value::as_str).unwrap_or(""),
            ));
        }
        Err(MatrixError::new(429, "M_LIMIT_EXCEEDED", "rate limited"))
    }
}

fn room_id(v: &Value) -> Result<RoomId, MatrixError> {
    v.get("room_id")
        .and_then(Value::as_str)
        .and_then(|s| RoomId::parse(s).ok())
        .ok_or_else(|| MatrixError::new(500, "M_BAD_JSON", "no room_id in the answer"))
}

#[async_trait]
impl MatrixApi for HttpMatrix {
    fn me(&self) -> &UserId {
        &self.me
    }

    fn via(&self) -> &str {
        &self.via
    }

    async fn create_room(&self, body: &Value) -> Result<RoomId, MatrixError> {
        let v = self
            .call(
                reqwest::Method::POST,
                "/_matrix/client/v3/createRoom",
                Some(body),
            )
            .await?;
        room_id(&v)
    }

    async fn room_state(&self, room: &RoomId) -> Result<Vec<StateEvent>, MatrixError> {
        let path = format!("/_matrix/client/v3/rooms/{}/state", enc(room.as_str()));
        let v = self.call(reqwest::Method::GET, &path, None).await?;
        Ok(v.as_array()
            .map(|events| {
                events
                    .iter()
                    .filter_map(|e| {
                        Some(StateEvent {
                            event_type: e.get("type")?.as_str()?.to_owned(),
                            state_key: e.get("state_key")?.as_str()?.to_owned(),
                            sender: e
                                .get("sender")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                            content: e.get("content").cloned().unwrap_or(Value::Null),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    async fn display_name(&self, user: &UserId) -> Result<Option<String>, MatrixError> {
        let path = format!(
            "/_matrix/client/v3/profile/{}/displayname",
            enc(user.as_str())
        );
        match self.call(reqwest::Method::GET, &path, None).await {
            Ok(v) => Ok(v
                .get("displayname")
                .and_then(Value::as_str)
                .map(str::to_owned)),
            Err(e) if e.status == 404 || e.status == 403 => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn state_event(
        &self,
        room: &RoomId,
        event_type: &str,
        state_key: &str,
    ) -> Result<Option<Value>, MatrixError> {
        let path = format!(
            "/_matrix/client/v3/rooms/{}/state/{}/{}",
            enc(room.as_str()),
            enc(event_type),
            enc(state_key)
        );
        match self.call(reqwest::Method::GET, &path, None).await {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.status == 404 => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn put_state(
        &self,
        room: &RoomId,
        event_type: &str,
        state_key: &str,
        content: &Value,
    ) -> Result<(), MatrixError> {
        let path = format!(
            "/_matrix/client/v3/rooms/{}/state/{}/{}",
            enc(room.as_str()),
            enc(event_type),
            enc(state_key)
        );
        self.call(reqwest::Method::PUT, &path, Some(content))
            .await
            .map(|_| ())
    }

    async fn invite(&self, room: &RoomId, user: &UserId) -> Result<(), MatrixError> {
        let path = format!("/_matrix/client/v3/rooms/{}/invite", enc(room.as_str()));
        self.call(
            reqwest::Method::POST,
            &path,
            Some(&json!({ "user_id": user.as_str() })),
        )
        .await
        .map(|_| ())
    }

    async fn kick(&self, room: &RoomId, user: &UserId, reason: &str) -> Result<(), MatrixError> {
        let path = format!("/_matrix/client/v3/rooms/{}/kick", enc(room.as_str()));
        self.call(
            reqwest::Method::POST,
            &path,
            Some(&json!({ "user_id": user.as_str(), "reason": reason })),
        )
        .await
        .map(|_| ())
    }

    async fn join(&self, room: &str) -> Result<RoomId, MatrixError> {
        let path = format!("/_matrix/client/v3/join/{}", enc(room));
        let v = self
            .call(reqwest::Method::POST, &path, Some(&json!({})))
            .await?;
        room_id(&v)
    }

    async fn send(
        &self,
        room: &RoomId,
        event_type: &str,
        content: &Value,
    ) -> Result<String, MatrixError> {
        let path = format!(
            "/_matrix/client/v3/rooms/{}/send/{}/{}",
            enc(room.as_str()),
            enc(event_type),
            uuid::Uuid::new_v4().simple()
        );
        let v = self
            .call(reqwest::Method::PUT, &path, Some(content))
            .await?;
        Ok(v.get("event_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_segments_are_encoded() {
        assert_eq!(enc("!abc:example.org"), "%21abc%3Aexample.org");
        assert_eq!(enc("m.space.child"), "m.space.child");
        assert_eq!(enc("@bob:other.example"), "%40bob%3Aother.example");
    }

    #[test]
    fn transient_errors_are_retried_later() {
        assert!(MatrixError::new(0, "M_NETWORK", "").is_transient());
        assert!(MatrixError::new(502, "M_UNKNOWN", "").is_transient());
        assert!(!MatrixError::new(403, "M_FORBIDDEN", "").is_transient());
    }

    #[test]
    fn the_token_never_appears_in_debug_output() {
        let m = HttpMatrix::new(
            "https://matrix.example.org/",
            "secret-as-token",
            UserId::parse("@stroma:example.org").unwrap(),
            "example.org",
        )
        .unwrap();
        let s = format!("{m:?}");
        assert!(!s.contains("secret-as-token"));
        assert!(s.contains("https://matrix.example.org\""));
    }
}
