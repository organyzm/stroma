// SPDX-License-Identifier: AGPL-3.0-or-later
//! The verification page, `/_stroma/verify`: served by Stroma over HTTPS, not
//! through Matrix (spike Q4, point 2).
//!
//! A person starts "Verify" with Stroma in their Matrix client (Element:
//! the member `Stroma` of their command room → Verify → emojis). Stroma's
//! device accepts and its emojis appear here; a human compares them with the
//! client's and confirms here. Stroma never confirms on its own, and never on
//! a Matrix message: an impostor device in the person's account would see the
//! same emojis and say "ok" through the server.
//!
//! The page has its own sign-in, a code in a file of the Stroma host
//! (`[requests] verify_code_file`), never a Matrix token (the homeserver could
//! forge one). HTTP Basic (user `stroma`), so browsers and scripts both work.
//! Also here, for the operator: Stroma's own keys, a person's identity as
//! Stroma sees it, and an import of exported room keys (sessions imported
//! this way never prove a device: rule R3 refuses what they decrypt).

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use stroma_graph::UserId;
use stroma_matrix::dm_commands::escape;

/// A verification in progress, as the page shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowView {
    pub id: String,
    pub user: String,
    pub device: String,
    /// `waiting` (accepted, no emojis yet), `emojis` (to compare), `confirmed`
    /// (by a human here, waiting for the client), `done`, `cancelled`, `mismatch`.
    pub state: String,
    /// (symbol, description), seven of them.
    pub emojis: Vec<(String, String)>,
    pub decimals: Option<(u16, u16, u16)>,
    pub started_ms: i64,
}

/// What the page asks of Stroma's device.
#[async_trait]
pub trait DeviceOps: Send + Sync + fmt::Debug {
    async fn flows(&self) -> Vec<FlowView>;
    /// A human compared the emojis: `matches` confirms, else cancels.
    async fn answer(&self, flow: &str, matches: bool) -> Result<(), String>;
    /// Imports exported room keys (the JSON array clients export).
    async fn import_room_keys(&self, keys: Value) -> Result<Value, String>;
    /// A person's identity as Stroma's device sees it.
    async fn identity(&self, user: &UserId) -> Result<Value, String>;
    /// Stroma's own account, device and keys.
    async fn own(&self) -> Value;
}

#[derive(Clone)]
struct PageState {
    ops: Arc<dyn DeviceOps>,
    code: Arc<String>,
}

/// `/_stroma/verify` and below; `code`: the page's sign-in code.
pub fn router(ops: Arc<dyn DeviceOps>, code: String) -> Router {
    Router::new()
        .route("/_stroma/verify", get(page))
        .route("/_stroma/verify/", get(page))
        .route("/_stroma/verify/flows", get(flows))
        .route("/_stroma/verify/flows/{id}/confirm", post(confirm))
        .route("/_stroma/verify/flows/{id}/mismatch", post(mismatch))
        .route("/_stroma/verify/room-keys", post(room_keys))
        .route("/_stroma/verify/identity", get(identity))
        .route("/_stroma/verify/own", get(own))
        .with_state(PageState {
            ops,
            code: Arc::new(code),
        })
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut bits = 0;
    for c in s.bytes().filter(|c| *c != b'=') {
        let v = A.iter().position(|a| *a == c)? as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Constant-time comparison.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn signed_in(headers: &HeaderMap, code: &str) -> bool {
    let Some(v) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic "))
        .and_then(|v| b64_decode(v.trim()))
    else {
        return false;
    };
    let Ok(text) = String::from_utf8(v) else {
        return false;
    };
    match text.split_once(':') {
        Some((_, password)) => same(password.as_bytes(), code.as_bytes()),
        None => false,
    }
}

fn challenge() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(
            header::WWW_AUTHENTICATE,
            "Basic realm=\"Stroma verification\", charset=\"UTF-8\"",
        )],
        "Sign in with the verification code of this Stroma (user: stroma).",
    )
        .into_response()
}

const NO_STORE: (header::HeaderName, &str) = (header::CACHE_CONTROL, "no-store");

async fn page(State(s): State<PageState>, headers: HeaderMap) -> Response {
    if !signed_in(&headers, &s.code) {
        return challenge();
    }
    let flows = s.ops.flows().await;
    let own = s.ops.own().await;
    let mut html = String::from(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <meta http-equiv=\"refresh\" content=\"4\"><title>Verify Stroma</title><style>\
         body{font-family:system-ui,sans-serif;background:#0f1115;color:#e8e6e3;max-width:46rem;margin:2rem auto;padding:0 1rem}\
         h1{font-weight:600}section{border:1px solid #333;border-radius:10px;padding:1rem;margin:1rem 0}\
         .emojis{display:flex;gap:.8rem;flex-wrap:wrap}.e{text-align:center;width:4.5rem}.e b{font-size:2.4rem;display:block}\
         .e small{color:#aaa}button{font-size:1rem;padding:.6rem 1rem;border-radius:8px;border:0;margin-right:.5rem;cursor:pointer}\
         .ok{background:#2e7d32;color:#fff}.no{background:#b71c1c;color:#fff}code{color:#9cdcfe;word-break:break-all}\
         </style></head><body><h1>Verify Stroma</h1>\
         <p>Start <b>Verify</b> with Stroma in your Matrix client (in your encrypted command room: the member Stroma → Verify → compare emojis). \
         Stroma's emojis appear below. <b>Confirm only if they are exactly those your client shows.</b> \
         Stroma never confirms by itself, nor on a message: only here.</p>",
    );
    let mut shown = 0;
    for f in flows
        .iter()
        .filter(|f| f.state != "done" && f.state != "cancelled")
    {
        shown += 1;
        html.push_str(&format!(
            "<section><p><b>{}</b> — device <code>{}</code> — {}</p>",
            escape(&f.user),
            escape(&f.device),
            escape(&f.state)
        ));
        if f.state == "emojis" {
            html.push_str("<div class=\"emojis\">");
            for (sym, desc) in &f.emojis {
                html.push_str(&format!(
                    "<div class=\"e\"><b>{}</b><small>{}</small></div>",
                    escape(sym),
                    escape(desc)
                ));
            }
            html.push_str("</div>");
            if let Some((a, b, c)) = f.decimals {
                html.push_str(&format!("<p>Numbers: {a} {b} {c}</p>"));
            }
            html.push_str(&format!(
                "<form method=\"post\" action=\"/_stroma/verify/flows/{id}/confirm\" style=\"display:inline\"><button class=\"ok\">They match</button></form>\
                 <form method=\"post\" action=\"/_stroma/verify/flows/{id}/mismatch\" style=\"display:inline\"><button class=\"no\">They don't match</button></form>",
                id = escape(&f.id)
            ));
        }
        html.push_str("</section>");
    }
    if shown == 0 {
        html.push_str(
            "<section><p>No verification in progress. This page refreshes by itself.</p></section>",
        );
    }
    let done: Vec<&FlowView> = flows.iter().filter(|f| f.state == "done").collect();
    if !done.is_empty() {
        html.push_str("<h2>Verified recently</h2><ul>");
        for f in done {
            html.push_str(&format!(
                "<li>{} (device <code>{}</code>)</li>",
                escape(&f.user),
                escape(&f.device)
            ));
        }
        html.push_str("</ul>");
    }
    html.push_str(&format!(
        "<h2>Stroma</h2><p>Account <code>{}</code>, device <code>{}</code><br>Device key <code>{}</code><br>Master key <code>{}</code></p></body></html>",
        escape(own["user_id"].as_str().unwrap_or("")),
        escape(own["device_id"].as_str().unwrap_or("")),
        escape(own["ed25519"].as_str().unwrap_or("")),
        escape(own["master_key"].as_str().unwrap_or("")),
    ));
    ([NO_STORE], Html(html)).into_response()
}

async fn flows(State(s): State<PageState>, headers: HeaderMap) -> Response {
    if !signed_in(&headers, &s.code) {
        return challenge();
    }
    (
        [NO_STORE],
        axum::Json(json!({ "flows": s.ops.flows().await })),
    )
        .into_response()
}

fn wants_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("application/json"))
}

async fn answer(s: PageState, headers: HeaderMap, id: String, matches: bool) -> Response {
    if !signed_in(&headers, &s.code) {
        return challenge();
    }
    let res = s.ops.answer(&id, matches).await;
    if wants_json(&headers) {
        return match res {
            Ok(()) => axum::Json(json!({ "ok": true })).into_response(),
            Err(e) => (
                StatusCode::CONFLICT,
                axum::Json(json!({ "ok": false, "error": e })),
            )
                .into_response(),
        };
    }
    match res {
        Ok(()) => (
            StatusCode::SEE_OTHER,
            [(header::LOCATION, "/_stroma/verify")],
        )
            .into_response(),
        Err(e) => (
            StatusCode::CONFLICT,
            Html(format!(
                "<p>{}</p><p><a href=\"/_stroma/verify\">Back</a></p>",
                escape(&e)
            )),
        )
            .into_response(),
    }
}

async fn confirm(
    State(s): State<PageState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    answer(s, headers, id, true).await
}

async fn mismatch(
    State(s): State<PageState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    answer(s, headers, id, false).await
}

async fn room_keys(
    State(s): State<PageState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !signed_in(&headers, &s.code) {
        return challenge();
    }
    let keys: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({ "error": e.to_string() })),
            )
                .into_response();
        }
    };
    match s.ops.import_room_keys(keys).await {
        Ok(v) => axum::Json(v).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, axum::Json(json!({ "error": e }))).into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct UserQuery {
    user: String,
}

async fn identity(
    State(s): State<PageState>,
    headers: HeaderMap,
    Query(q): Query<UserQuery>,
) -> Response {
    if !signed_in(&headers, &s.code) {
        return challenge();
    }
    let Ok(user) = UserId::parse(&q.user) else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({ "error": "user: a full Matrix ID" })),
        )
            .into_response();
    };
    match s.ops.identity(&user).await {
        Ok(v) => ([NO_STORE], axum::Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, axum::Json(json!({ "error": e }))).into_response(),
    }
}

async fn own(State(s): State<PageState>, headers: HeaderMap) -> Response {
    if !signed_in(&headers, &s.code) {
        return challenge();
    }
    axum::Json(s.ops.own().await).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use std::sync::Mutex;
    use tower::ServiceExt;

    #[derive(Debug, Default)]
    struct Fake {
        answers: Mutex<Vec<(String, bool)>>,
    }

    #[async_trait]
    impl DeviceOps for Fake {
        async fn flows(&self) -> Vec<FlowView> {
            vec![FlowView {
                id: "f1".into(),
                user: "@alice:acme.example".into(),
                device: "DEVA".into(),
                state: "emojis".into(),
                emojis: vec![("🐶".into(), "Dog".into()); 7],
                decimals: Some((1, 2, 3)),
                started_ms: 0,
            }]
        }
        async fn answer(&self, flow: &str, matches: bool) -> Result<(), String> {
            self.answers.lock().unwrap().push((flow.into(), matches));
            Ok(())
        }
        async fn import_room_keys(&self, _keys: Value) -> Result<Value, String> {
            Ok(json!({ "imported": 0, "total": 0 }))
        }
        async fn identity(&self, user: &UserId) -> Result<Value, String> {
            Ok(json!({ "user": user.as_str() }))
        }
        async fn own(&self) -> Value {
            json!({ "user_id": "@stroma_device:acme.example", "device_id": "STROMA1" })
        }
    }

    fn basic(code: &str) -> String {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let input = format!("stroma:{code}");
        let bytes = input.as_bytes();
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        format!("Basic {out}")
    }

    #[tokio::test]
    async fn the_page_needs_its_code_and_relays_the_human_answer() {
        let fake = Arc::new(Fake::default());
        let app = router(fake.clone(), "s3cret-code".into());
        let res = app
            .clone()
            .oneshot(Request::get("/_stroma/verify").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        let res = app
            .clone()
            .oneshot(
                Request::get("/_stroma/verify")
                    .header("authorization", basic("wrong"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        let res = app
            .clone()
            .oneshot(
                Request::get("/_stroma/verify")
                    .header("authorization", basic("s3cret-code"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let html = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec())
            .unwrap();
        assert!(
            html.contains("🐶")
                && html.contains("@alice:acme.example")
                && html.contains("They match")
        );
        let res = app
            .clone()
            .oneshot(
                Request::post("/_stroma/verify/flows/f1/confirm")
                    .header("authorization", basic("s3cret-code"))
                    .header("accept", "application/json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let res = app
            .oneshot(
                Request::post("/_stroma/verify/flows/f1/mismatch")
                    .header("authorization", basic("s3cret-code"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            *fake.answers.lock().unwrap(),
            vec![("f1".to_owned(), true), ("f1".to_owned(), false)]
        );
    }

    #[test]
    fn base64_and_comparison() {
        assert_eq!(b64_decode("c3Ryb21hOmFiYw==").unwrap(), b"stroma:abc");
        assert!(same(b"abc", b"abc") && !same(b"abc", b"abd") && !same(b"ab", b"abc"));
    }
}
