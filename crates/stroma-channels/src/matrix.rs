// SPDX-License-Identifier: AGPL-3.0-or-later
//! The connector's two ways into Matrix: as an account of Stroma's namespace (the application service's
//! token, `?user_id=`: Stroma itself and the guests of the outside), and as a linked person with the
//! session she gave it (her own device "<Channel> (connector)", got from the authentication service with
//! her sign-in, refreshed, revoked by `identity.unbind` or from her list of devices).

use std::fmt;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Value, json};
use stroma_graph::UserId;

use crate::seal::Session;

/// An error of the homeserver or the authentication service.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{status} {errcode}: {message}")]
pub struct HsError {
    pub status: u16,
    pub errcode: String,
    pub message: String,
}

impl HsError {
    fn network(e: impl fmt::Display) -> Self {
        Self {
            status: 0,
            errcode: "NETWORK".into(),
            message: e.to_string(),
        }
    }
    /// The session is no longer valid (expired, or signed out from the person's devices).
    pub fn is_unknown_token(&self) -> bool {
        self.status == 401 || self.errcode == "M_UNKNOWN_TOKEN"
    }
    pub fn is_forbidden(&self) -> bool {
        self.status == 403
    }
}

/// The TLS provider of reqwest (ring), as the rest of Stroma.
#[allow(deprecated)]
pub fn install_tls() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

pub fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Who writes.
#[derive(Debug, Clone, Copy)]
pub enum As<'a> {
    /// An account of Stroma's namespace (the application service asserts it).
    Service(&'a UserId),
    /// A person's own session (her access token).
    Person(&'a str),
}

/// The client-server API.
#[derive(Clone)]
pub struct Hs {
    http: reqwest::Client,
    base: String,
    as_token: String,
}

impl fmt::Debug for Hs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hs")
            .field("base", &self.base)
            .field("as_token", &"***")
            .finish()
    }
}

impl Hs {
    pub fn new(homeserver_url: &str, as_token: &str) -> Result<Self, String> {
        install_tls();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            http,
            base: homeserver_url.trim_end_matches('/').to_owned(),
            as_token: as_token.to_owned(),
        })
    }

    pub async fn call(
        &self,
        who: As<'_>,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, HsError> {
        let mut url = format!("{}{}", self.base, path);
        let token = match who {
            As::Service(u) => {
                url.push(if url.contains('?') { '&' } else { '?' });
                url.push_str(&format!("user_id={}", enc(u.as_str())));
                self.as_token.as_str()
            }
            As::Person(t) => t,
        };
        for attempt in 1..=4 {
            let mut req = self.http.request(method.clone(), &url).bearer_auth(token);
            if let Some(b) = body {
                req = req.json(b);
            }
            let res = req.send().await.map_err(HsError::network)?;
            let status = res.status().as_u16();
            let v: Value = res.json().await.unwrap_or(Value::Null);
            if (200..300).contains(&status) {
                return Ok(v);
            }
            if status == 429 && attempt < 4 {
                let wait = v
                    .get("retry_after_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(1000)
                    .clamp(100, 10_000);
                tokio::time::sleep(Duration::from_millis(wait)).await;
                continue;
            }
            return Err(HsError {
                status,
                errcode: v
                    .get("errcode")
                    .and_then(Value::as_str)
                    .unwrap_or("M_UNKNOWN")
                    .to_owned(),
                message: v
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            });
        }
        Err(HsError {
            status: 429,
            errcode: "M_LIMIT_EXCEEDED".into(),
            message: "rate limited".into(),
        })
    }

    /// An account of the namespace registered (no password, no device); already there is fine.
    pub async fn register(&self, localpart: &str) -> Result<(), HsError> {
        let body = json!({ "type": "m.login.application_service", "username": localpart, "inhibit_login": true });
        let url = format!("{}/_matrix/client/v3/register", self.base);
        let res = self
            .http
            .post(&url)
            .bearer_auth(&self.as_token)
            .json(&body)
            .send()
            .await
            .map_err(HsError::network)?;
        let status = res.status().as_u16();
        let v: Value = res.json().await.unwrap_or(Value::Null);
        if (200..300).contains(&status)
            || v.get("errcode").and_then(Value::as_str) == Some("M_USER_IN_USE")
        {
            return Ok(());
        }
        Err(HsError {
            status,
            errcode: v
                .get("errcode")
                .and_then(Value::as_str)
                .unwrap_or("M_UNKNOWN")
                .to_owned(),
            message: v
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        })
    }

    pub async fn set_display_name(&self, who: &UserId, name: &str) -> Result<(), HsError> {
        let path = format!(
            "/_matrix/client/v3/profile/{}/displayname",
            enc(who.as_str())
        );
        self.call(
            As::Service(who),
            reqwest::Method::PUT,
            &path,
            Some(&json!({ "displayname": name })),
        )
        .await
        .map(|_| ())
    }

    /// A person's account data of a type, read with her own session (`None`: none, or not readable).
    pub async fn account_data(&self, token: &str, user: &UserId, kind: &str) -> Option<Value> {
        let path = format!(
            "/_matrix/client/v3/user/{}/account_data/{}",
            enc(user.as_str()),
            enc(kind)
        );
        self.call(As::Person(token), reqwest::Method::GET, &path, None)
            .await
            .ok()
    }

    pub async fn display_name(&self, who: &UserId, asker: &UserId) -> Option<String> {
        let path = format!(
            "/_matrix/client/v3/profile/{}/displayname",
            enc(who.as_str())
        );
        self.call(As::Service(asker), reqwest::Method::GET, &path, None)
            .await
            .ok()
            .and_then(|v| {
                v.get("displayname")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
    }

    /// Sends an event (`txn`: idempotent: the same outside message is written once).
    pub async fn send(
        &self,
        who: As<'_>,
        room: &str,
        event_type: &str,
        content: &Value,
        txn: &str,
    ) -> Result<String, HsError> {
        let path = format!(
            "/_matrix/client/v3/rooms/{}/send/{}/{}",
            enc(room),
            enc(event_type),
            enc(txn)
        );
        let v = self
            .call(who, reqwest::Method::PUT, &path, Some(content))
            .await?;
        Ok(v.get("event_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned())
    }

    pub async fn redact(
        &self,
        who: As<'_>,
        room: &str,
        event_id: &str,
        txn: &str,
    ) -> Result<(), HsError> {
        let path = format!(
            "/_matrix/client/v3/rooms/{}/redact/{}/{}",
            enc(room),
            enc(event_id),
            enc(txn)
        );
        self.call(who, reqwest::Method::PUT, &path, Some(&json!({})))
            .await
            .map(|_| ())
    }

    pub async fn join(&self, who: As<'_>, room: &str) -> Result<(), HsError> {
        let path = format!("/_matrix/client/v3/join/{}", enc(room));
        self.call(who, reqwest::Method::POST, &path, Some(&json!({})))
            .await
            .map(|_| ())
    }

    /// Who a person's token belongs to: her account and the token's device.
    pub async fn whoami(&self, token: &str) -> Result<(UserId, String), HsError> {
        let v = self
            .call(
                As::Person(token),
                reqwest::Method::GET,
                "/_matrix/client/v3/account/whoami",
                None,
            )
            .await?;
        let user = v
            .get("user_id")
            .and_then(Value::as_str)
            .and_then(|u| UserId::parse(u).ok())
            .ok_or_else(|| HsError {
                status: 0,
                errcode: "M_UNKNOWN".into(),
                message: "no user_id".into(),
            })?;
        Ok((
            user,
            v.get("device_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        ))
    }

    pub async fn name_device(&self, token: &str, device: &str, name: &str) -> Result<(), HsError> {
        let path = format!("/_matrix/client/v3/devices/{}", enc(device));
        self.call(
            As::Person(token),
            reqwest::Method::PUT,
            &path,
            Some(&json!({ "display_name": name })),
        )
        .await
        .map(|_| ())
    }
}

/// The authentication service (MAS): a static client of it, as `[mcp.mas]`.
#[derive(Clone)]
pub struct Mas {
    pub issuer: String,
    pub internal_url: Option<String>,
    pub client_id: String,
    pub client_secret: String,
    http: reqwest::Client,
    meta: std::sync::Arc<Mutex<Option<Value>>>,
}

impl fmt::Debug for Mas {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Mas")
            .field("issuer", &self.issuer)
            .field("client_id", &self.client_id)
            .field("client_secret", &"***")
            .finish()
    }
}

impl Mas {
    pub fn new(
        issuer: &str,
        internal_url: Option<String>,
        client_id: &str,
        client_secret: &str,
    ) -> Result<Self, String> {
        install_tls();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            issuer: issuer.to_owned(),
            internal_url,
            client_id: client_id.to_owned(),
            client_secret: client_secret.to_owned(),
            http,
            meta: std::sync::Arc::new(Mutex::new(None)),
        })
    }

    /// An URL of MAS as the daemon reaches it (its internal address when configured).
    fn back(&self, url: &str) -> String {
        match &self.internal_url {
            Some(i) => url.replacen(
                self.issuer.trim_end_matches('/'),
                i.trim_end_matches('/'),
                1,
            ),
            None => url.to_owned(),
        }
    }

    pub async fn metadata(&self) -> Result<Value, String> {
        if let Some(v) = self.meta.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return Ok(v);
        }
        let url = self.back(&format!(
            "{}/.well-known/openid-configuration",
            self.issuer.trim_end_matches('/')
        ));
        let v: Value = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| format!("MAS unreachable: {e}"))?
            .json()
            .await
            .map_err(|e| format!("MAS metadata: {e}"))?;
        *self.meta.lock().unwrap_or_else(|e| e.into_inner()) = Some(v.clone());
        Ok(v)
    }

    /// Where the person's browser goes to sign in: authorization code with PKCE, a device of its own.
    pub async fn authorize_url(
        &self,
        redirect: &str,
        state: &str,
        challenge: &str,
        device: &str,
        hint: Option<&UserId>,
    ) -> Result<String, String> {
        let meta = self.metadata().await?;
        let endpoint = meta
            .get("authorization_endpoint")
            .and_then(Value::as_str)
            .ok_or("MAS has no authorization endpoint")?;
        let mut u = reqwest::Url::parse(endpoint).map_err(|e| e.to_string())?;
        {
            let mut q = u.query_pairs_mut();
            q.append_pair("response_type", "code")
                .append_pair("client_id", &self.client_id)
                .append_pair("redirect_uri", redirect)
                .append_pair(
                    "scope",
                    &format!("openid urn:matrix:org.matrix.msc2967.client:api:* urn:matrix:org.matrix.msc2967.client:device:{device}"),
                )
                .append_pair("state", state)
                .append_pair("code_challenge", challenge)
                .append_pair("code_challenge_method", "S256");
            if let Some(h) = hint {
                q.append_pair("login_hint", &format!("mxid:{h}"));
            }
        }
        Ok(u.to_string())
    }

    async fn token(&self, form: &[(&str, &str)]) -> Result<Value, String> {
        let meta = self.metadata().await?;
        let url = self.back(
            meta.get("token_endpoint")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
        let mut all: Vec<(&str, &str)> = form.to_vec();
        all.push(("client_id", &self.client_id));
        all.push(("client_secret", &self.client_secret));
        let res = self
            .http
            .post(&url)
            .form(&all)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        if !status.is_success() {
            return Err(format!("MAS answered {status}"));
        }
        res.json().await.map_err(|e| e.to_string())
    }

    fn session_of(v: &Value, device: &str, now_ms: i64) -> Result<Session, String> {
        let access = v
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or("no token from MAS")?;
        Ok(Session {
            access_token: access.to_owned(),
            refresh_token: v
                .get("refresh_token")
                .and_then(Value::as_str)
                .map(str::to_owned),
            device_id: device.to_owned(),
            expires_at_ms: v
                .get("expires_in")
                .and_then(Value::as_i64)
                .map_or(0, |s| now_ms + s * 1000),
        })
    }

    /// The code exchanged for the person's session.
    pub async fn exchange(
        &self,
        code: &str,
        redirect: &str,
        verifier: &str,
        device: &str,
        now_ms: i64,
    ) -> Result<Session, String> {
        let v = self
            .token(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", redirect),
                ("code_verifier", verifier),
            ])
            .await?;
        Self::session_of(&v, device, now_ms)
    }

    /// A new access token (the refresh token rotates).
    pub async fn refresh(&self, s: &Session, now_ms: i64) -> Result<Session, String> {
        let rt = s.refresh_token.as_deref().ok_or("no refresh token")?;
        let v = self
            .token(&[("grant_type", "refresh_token"), ("refresh_token", rt)])
            .await?;
        let mut out = Self::session_of(&v, &s.device_id, now_ms)?;
        if out.refresh_token.is_none() {
            out.refresh_token = s.refresh_token.clone();
        }
        Ok(out)
    }

    /// Ends the session: its tokens revoked, the device gone from the person's list.
    pub async fn revoke(&self, s: &Session) -> Result<(), String> {
        let meta = self.metadata().await?;
        let Some(url) = meta
            .get("revocation_endpoint")
            .and_then(Value::as_str)
            .map(|u| self.back(u))
        else {
            return Err("MAS has no revocation endpoint".into());
        };
        for t in [s.refresh_token.as_deref(), Some(s.access_token.as_str())]
            .into_iter()
            .flatten()
        {
            let form = [
                ("token", t),
                ("client_id", self.client_id.as_str()),
                ("client_secret", self.client_secret.as_str()),
            ];
            self.http
                .post(&url)
                .form(&form)
                .send()
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

/// PKCE S256 of a verifier.
pub fn pkce_s256(verifier: &str) -> String {
    b64url(ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes()).as_ref())
}

pub fn b64url(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len() * 4 / 3 + 2);
    for chunk in bytes.chunks(3) {
        let n = match chunk.len() {
            3 => (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]),
            2 => (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8),
            _ => u32::from(chunk[0]) << 16,
        };
        let k = chunk.len() + 1;
        for i in 0..k {
            out.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// A random token (`prefix` + 32 bytes, URL-safe).
pub fn random_token(prefix: &str) -> String {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 32];
    let _ = ring::rand::SystemRandom::new().fill(&mut b);
    format!("{prefix}{}", b64url(&b))
}

/// The SHA-256 of a token, in hexadecimal (what is kept).
pub fn hash(token: &str) -> String {
    hex::encode(ring::digest::digest(&ring::digest::SHA256, token.as_bytes()).as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_and_tokens() {
        // RFC 7636, appendix B.
        assert_eq!(
            pkce_s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let a = random_token("cl_");
        assert!(a.starts_with("cl_") && a.len() > 40 && a != random_token("cl_"));
        assert_eq!(hash("x").len(), 64);
        assert_eq!(enc("@a:b c"), "%40a%3Ab%20c");
        assert!(
            !format!("{:?}", Hs::new("http://hs", "secret_token").unwrap())
                .contains("secret_token")
        );
        assert!(
            !format!(
                "{:?}",
                Mas::new("https://auth/", None, "c", "secret_s").unwrap()
            )
            .contains("secret_s")
        );
    }
}
