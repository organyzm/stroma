// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stroma's device account, without a password: MSC4190.
//!
//! The device belongs to an account of the application service's exclusive
//! namespace (`@stroma_device` by default), never to `@stroma`, which stays
//! device-less in the rooms of spaces (D4). With a homeserver that delegates
//! sign-in (Synapse with MAS), an application service cannot log in; MSC4190
//! (registration flag `io.element.msc4190: true`) lets it create the device
//! itself: `POST /register` (`m.login.application_service`, `inhibit_login`),
//! then `PUT /devices/{id}`, both with the `as_token`. Every request of the
//! device is then sent with the `as_token` and the identity assertion
//! `?user_id=…&device_id=…`.
//!
//! matrix-sdk cannot add those parameters itself: it talks to a loopback
//! [`Proxy`] that forwards `/_matrix/client/` to the homeserver, with the
//! `as_token` and the assertion, and only for a client holding the proxy's
//! own random token. The `as_token` never reaches matrix-sdk.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;

/// Errors of provisioning.
#[derive(Debug, thiserror::Error)]
pub enum DeviceError {
    #[error("homeserver: {0}")]
    Homeserver(String),
    #[error("{0}")]
    Io(String),
    /// The crypto store belongs to another account (the sender or the
    /// device's localpart changed on an installation that already ran):
    /// matrix-sdk refuses it, and retrying never helps.
    #[error(
        "the crypto store {store} belongs to {owner}, this configuration runs Stroma's device as {user}: \
         the sender or the device's localpart changed. Move that store away (it only holds the keys of the former \
         device; people verify the new one again) or set [requests] store_path to an empty directory, then restart"
    )]
    StoreOfAnotherAccount {
        store: String,
        owner: String,
        user: String,
    },
}

/// The file, next to the crypto store, naming the account it belongs to.
pub const STORE_OWNER_FILE: &str = "user_id";

/// Checks that the crypto store at `store` belongs to `user` (the file
/// [`STORE_OWNER_FILE`], written on the first start). A store without that
/// file (made before it existed) is taken as it is: matrix-sdk then says
/// itself when it does not match ([`store_mismatch`]).
pub fn check_store_owner(store: &Path, user: &str) -> Result<(), DeviceError> {
    let file = store.join(STORE_OWNER_FILE);
    match std::fs::read_to_string(&file) {
        Ok(owner) if !owner.trim().is_empty() && owner.trim() != user => {
            Err(DeviceError::StoreOfAnotherAccount {
                store: store.display().to_string(),
                owner: owner.trim().to_owned(),
                user: user.to_owned(),
            })
        }
        _ => Ok(()),
    }
}

/// Remembers that the crypto store at `store` belongs to `user`.
pub fn mark_store_owner(store: &Path, user: &str) -> Result<(), DeviceError> {
    std::fs::create_dir_all(store)
        .map_err(|e| DeviceError::Io(format!("{}: {e}", store.display())))?;
    let file = store.join(STORE_OWNER_FILE);
    std::fs::write(&file, user).map_err(|e| DeviceError::Io(format!("{}: {e}", file.display())))
}

/// matrix-sdk's own refusal of a store made for another account (`the account
/// in the store doesn't match …`), as [`DeviceError::StoreOfAnotherAccount`].
pub fn store_mismatch(store: &Path, user: &str, message: &str) -> Option<DeviceError> {
    let m = message.to_lowercase();
    (m.contains("doesn't match") || m.contains("does not match") || m.contains("mismatch")).then(
        || DeviceError::StoreOfAnotherAccount {
            store: store.display().to_string(),
            owner: owner_in(message).unwrap_or_else(|| "another account".to_owned()),
            user: user.to_owned(),
        },
    )
}

/// The account a matrix-sdk mismatch message names as the store's
/// (`expected @x:y, got @z:y`: the store expected its own account).
fn owner_in(message: &str) -> Option<String> {
    let rest = message.split("expected ").nth(1)?;
    let id: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != ',' && *c != ')')
        .collect();
    id.starts_with('@').then_some(id)
}

/// Where and as whom the device works.
#[derive(Clone)]
pub struct DeviceAccount {
    /// e.g. `http://synapse:8008` (no trailing slash).
    pub homeserver_url: String,
    /// `@stroma_device:server`.
    pub user_id: String,
    pub device_id: String,
    pub display_name: String,
    pub as_token: String,
}

impl std::fmt::Debug for DeviceAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceAccount")
            .field("homeserver_url", &self.homeserver_url)
            .field("user_id", &self.user_id)
            .field("device_id", &self.device_id)
            .finish_non_exhaustive()
    }
}

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The device ID kept next to the crypto store: a new store gets a new
/// device (keys cannot be re-uploaded for an existing one).
pub fn device_id_for(store: &Path) -> Result<String, DeviceError> {
    let file = store.join("device_id");
    if let Ok(id) = std::fs::read_to_string(&file) {
        let id = id.trim().to_owned();
        if !id.is_empty() {
            return Ok(id);
        }
    }
    std::fs::create_dir_all(store)
        .map_err(|e| DeviceError::Io(format!("{}: {e}", store.display())))?;
    let id = format!(
        "STROMA{}",
        uuid::Uuid::new_v4().simple().to_string()[..8].to_uppercase()
    );
    std::fs::write(&file, &id).map_err(|e| DeviceError::Io(format!("{}: {e}", file.display())))?;
    Ok(id)
}

impl DeviceAccount {
    fn url(&self, path: &str, assert: bool) -> String {
        let mut u = format!("{}{path}", self.homeserver_url);
        if assert {
            u.push(if u.contains('?') { '&' } else { '?' });
            u.push_str(&format!(
                "user_id={}&device_id={}",
                enc(&self.user_id),
                enc(&self.device_id)
            ));
        }
        u
    }

    /// Registers the account (once) and creates the device (MSC4190); sets
    /// the display name. Idempotent.
    pub async fn provision(&self, http: &reqwest::Client) -> Result<(), DeviceError> {
        let local = self
            .user_id
            .strip_prefix('@')
            .and_then(|r| r.split_once(':'))
            .map(|(l, _)| l)
            .ok_or_else(|| DeviceError::Homeserver(format!("bad user ID {}", self.user_id)))?;
        let res = http
            .post(self.url("/_matrix/client/v3/register", false))
            .bearer_auth(&self.as_token)
            .json(&json!({ "type": "m.login.application_service", "username": local, "inhibit_login": true }))
            .send()
            .await
            .map_err(|e| DeviceError::Homeserver(e.to_string()))?;
        let status = res.status();
        if !status.is_success() {
            let body: serde_json::Value = res.json().await.unwrap_or_default();
            if body["errcode"] != "M_USER_IN_USE" {
                return Err(DeviceError::Homeserver(format!(
                    "register {status}: {body}"
                )));
            }
        }
        let path = format!("/_matrix/client/v3/devices/{}", enc(&self.device_id));
        // The device is created for the asserted user (no device_id: it does not exist yet).
        let url = format!("{}?user_id={}", self.url(&path, false), enc(&self.user_id));
        let res = http
            .put(url)
            .bearer_auth(&self.as_token)
            .json(&json!({ "display_name": self.display_name }))
            .send()
            .await
            .map_err(|e| DeviceError::Homeserver(e.to_string()))?;
        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().await.unwrap_or_default();
            return Err(DeviceError::Homeserver(format!(
                "create device (MSC4190, io.element.msc4190 in the registration?) {status}: {}",
                body.chars().take(300).collect::<String>()
            )));
        }
        let path = format!(
            "/_matrix/client/v3/profile/{}/displayname",
            enc(&self.user_id)
        );
        let _ = http
            .put(self.url(&path, true))
            .bearer_auth(&self.as_token)
            .json(&json!({ "displayname": self.display_name }))
            .send()
            .await;
        Ok(())
    }
}

#[derive(Clone)]
struct ProxyState {
    account: Arc<DeviceAccount>,
    token: Arc<String>,
    http: reqwest::Client,
}

/// The loopback proxy matrix-sdk talks to.
#[derive(Debug, Clone)]
pub struct Proxy {
    /// `http://127.0.0.1:<port>`
    pub url: String,
    /// The token matrix-sdk must send (random, per start).
    pub token: String,
}

impl Proxy {
    /// Binds 127.0.0.1 on a free port and serves until the process stops.
    pub async fn start(account: DeviceAccount) -> Result<Self, DeviceError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|e| DeviceError::Io(e.to_string()))?;
        let token = format!("proxy-{}", uuid::Uuid::new_v4().simple());
        let state = ProxyState {
            account: Arc::new(account),
            token: Arc::new(token.clone()),
            http,
        };
        let app = Router::new().fallback(forward).with_state(state);
        let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .map_err(|e| DeviceError::Io(e.to_string()))?;
        let addr = listener
            .local_addr()
            .map_err(|e| DeviceError::Io(e.to_string()))?;
        tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app).await {
                tracing::error!(error = %e, "device proxy stopped");
            }
        });
        Ok(Self {
            url: format!("http://{addr}"),
            token,
        })
    }
}

/// Only the client-server API, only for the holder of the proxy token
/// (except `/versions`).
fn allowed(method: &Method, path: &str, headers: &HeaderMap, token: &str) -> bool {
    if !path.starts_with("/_matrix/client/") {
        return false;
    }
    if method == Method::GET && path == "/_matrix/client/versions" {
        return true;
    }
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|t| t == token)
}

async fn forward(State(s): State<ProxyState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let path = parts.uri.path().to_owned();
    if !allowed(&parts.method, &path, &parts.headers, &s.token) {
        return (
            StatusCode::FORBIDDEN,
            axum::Json(json!({"errcode": "M_FORBIDDEN"})),
        )
            .into_response();
    }
    let body: Bytes = match axum::body::to_bytes(body, 64 * 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
    };
    let mut url = format!("{}{path}", s.account.homeserver_url);
    let mut query = parts.uri.query().unwrap_or("").to_owned();
    if !query.is_empty() {
        query.push('&');
    }
    query.push_str(&format!(
        "user_id={}&device_id={}",
        enc(&s.account.user_id),
        enc(&s.account.device_id)
    ));
    url.push('?');
    url.push_str(&query);
    let Ok(method) = reqwest::Method::from_bytes(parts.method.as_str().as_bytes()) else {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    };
    let mut out = s
        .http
        .request(method, url)
        .bearer_auth(s.account.as_token.as_str());
    if let Some(ct) = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    {
        out = out.header(reqwest::header::CONTENT_TYPE, ct);
    }
    let res = match out.body(body).send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(path, error = %e, "device proxy: homeserver unreachable");
            return (
                StatusCode::BAD_GATEWAY,
                axum::Json(json!({"errcode": "M_UNKNOWN", "error": "homeserver unreachable"})),
            )
                .into_response();
        }
    };
    let status = StatusCode::from_u16(res.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let ct = res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| HeaderValue::from_str(v).ok());
    let bytes = res.bytes().await.unwrap_or_default();
    let mut response = (status, bytes).into_response();
    if let Some(ct) = ct {
        response.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_of_another_account_is_said_clearly() {
        let dir =
            std::env::temp_dir().join(format!("stroma-owner-{}", uuid::Uuid::new_v4().simple()));
        assert!(
            check_store_owner(&dir, "@organyzm_device:x.example").is_ok(),
            "no store yet"
        );
        mark_store_owner(&dir, "@stroma_device:x.example").unwrap();
        assert!(check_store_owner(&dir, "@stroma_device:x.example").is_ok());
        let e = check_store_owner(&dir, "@organyzm_device:x.example").unwrap_err();
        let said = e.to_string();
        assert!(
            said.contains("belongs to @stroma_device:x.example"),
            "{said}"
        );
        assert!(said.contains("store_path"), "{said}");
        let _ = std::fs::remove_dir_all(&dir);
        // matrix-sdk's own words, for stores made before the owner file.
        let m = store_mismatch(
            &dir,
            "@organyzm_device:x.example",
            "session: the account in the store doesn't match the account in the constructor: expected @stroma_device:x.example, got @organyzm_device:x.example",
        )
        .unwrap();
        assert!(
            m.to_string()
                .contains("belongs to @stroma_device:x.example")
        );
        assert!(store_mismatch(&dir, "@a:x", "first sync: timeout").is_none());
    }

    #[test]
    fn identity_assertion_is_encoded() {
        let a = DeviceAccount {
            homeserver_url: "http://hs:8008".into(),
            user_id: "@stroma_device:acme.example".into(),
            device_id: "STROMAAB12CD34".into(),
            display_name: "Stroma".into(),
            as_token: "t".into(),
        };
        assert_eq!(
            a.url("/_matrix/client/v3/sync?since=s1", true),
            "http://hs:8008/_matrix/client/v3/sync?since=s1&user_id=%40stroma_device%3Aacme.example&device_id=STROMAAB12CD34"
        );
        assert!(!format!("{a:?}").contains("as_token: \"t\""));
    }

    #[test]
    fn the_proxy_serves_its_holder_only() {
        let mut h = HeaderMap::new();
        assert!(allowed(&Method::GET, "/_matrix/client/versions", &h, "tok"));
        assert!(!allowed(&Method::GET, "/_matrix/client/v3/sync", &h, "tok"));
        h.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer tok"),
        );
        assert!(allowed(&Method::GET, "/_matrix/client/v3/sync", &h, "tok"));
        assert!(!allowed(
            &Method::GET,
            "/_synapse/admin/v1/users",
            &h,
            "tok"
        ));
        assert!(!allowed(
            &Method::GET,
            "/_matrix/client/v3/sync",
            &h,
            "other"
        ));
    }

    #[test]
    fn a_new_store_gets_a_new_device() {
        let dir = std::env::temp_dir().join(format!("stroma-dev-{}", uuid::Uuid::new_v4()));
        let a = device_id_for(&dir).unwrap();
        assert!(a.starts_with("STROMA") && a.len() == 14);
        assert_eq!(device_id_for(&dir).unwrap(), a);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
