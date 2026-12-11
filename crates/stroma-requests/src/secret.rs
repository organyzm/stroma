// SPDX-License-Identifier: AGPL-3.0-or-later
//! Secrets by a one-time link (stroma-16, Julien's decision 15).
//!
//! A secret (a field `writeOnly` of an action's input) is never asked nor
//! taken in a message: a message stays in the room's history. When a form
//! reaches one, Stroma sends, in the person's command center, a link to a
//! page of its own, `/_stroma/secret/<token>` (served by stroma-daemon on the
//! API's origin):
//!
//! - the token names one person, one action, one field and one form; it is
//!   valid [`LINK_TTL_MS`] (10 minutes) and **once**: only its SHA-256 is kept;
//! - the page is minimal (no script, nothing from elsewhere, no referrer); the
//!   secret posted there is sealed at once in the form ([`crate::form`]) and
//!   never written anywhere else; the command center gets a confirmation (never
//!   the value) and the next question;
//! - the call that uses it is the person's confirmation from their device, as
//!   for any request, and the journal keeps `[secret]` (`writeOnly`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Form, Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use stroma_graph::UserId;
use tokio::sync::mpsc;

/// How long a link is valid.
pub const LINK_TTL_MS: i64 = 10 * 60_000;

/// Where the page is served.
pub const SECRET_PATH: &str = "/_stroma/secret";

/// A secret posted on its page, for the form it belongs to.
#[derive(Clone)]
pub struct SecretReceived {
    pub user: UserId,
    /// The form (its thread root).
    pub root: String,
    pub room: String,
    pub field: String,
    pub value: String,
}

impl std::fmt::Debug for SecretReceived {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretReceived")
            .field("user", &self.user)
            .field("root", &self.root)
            .field("field", &self.field)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
struct Link {
    user: UserId,
    action: String,
    field: String,
    root: String,
    room: String,
    expires_ms: i64,
}

/// The links given and not used yet.
#[derive(Debug)]
pub struct SecretLinks {
    links: Mutex<BTreeMap<Vec<u8>, Link>>,
    /// The API's public URL (`[api] public_url`): where the links point.
    base: Option<String>,
    tx: mpsc::UnboundedSender<SecretReceived>,
    rx: Mutex<Option<mpsc::UnboundedReceiver<SecretReceived>>>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn hash(token: &str) -> Vec<u8> {
    digest(&SHA256, token.as_bytes()).as_ref().to_vec()
}

fn token() -> String {
    let mut b = [0u8; 24];
    SystemRandom::new().fill(&mut b).expect("random token");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl SecretLinks {
    pub fn new(base: Option<String>) -> Arc<Self> {
        let (tx, rx) = mpsc::unbounded_channel();
        Arc::new(Self {
            links: Mutex::new(BTreeMap::new()),
            base: base.map(|b| b.trim_end_matches('/').to_owned()),
            tx,
            rx: Mutex::new(Some(rx)),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<Vec<u8>, Link>> {
        self.links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The secrets posted, once (the device client reads them).
    pub fn receiver(&self) -> Option<mpsc::UnboundedReceiver<SecretReceived>> {
        self.rx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    /// A one-time link for `field` of `action`, for `user`'s form `root`.
    /// `None` without a public URL (the page cannot be reached).
    pub fn issue(
        &self,
        user: &UserId,
        action: &str,
        field: &str,
        root: &str,
        room: &str,
    ) -> Option<String> {
        let base = self.base.as_ref()?;
        let t = token();
        let now = now_ms();
        let mut links = self.lock();
        links.retain(|_, l| l.expires_ms > now);
        links.insert(
            hash(&t),
            Link {
                user: user.clone(),
                action: action.to_owned(),
                field: field.to_owned(),
                root: root.to_owned(),
                room: room.to_owned(),
                expires_ms: now + LINK_TTL_MS,
            },
        );
        Some(format!("{base}{SECRET_PATH}/{t}"))
    }

    fn peek(&self, t: &str) -> Option<Link> {
        let now = now_ms();
        self.lock()
            .get(&hash(t))
            .filter(|l| l.expires_ms > now)
            .cloned()
    }

    /// Uses a link: its secret goes to the form; the link is gone.
    pub fn take(&self, t: &str, value: String) -> Result<(), &'static str> {
        let now = now_ms();
        let link = self
            .lock()
            .remove(&hash(t))
            .filter(|l| l.expires_ms > now)
            .ok_or("This link is not valid any more (used, expired or unknown).")?;
        self.tx
            .send(SecretReceived {
                user: link.user,
                root: link.root,
                room: link.room,
                field: link.field,
                value,
            })
            .map_err(|_| "Stroma cannot take it right now: try again from your command center.")
    }
}

const STYLE: &str = "body{font:16px/1.5 system-ui,sans-serif;max-width:32rem;margin:4rem auto;padding:0 1rem;color:#1b1b1f}\
h1{font-size:1.3rem}code{background:#f0f0f3;padding:0 .3rem;border-radius:4px}\
input{width:100%;font:inherit;padding:.6rem;margin:.5rem 0 1rem;box-sizing:border-box}\
button{font:inherit;padding:.6rem 1.2rem;border:0;border-radius:6px;background:#3b3bd4;color:#fff}\
.note{color:#555;font-size:.9rem}";

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn page(status: StatusCode, body: String) -> Response {
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\">\
         <meta name=\"referrer\" content=\"no-referrer\"><title>Stroma — a secret</title><style>{STYLE}</style></head><body>{body}</body></html>"
    );
    (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'",
            ),
            (header::X_FRAME_OPTIONS, "DENY"),
        ],
        html,
    )
        .into_response()
}

async fn show(State(links): State<Arc<SecretLinks>>, Path(t): Path<String>) -> Response {
    match links.peek(&t) {
        Some(l) => page(
            StatusCode::OK,
            format!(
                "<h1>A secret for <code>{}</code></h1><p>{}, Stroma asks <b>{}</b>. Type it here: it goes to Stroma only, \
                 never into a message, and this link works once.</p>\
                 <form method=\"post\"><label>{}<input type=\"password\" name=\"value\" autocomplete=\"off\" required autofocus></label>\
                 <button type=\"submit\">Send to Stroma</button></form>\
                 <p class=\"note\">Then go back to your command center: Stroma confirms there and goes on.</p>",
                esc(&l.action),
                esc(l.user.as_str()),
                esc(&l.field),
                esc(&l.field)
            ),
        ),
        None => page(
            StatusCode::GONE,
            "<h1>This link is not valid any more</h1><p>It was used, it expired (10 minutes), or it never existed. \
             Ask again from your command center.</p>"
                .into(),
        ),
    }
}

#[derive(Deserialize)]
struct Posted {
    value: String,
}

async fn post(
    State(links): State<Arc<SecretLinks>>,
    Path(t): Path<String>,
    Form(p): Form<Posted>,
) -> Response {
    if p.value.is_empty() {
        return page(
            StatusCode::BAD_REQUEST,
            "<h1>Nothing typed</h1><p>Go back and type it.</p>".into(),
        );
    }
    match links.take(&t, p.value) {
        Ok(()) => page(
            StatusCode::OK,
            "<h1>Received</h1><p>Stroma has it, sealed. Go back to your command center: it confirms there and goes on.</p>"
                .into(),
        ),
        Err(why) => page(StatusCode::GONE, format!("<h1>Not taken</h1><p>{}</p>", esc(why))),
    }
}

/// `GET` and `POST /_stroma/secret/{token}`.
pub fn router(links: Arc<SecretLinks>) -> Router {
    Router::new()
        .route(&format!("{SECRET_PATH}/{{token}}"), get(show).post(post))
        .with_state(links)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn a_link_works_once_and_its_value_goes_to_the_form_only() {
        let links = SecretLinks::new(Some("https://stroma.acme.example/".into()));
        let mut rx = links.receiver().unwrap();
        let alice = UserId::parse("@alice:acme.example").unwrap();
        let url = links
            .issue(&alice, "account.set", "account", "$root", "!c")
            .unwrap();
        assert!(
            url.starts_with("https://stroma.acme.example/_stroma/secret/"),
            "{url}"
        );
        let path = url.trim_start_matches("https://stroma.acme.example");
        let app = router(links.clone());
        let res = app
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
        let post = |p: &str| {
            Request::post(p)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("value=hunter2"))
                .unwrap()
        };
        let res = app.clone().oneshot(post(path)).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let got = rx.recv().await.unwrap();
        assert_eq!(
            (got.root.as_str(), got.field.as_str(), got.value.as_str()),
            ("$root", "account", "hunter2")
        );
        assert!(
            !format!("{got:?}").contains("hunter2"),
            "never in a log line"
        );
        // Once.
        let res = app.clone().oneshot(post(path)).await.unwrap();
        assert_eq!(res.status(), StatusCode::GONE);
        let res = app
            .oneshot(
                Request::get("/_stroma/secret/nope")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::GONE);
        // No public URL: no link.
        assert!(
            SecretLinks::new(None)
                .issue(&alice, "a", "b", "$r", "!c")
                .is_none()
        );
    }
}
