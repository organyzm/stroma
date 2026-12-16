// SPDX-License-Identifier: AGPL-3.0-or-later
//! The pages and routes of channels: linking a person (a one-time link, then her sign-in at the
//! authentication service, which gives the connector a session of her own), choosing the node of a place
//! (`!connect`), the services' own sign-in (an installation in a host, an identity), the JSON API for
//! applications (`/_stroma/v1/channels…`), and the fake service's routes (tests, the bench).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use stroma_actions::{CallOutcome, CallRequest};
use stroma_api::Sessions;
use stroma_api::routes::error;
use stroma_graph::{Actor, NodeKey, UserId};

use crate::matrix::{hash, pkce_s256, random_token};
use crate::model::{ExtUser, Inbound};
use crate::seal::Session;
use crate::store::Pending;
use crate::{
    CHANNEL_ATTACH_HOST, CHANNEL_LINK, Channels, IDENTITY_BIND, PENDING_TTL_MS, TOKEN_TTL_MS,
};

/// A sign-in in progress.
#[derive(Debug, Clone)]
pub(crate) enum Flow {
    /// At the authentication service: the person's session for an outside account she proved.
    Bind {
        channel: String,
        external_id: String,
        name: String,
        verifier: String,
        device: String,
        user: Option<UserId>,
        at: Instant,
    },
    /// At the outside service: an installation in a host (`install`: the node) or an identity.
    Service {
        channel: String,
        install: Option<NodeKey>,
        user: UserId,
        at: Instant,
    },
}

const FLOW_TTL_SECS: u64 = 900;

#[derive(Debug, Clone)]
struct Web {
    ch: Arc<Channels>,
    sessions: Sessions,
}

/// Every route of channels.
pub fn router(ch: Arc<Channels>, sessions: Sessions) -> Router {
    let st = Web { ch, sessions };
    let pages = Router::new()
        .route(
            "/_stroma/channels/link/{token}",
            get(link_page).post(link_go),
        )
        .route("/_stroma/channels/mas/callback", get(mas_callback))
        .route(
            "/_stroma/channels/connect/{token}",
            get(connect_page).post(connect_form),
        )
        .route("/_stroma/channels/oauth/callback", get(oauth_callback))
        .route("/_stroma/channels/fake/{account}/inject", post(fake_inject))
        .route("/_stroma/channels/fake/{account}/ops", get(fake_ops))
        .route("/_stroma/channels/fake/{account}/caps", post(fake_caps))
        .route("/_stroma/channels/fake/{account}/place", post(fake_place))
        .route(
            "/_stroma/channels/fake/{account}/authorize",
            get(fake_authorize),
        )
        .with_state(st.clone());
    let api = stroma_api::versioned(
        Router::new()
            .route("/channels", get(api_channels))
            .route("/channels/links", get(api_links))
            .route("/channels/links/{id}/invite", get(api_invite))
            .route("/channels/hosts", get(api_hosts))
            .route("/channels/link/{token}", get(api_link_peek))
            .route("/channels/identities", get(api_identities))
            .route(
                "/channels/connect/{token}",
                get(api_connect).post(api_connect_post),
            )
            .route("/channels/{channel}/install", post(api_install))
            .route("/channels/{channel}/identity", post(api_identity))
            .with_state(st),
    );
    pages.merge(api)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn page(status: StatusCode, title: &str, body: &str) -> Response {
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><meta name=\"referrer\" content=\"no-referrer\"><title>{t}</title><style>body{{font-family:system-ui,sans-serif;max-width:40rem;margin:3rem auto;padding:0 1rem;line-height:1.5}}button{{font-size:1rem;padding:.5rem 1rem}}li{{margin:.4rem 0}}</style></head><body><h1>{t}</h1>{body}</body></html>",
        t = esc(title)
    );
    let mut r = (status, Html(html)).into_response();
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    r
}

/// The words of a small page (its tags dropped, its entities back), for an application's query.
fn plain(html: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    for c in html.chars() {
        match c {
            '<' => tag = true,
            '>' => tag = false,
            _ if !tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
        .trim()
        .chars()
        .take(300)
        .collect()
}

fn redirect(url: &str) -> Response {
    let mut r = StatusCode::SEE_OTHER.into_response();
    if let Ok(v) = header::HeaderValue::from_str(url) {
        r.headers_mut().insert(header::LOCATION, v);
    }
    r
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
}

impl Web {
    fn actor(&self, headers: &HeaderMap) -> Option<Actor> {
        bearer(headers).and_then(|t| self.sessions.actor(t))
    }

    fn mas_redirect(&self) -> String {
        format!(
            "{}/_stroma/channels/mas/callback",
            self.ch.cfg.public_url.trim_end_matches('/')
        )
    }

    fn oauth_redirect(&self) -> String {
        format!(
            "{}/_stroma/channels/oauth/callback",
            self.ch.cfg.public_url.trim_end_matches('/')
        )
    }

    /// The end of a sign-in: the application's page when it has one (`[channels] done_page`, the outcome
    /// in its query: `outcome` done | held | expired | failed, `channel`, `call` of a held call,
    /// `reason` in plain words), else Stroma's own page.
    fn done(&self, channel: &str, status: StatusCode, title: &str, body: &str) -> Response {
        let Some(mut u) = self
            .ch
            .cfg
            .done_page
            .as_deref()
            .and_then(|p| reqwest::Url::parse(p).ok())
        else {
            return page(status, title, body);
        };
        let outcome = match status {
            StatusCode::OK => "done",
            StatusCode::ACCEPTED => "held",
            StatusCode::BAD_REQUEST if title.contains("expired") => "expired",
            _ => "failed",
        };
        let call = body
            .split("<!-- call:")
            .nth(1)
            .and_then(|r| r.split(" -->").next())
            .unwrap_or_default()
            .to_owned();
        {
            let mut q = u.query_pairs_mut();
            q.append_pair("outcome", outcome);
            if !channel.is_empty() {
                q.append_pair("channel", channel);
            }
            if !call.is_empty() {
                q.append_pair("call", &call);
            }
            if outcome == "failed" {
                q.append_pair("reason", &plain(body));
            }
        }
        redirect(u.as_str())
    }
    fn put_flow(&self, state: &str, f: Flow) {
        let mut m = self.ch.flows.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, f| match f {
            Flow::Bind { at, .. } | Flow::Service { at, .. } => {
                at.elapsed().as_secs() < FLOW_TTL_SECS
            }
        });
        m.insert(state.to_owned(), f);
    }

    fn take_flow(&self, state: &str) -> Option<Flow> {
        if state.is_empty() {
            return None;
        }
        self.ch
            .flows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(state)
    }

    /// Off to the authentication service: the person signs in, the connector gets a session of its own
    /// for her (a device named "<Channel> (connector)").
    async fn start_bind(
        &self,
        channel: &str,
        external_id: &str,
        name: &str,
        user: Option<UserId>,
    ) -> Response {
        let Some(mas) = &self.ch.mas else {
            return page(
                StatusCode::NOT_FOUND,
                "Not available",
                "<p>This Stroma has no sign-in for channels ([channels.mas] or [mcp.mas]).</p>",
            );
        };
        let state = random_token("cs_");
        let verifier = random_token("v_");
        let device = uuid::Uuid::new_v4().simple().to_string()[..10].to_uppercase();
        let url = match mas
            .authorize_url(
                &self.mas_redirect(),
                &state,
                &pkce_s256(&verifier),
                &device,
                user.as_ref(),
            )
            .await
        {
            Ok(u) => u,
            Err(e) => {
                return page(
                    StatusCode::BAD_GATEWAY,
                    "Sign-in unavailable",
                    &format!("<p>{}</p>", esc(&e)),
                );
            }
        };
        self.put_flow(
            &state,
            Flow::Bind {
                channel: channel.to_owned(),
                external_id: external_id.to_owned(),
                name: name.to_owned(),
                verifier,
                device,
                user,
                at: Instant::now(),
            },
        );
        redirect(&url)
    }
}

async fn link_page(State(w): State<Web>, Path(token): Path<String>) -> Response {
    let Ok(Some(t)) =
        w.ch.store
            .token_peek(&hash(&token), Channels::now_ms())
            .await
    else {
        return page(
            StatusCode::NOT_FOUND,
            "Link expired",
            "<p>This link is unknown, used or expired: ask the connector again.</p>",
        );
    };
    if t.kind != "link" {
        return page(
            StatusCode::NOT_FOUND,
            "Link expired",
            "<p>This link is unknown, used or expired.</p>",
        );
    }
    let label =
        w.ch.account(&t.channel)
            .map(|a| a.adapter.label().to_owned())
            .unwrap_or_default();
    let name = t
        .data
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    // Nothing happens on GET (link previews of the services open it): a button goes on.
    page(
        StatusCode::OK,
        &format!("Link your {label} account"),
        &format!(
            "<p>The {l} account <b>{n}</b> will write in your name in the spaces connected to {l}, with a session of its own in your list of devices (\"{l} (connector)\"), which you can close at any time.</p><p>Sign in with your Matrix account to link it. Never do it for an account that is not yours.</p><form method=\"post\"><button type=\"submit\">Sign in and link</button></form>",
            l = esc(&label),
            n = esc(name)
        ),
    )
}

async fn link_go(State(w): State<Web>, Path(token): Path<String>) -> Response {
    let Ok(Some(t)) =
        w.ch.store
            .token_take(&hash(&token), Channels::now_ms())
            .await
    else {
        return page(
            StatusCode::NOT_FOUND,
            "Link expired",
            "<p>This link is unknown, used or expired: ask the connector again.</p>",
        );
    };
    if t.kind != "link" {
        return page(
            StatusCode::NOT_FOUND,
            "Link expired",
            "<p>This link is unknown, used or expired.</p>",
        );
    }
    let ext = t
        .data
        .get("external_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let name = t
        .data
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    w.start_bind(&t.channel, &ext, &name, None).await
}

async fn mas_callback(State(w): State<Web>, Query(q): Query<HashMap<String, String>>) -> Response {
    let state = q.get("state").cloned().unwrap_or_default();
    let Some(Flow::Bind {
        channel,
        external_id,
        name,
        verifier,
        device,
        user: expected,
        ..
    }) = w.take_flow(&state)
    else {
        return w.done(
            "",
            StatusCode::BAD_REQUEST,
            "Sign-in expired",
            "<p>Start again from the connector.</p>",
        );
    };
    if let Some(e) = q.get("error") {
        return w.done(
            &channel,
            StatusCode::FORBIDDEN,
            "Sign-in refused",
            &format!("<p>{}</p>", esc(e)),
        );
    }
    let (Some(mas), Some(code)) = (&w.ch.mas, q.get("code")) else {
        return w.done(
            &channel,
            StatusCode::BAD_REQUEST,
            "Sign-in failed",
            "<p>No code.</p>",
        );
    };
    let now = Channels::now_ms();
    let session: Session = match mas
        .exchange(code, &w.mas_redirect(), &verifier, &device, now)
        .await
    {
        Ok(s) => s,
        Err(e) => {
            return w.done(
                &channel,
                StatusCode::BAD_GATEWAY,
                "Sign-in failed",
                &format!("<p>{}</p>", esc(&e)),
            );
        }
    };
    let (user, dev) = match w.ch.hs.whoami(&session.access_token).await {
        Ok(x) => x,
        Err(e) => {
            let _ = mas.revoke(&session).await;
            return w.done(
                &channel,
                StatusCode::BAD_GATEWAY,
                "Sign-in failed",
                &format!("<p>{}</p>", esc(&e.to_string())),
            );
        }
    };
    if expected.as_ref().is_some_and(|u| u != &user) {
        let _ = mas.revoke(&session).await;
        return w.done(
            &channel,
            StatusCode::FORBIDDEN,
            "Another account",
            "<p>Sign in with the account that started.</p>",
        );
    }
    let Some(acc) = w.ch.account(&channel).cloned() else {
        return w.done(&channel, StatusCode::NOT_FOUND, "Unknown channel", "");
    };
    let label = acc.adapter.label().to_owned();
    let device_id = if dev.is_empty() { device } else { dev };
    let _ =
        w.ch.hs
            .name_device(
                &session.access_token,
                &device_id,
                &format!("{label} (connector)"),
            )
            .await;
    let pid = format!("clp_{}", uuid::Uuid::now_v7().simple());
    let sealed = match w.ch.sealer.seal(
        &Session {
            device_id: device_id.clone(),
            ..session.clone()
        },
        &pid,
    ) {
        Ok(s) => s,
        Err(e) => {
            return w.done(
                &channel,
                StatusCode::INTERNAL_SERVER_ERROR,
                "Sign-in failed",
                &format!("<p>{}</p>", esc(&e.to_string())),
            );
        }
    };
    let pending = Pending {
        id: pid.clone(),
        platform: acc.adapter.platform().to_owned(),
        external_id: external_id.clone(),
        name,
        user: user.clone(),
        device_id,
        session: sealed,
        expires_at_ms: now + PENDING_TTL_MS,
    };
    if let Err(e) = w.ch.store.pending_put(&pending).await {
        let _ = mas.revoke(&session).await;
        return w.done(
            &channel,
            StatusCode::SERVICE_UNAVAILABLE,
            "Sign-in failed",
            &format!("<p>{}</p>", esc(&e.to_string())),
        );
    }
    let Some(pipeline) = w.ch.pipeline() else {
        return w.done(&channel, StatusCode::SERVICE_UNAVAILABLE, "Not ready", "");
    };
    let r = pipeline
        .call(CallRequest {
            actor: Actor::person(user.clone()),
            action: IDENTITY_BIND.into(),
            input: json!({ "channel": channel, "external_id": external_id, "pending": pid }),
        })
        .await;
    match r {
        Ok(CallOutcome::Done { .. }) => w.done(&channel,
            StatusCode::OK,
            "Linked",
            &format!(
                "<p>Your {} account is linked to <b>{}</b>. You can close this page.</p>",
                esc(&label),
                esc(user.as_str())
            ),
        ),
        Ok(CallOutcome::Held { call_id, .. }) => w.done(&channel,
            StatusCode::ACCEPTED,
            "Confirm from your device",
            &format!(
                "<p>Linking your {} account waits for your confirmation from your own verified device: answer it in your Impulse room (call <code>{}</code>).</p><!-- call:{} -->",
                esc(&label),
                esc(&call_id),
                esc(&call_id)
            ),
        ),
        Err(f) => {
            let _ = mas.revoke(&session).await;
            w.done(&channel,
                StatusCode::FORBIDDEN,
                "Not linked",
                &format!("<p>{}</p>", esc(&f.error.to_string())),
            )
        }
    }
}

/// The nodes this person may connect a place to, with who of the place would see it without being a member.
async fn choices(ch: &Channels, channel: &str, place: &str, user: &UserId) -> Value {
    let Some(acc) = ch.account(channel) else {
        return json!({ "nodes": [], "members": [] });
    };
    let platform = acc.adapter.platform().to_owned();
    let members = acc.adapter.members(place).await.unwrap_or_default();
    let mut people: Vec<(ExtUser, Option<UserId>)> = Vec::new();
    for m in members {
        let bound = ch
            .store
            .identity(&platform, &m.id)
            .await
            .ok()
            .flatten()
            .map(|(i, _)| i.user);
        people.push((m, bound));
    }
    let linked: Vec<NodeKey> = ch
        .store
        .live_links()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|l| l.channel == channel)
        .map(|l| l.node)
        .collect();
    let mut nodes = Vec::new();
    for key in ch
        .queries
        .nodes_with_role(user, &ch.cfg.manager_roles)
        .await
        .unwrap_or_default()
    {
        if linked.contains(&key) {
            continue;
        }
        let Some(n) = ch.node(&key).await else {
            continue;
        };
        if ch.encrypted(&n) || ch.archived(&key).await {
            continue;
        }
        if !ch
            .access
            .explain(user, &ch.cfg.manage_permission, &key)
            .await
            .is_ok_and(|e| e.allowed)
        {
            continue;
        }
        let audience = ch.access.audience(&key).await.unwrap_or_default();
        let outsiders: Vec<&str> = people
            .iter()
            .filter(|(_, b)| !b.as_ref().is_some_and(|u| audience.members.contains(u)))
            .map(|(m, _)| {
                if m.name.is_empty() {
                    m.id.as_str()
                } else {
                    m.name.as_str()
                }
            })
            .collect();
        nodes.push(json!({ "id": n.id().to_string(), "key": key.as_str(), "name": n.name, "kind": n.kind.as_str(), "outsiders": outsiders }));
        if nodes.len() >= 200 {
            break;
        }
    }
    let members: Vec<Value> = people
        .iter()
        .map(|(m, b)| json!({ "id": m.id, "name": m.name, "linked_as": b.as_ref().map(UserId::as_str) }))
        .collect();
    json!({ "channel": channel, "place": place, "user": user.as_str(), "nodes": nodes, "members": members })
}

async fn connect_data(ch: &Channels, token: &str) -> Option<(String, String, UserId, Value)> {
    let t = ch
        .store
        .token_peek(&hash(token), Channels::now_ms())
        .await
        .ok()??;
    if t.kind != "connect" {
        return None;
    }
    let place = t.data.get("place").and_then(Value::as_str)?.to_owned();
    let user = UserId::parse(t.data.get("user").and_then(Value::as_str)?).ok()?;
    let data = choices(ch, &t.channel, &place, &user).await;
    Some((t.channel, place, user, data))
}

async fn connect_page(State(w): State<Web>, Path(token): Path<String>) -> Response {
    let Some((channel, _place, user, data)) = connect_data(&w.ch, &token).await else {
        return page(
            StatusCode::NOT_FOUND,
            "Link expired",
            "<p>This link is unknown, used or expired: write the command again in the place.</p>",
        );
    };
    let label =
        w.ch.account(&channel)
            .map(|a| a.adapter.label().to_owned())
            .unwrap_or_default();
    let nodes = data["nodes"].as_array().cloned().unwrap_or_default();
    let mut body = format!(
        "<p>Signed in as <b>{}</b>. Choose the space this {} place connects to: what is written there will be written here, and back.</p>",
        esc(user.as_str()),
        esc(&label)
    );
    if nodes.is_empty() {
        body.push_str("<p>You manage no space this place could connect to (a space of an encrypted kind is never connected).</p>");
        return page(StatusCode::OK, "Connect a place", &body);
    }
    body.push_str("<form method=\"post\"><ul>");
    for n in &nodes {
        let out = n["outsiders"].as_array().map_or(0, Vec::len);
        let warn = if out > 0 {
            format!(
                " — <b>{out} people who are not members will see everything said there; they enter as guests.</b>"
            )
        } else {
            String::new()
        };
        body.push_str(&format!(
            "<li><label><input type=\"radio\" name=\"node\" value=\"{k}\" required> {name} <small>({kind})</small>{warn}</label></li>",
            k = esc(n["key"].as_str().unwrap_or_default()),
            name = esc(n["name"].as_str().unwrap_or_default()),
            kind = esc(n["kind"].as_str().unwrap_or_default()),
        ));
    }
    body.push_str("</ul><button type=\"submit\">Connect</button></form>");
    page(StatusCode::OK, "Connect a place", &body)
}

#[derive(Debug, Deserialize)]
struct NodeForm {
    node: String,
}

async fn do_connect(
    ch: &Channels,
    token: &str,
    node: &str,
) -> Result<Value, (StatusCode, String, String)> {
    let gone = || {
        (
            StatusCode::NOT_FOUND,
            "expired".to_owned(),
            "this link is unknown, used or expired".to_owned(),
        )
    };
    let t = ch
        .store
        .token_take(&hash(token), Channels::now_ms())
        .await
        .ok()
        .flatten()
        .ok_or_else(gone)?;
    if t.kind != "connect" || ch.account(&t.channel).is_none() {
        return Err(gone());
    }
    let place = t
        .data
        .get("place")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let user = t
        .data
        .get("user")
        .and_then(Value::as_str)
        .and_then(|u| UserId::parse(u).ok())
        .ok_or_else(gone)?;
    let pipeline = ch.pipeline().ok_or((
        StatusCode::SERVICE_UNAVAILABLE,
        "not_ready".into(),
        "not started".into(),
    ))?;
    let r = pipeline
        .call(CallRequest {
            actor: Actor::person(user),
            action: CHANNEL_LINK.into(),
            input: json!({ "node": node, "channel": t.channel, "place": place, "place_name": place }),
        })
        .await;
    match r {
        Ok(CallOutcome::Done {
            call_id, output, ..
        }) => Ok(json!({ "status": "done", "call_id": call_id, "output": output })),
        Ok(CallOutcome::Held { call_id, reason }) => {
            Ok(json!({ "status": "held", "call_id": call_id, "reason": reason }))
        }
        Err(f) => {
            let code = if matches!(f.error, stroma_actions::CallError::Refused(_)) {
                "refused"
            } else {
                "failed"
            };
            Err((StatusCode::FORBIDDEN, code.to_owned(), f.error.to_string()))
        }
    }
}

async fn connect_form(
    State(w): State<Web>,
    Path(token): Path<String>,
    Form(f): Form<NodeForm>,
) -> Response {
    match do_connect(&w.ch, &token, &f.node).await {
        Ok(v) if v["status"] == "done" => page(
            StatusCode::OK,
            "Connected",
            "<p>The place is connected. You can close this page.</p>",
        ),
        Ok(v) => page(
            StatusCode::ACCEPTED,
            "Waiting",
            &format!("<p>{}</p>", esc(v["reason"].as_str().unwrap_or_default())),
        ),
        Err((s, _, why)) => page(s, "Not connected", &format!("<p>{}</p>", esc(&why))),
    }
}

async fn api_connect(State(w): State<Web>, Path(token): Path<String>) -> Response {
    match connect_data(&w.ch, &token).await {
        Some((_, _, _, data)) => Json(data).into_response(),
        None => error(
            StatusCode::NOT_FOUND,
            "expired",
            "this link is unknown, used or expired",
        ),
    }
}

async fn api_connect_post(
    State(w): State<Web>,
    Path(token): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let node = body
        .get("node")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    match do_connect(&w.ch, &token, &node).await {
        Ok(v) => {
            let s = if v["status"] == "done" {
                StatusCode::OK
            } else {
                StatusCode::ACCEPTED
            };
            (s, Json(v)).into_response()
        }
        Err((s, code, why)) => error(s, &code, why),
    }
}

async fn api_channels(State(w): State<Web>, headers: HeaderMap) -> Response {
    if w.actor(&headers).is_none() {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
    }
    let list: Vec<Value> = w
        .ch
        .accounts
        .values()
        .map(|a| json!({ "id": a.id, "platform": a.adapter.platform(), "label": a.adapter.label(), "caps": a.adapter.caps(),
                         "contact": a.contact.clone().or_else(|| a.adapter.contact()) }))
        .collect();
    Json(json!({ "channels": list })).into_response()
}

#[derive(Debug, Deserialize)]
struct LinksQuery {
    node: Option<String>,
}

async fn api_links(
    State(w): State<Web>,
    headers: HeaderMap,
    Query(q): Query<LinksQuery>,
) -> Response {
    let Some(actor) = w.actor(&headers) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
    };
    let want = match &q.node {
        Some(n) => match w.ch.resolve(n).await {
            Some(k) => Some(k),
            None => return error(StatusCode::NOT_FOUND, "not_found", format!("no space {n}")),
        },
        None => None,
    };
    let links = match w.ch.store.live_links().await {
        Ok(l) => l,
        Err(e) => return error(StatusCode::SERVICE_UNAVAILABLE, "store", e.to_string()),
    };
    let links: Vec<_> = links
        .into_iter()
        .filter(|l| want.as_ref().is_none_or(|k| &l.node == k))
        .collect();
    let keys: Vec<NodeKey> = links.iter().map(|l| l.node.clone()).collect();
    let visible =
        w.ch.access
            .visible(&actor.user, &keys)
            .await
            .unwrap_or_default();
    let out: Vec<Value> = links
        .iter()
        .filter(|l| visible.contains(&l.node))
        .map(|l| l.view())
        .collect();
    Json(json!({ "links": out })).into_response()
}

/// `GET /channels/links/{id}/invite`: where people join a live linked place again (an invitation link),
/// for who sees its space.
async fn api_invite(State(w): State<Web>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let Some(actor) = w.actor(&headers) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
    };
    let links = match w.ch.store.live_links().await {
        Ok(l) => l,
        Err(e) => return error(StatusCode::SERVICE_UNAVAILABLE, "store", e.to_string()),
    };
    let Some(link) = links.into_iter().find(|l| l.id == id) else {
        return error(StatusCode::NOT_FOUND, "not_found", "no such live link");
    };
    let seen =
        w.ch.access
            .visible(&actor.user, std::slice::from_ref(&link.node))
            .await
            .unwrap_or_default();
    if !seen.contains(&link.node) {
        return error(StatusCode::NOT_FOUND, "not_found", "no such live link");
    }
    let Some(acc) = w.ch.account(&link.channel) else {
        return error(StatusCode::NOT_FOUND, "not_found", "no such channel");
    };
    match acc.adapter.invite(&link.place).await {
        Ok(invite) => Json(json!({ "link": link.id, "channel": link.channel, "invite": invite }))
            .into_response(),
        Err(e) => error(StatusCode::BAD_GATEWAY, "channel", e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct HostsQuery {
    node: String,
}

/// `GET /channels/hosts?node=`: the hosts attached to the space or a space above it (where
/// `channel.create_place` would make its place), for who sees the space.
async fn api_hosts(
    State(w): State<Web>,
    headers: HeaderMap,
    Query(q): Query<HostsQuery>,
) -> Response {
    let Some(actor) = w.actor(&headers) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
    };
    let Some(key) = w.ch.resolve(&q.node).await else {
        return error(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("no space {}", q.node),
        );
    };
    let seen =
        w.ch.access
            .visible(&actor.user, std::slice::from_ref(&key))
            .await
            .unwrap_or_default();
    if !seen.contains(&key) {
        return error(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("no space {}", q.node),
        );
    }
    let mut line = w.ch.ancestors(&key).await;
    line.push(key.clone());
    let mut out = Vec::new();
    for id in w.ch.accounts.keys() {
        if let Ok(hosts) = w.ch.store.hosts(id).await {
            for h in hosts.into_iter().filter(|h| line.contains(&h.node)) {
                out.push(
                    json!({ "channel": h.channel, "host": h.host, "node": h.node.as_str(),
                                 "here": h.node == key, "created_at_ms": h.created_at_ms }),
                );
            }
        }
    }
    Json(json!({ "hosts": out })).into_response()
}

/// `GET /channels/link/{token}` (no session: the one-time link is the proof): what an application's
/// linking page shows before its button (the channel, the outside account's name); nothing is used.
async fn api_link_peek(State(w): State<Web>, Path(token): Path<String>) -> Response {
    match w
        .ch
        .store
        .token_peek(&hash(&token), Channels::now_ms())
        .await
    {
        Ok(Some(t)) if t.kind == "link" => {
            let label =
                w.ch.account(&t.channel)
                    .map(|a| a.adapter.label().to_owned())
                    .unwrap_or_default();
            let name = t
                .data
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Json(json!({ "channel": t.channel, "label": label, "name": name,
                         "expires_at_ms": t.expires_at_ms }))
            .into_response()
        }
        _ => error(
            StatusCode::NOT_FOUND,
            "expired",
            "this link is unknown, used or expired",
        ),
    }
}

async fn api_identities(State(w): State<Web>, headers: HeaderMap) -> Response {
    let Some(actor) = w.actor(&headers) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
    };
    match w.ch.store.identities_of(&actor.user).await {
        Ok(list) => {
            Json(json!({ "identities": list.iter().map(|i| i.view()).collect::<Vec<_>>() }))
                .into_response()
        }
        Err(e) => error(StatusCode::SERVICE_UNAVAILABLE, "store", e.to_string()),
    }
}

/// The service's sign-in for an installation in a host (`install`) or an identity.
async fn service_start(
    w: &Web,
    headers: &HeaderMap,
    channel: &str,
    install: Option<NodeKey>,
) -> Response {
    let Some(actor) = w.actor(headers) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
    };
    if actor.is_agent() {
        return error(
            StatusCode::FORBIDDEN,
            "denied",
            "an agent never links accounts nor installs connectors",
        );
    }
    let Some(acc) = w.ch.account(channel) else {
        return error(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("no channel {channel}"),
        );
    };
    let state = random_token("co_");
    match acc
        .adapter
        .oauth_url(&state, &w.oauth_redirect(), install.is_some())
    {
        Ok(url) => {
            w.put_flow(
                &state,
                Flow::Service {
                    channel: channel.to_owned(),
                    install,
                    user: actor.user.clone(),
                    at: Instant::now(),
                },
            );
            Json(json!({ "url": url })).into_response()
        }
        Err(e) => error(StatusCode::BAD_REQUEST, "unsupported", e.to_string()),
    }
}

async fn api_install(
    State(w): State<Web>,
    headers: HeaderMap,
    Path(channel): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let raw = body.get("node").and_then(Value::as_str).unwrap_or_default();
    let Some(key) = w.ch.resolve(raw).await else {
        return error(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("no space {raw}"),
        );
    };
    service_start(&w, &headers, &channel, Some(key)).await
}

async fn api_identity(
    State(w): State<Web>,
    headers: HeaderMap,
    Path(channel): Path<String>,
) -> Response {
    if let Some(acc) = w.ch.account(&channel)
        && !acc.adapter.caps().oauth_identity
    {
        return error(
            StatusCode::BAD_REQUEST,
            "unsupported",
            format!(
                "{} has no sign-in of its own: write link to the connector in a private message",
                acc.adapter.label()
            ),
        );
    }
    service_start(&w, &headers, &channel, None).await
}

async fn oauth_callback(
    State(w): State<Web>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let state = q.get("state").cloned().unwrap_or_default();
    let Some(Flow::Service {
        channel,
        install,
        user,
        ..
    }) = w.take_flow(&state)
    else {
        return w.done(
            "",
            StatusCode::BAD_REQUEST,
            "Sign-in expired",
            "<p>Start again from the application.</p>",
        );
    };
    if let Some(e) = q.get("error") {
        return w.done(
            &channel,
            StatusCode::FORBIDDEN,
            "Refused",
            &format!("<p>{}</p>", esc(e)),
        );
    }
    let Some(acc) = w.ch.account(&channel).cloned() else {
        return w.done(&channel, StatusCode::NOT_FOUND, "Unknown channel", "");
    };
    let code = q.get("code").cloned().unwrap_or_default();
    let proof = match acc
        .adapter
        .oauth_finish(&code, &w.oauth_redirect(), &q)
        .await
    {
        Ok(p) => p,
        Err(e) => {
            return w.done(
                &channel,
                StatusCode::BAD_GATEWAY,
                "Sign-in failed",
                &format!("<p>{}</p>", esc(&e.to_string())),
            );
        }
    };
    let label = acc.adapter.label().to_owned();
    let mut said = String::new();
    if let Some(node) = install {
        let Some(host) = proof.host.clone() else {
            return w.done(
                &channel,
                StatusCode::BAD_REQUEST,
                "Not installed",
                "<p>The service gave no host.</p>",
            );
        };
        let token = match w
            .ch
            .token(
                "host",
                &channel,
                json!({ "host": host, "user": user.as_str() }),
                TOKEN_TTL_MS,
            )
            .await
        {
            Ok(t) => t,
            Err(e) => {
                return w.done(
                    &channel,
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Not installed",
                    &format!("<p>{}</p>", esc(&e)),
                );
            }
        };
        let Some(pipeline) = w.ch.pipeline() else {
            return w.done(&channel, StatusCode::SERVICE_UNAVAILABLE, "Not ready", "");
        };
        let r = pipeline
            .call(CallRequest {
                actor: Actor::person(user.clone()),
                action: CHANNEL_ATTACH_HOST.into(),
                input: json!({ "node": node.as_str(), "channel": channel, "host": host, "proof": token }),
            })
            .await;
        match r {
            Ok(CallOutcome::Done { .. }) => said.push_str(&format!(
                "<p>The connector of {} is installed and attached to the organisation.</p>",
                esc(&label)
            )),
            Ok(CallOutcome::Held { reason, .. }) => {
                said.push_str(&format!("<p>{}</p>", esc(&reason)))
            }
            Err(f) => {
                return w.done(
                    &channel,
                    StatusCode::FORBIDDEN,
                    "Not installed",
                    &format!("<p>{}</p>", esc(&f.error.to_string())),
                );
            }
        }
    }
    // The person who signs in with the service is linked too, unless she already is.
    let platform = acc.adapter.platform().to_owned();
    match w.ch.store.identity(&platform, &proof.user.id).await {
        Ok(Some((i, _))) if i.user == user => w.done(
            &channel,
            StatusCode::OK,
            "Done",
            &format!(
                "{said}<p>Your {} account is linked to {}.</p>",
                esc(&label),
                esc(user.as_str())
            ),
        ),
        _ => {
            w.start_bind(&channel, &proof.user.id, &proof.user.name, Some(user))
                .await
        }
    }
}

// ---------------------------------------------------------------- the fake service (tests, bench)

fn fake_of<'a>(
    w: &'a Web,
    account: &str,
    headers: &HeaderMap,
) -> Result<&'a crate::adapters::fake::FakeAdapter, Response> {
    let Some((fake, token)) = w.ch.account(account).and_then(|a| a.fake.as_ref()) else {
        return Err(error(
            StatusCode::NOT_FOUND,
            "not_found",
            "no such fake channel",
        ));
    };
    if token.is_empty() || bearer(headers) != Some(token.as_str()) {
        return Err(error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "the fake channel's token",
        ));
    }
    Ok(fake)
}

async fn fake_inject(
    State(w): State<Web>,
    headers: HeaderMap,
    Path(account): Path<String>,
    Json(ev): Json<Inbound>,
) -> Response {
    match fake_of(&w, &account, &headers) {
        Ok(f) => Json(json!({ "delivered": f.inject(ev).await })).into_response(),
        Err(r) => r,
    }
}

#[derive(Debug, Deserialize)]
struct OpsQuery {
    since: Option<u64>,
}

async fn fake_ops(
    State(w): State<Web>,
    headers: HeaderMap,
    Path(account): Path<String>,
    Query(q): Query<OpsQuery>,
) -> Response {
    match fake_of(&w, &account, &headers) {
        Ok(f) => Json(json!({ "ops": f.ops(q.since.unwrap_or(0)) })).into_response(),
        Err(r) => r,
    }
}

async fn fake_caps(
    State(w): State<Web>,
    headers: HeaderMap,
    Path(account): Path<String>,
    Json(caps): Json<crate::caps::Caps>,
) -> Response {
    match fake_of(&w, &account, &headers) {
        Ok(f) => {
            f.set_caps(caps);
            Json(json!({ "ok": true })).into_response()
        }
        Err(r) => r,
    }
}

#[derive(Debug, Deserialize)]
struct FakePlace {
    place: String,
    #[serde(default)]
    members: Vec<ExtUser>,
    #[serde(default)]
    admin: bool,
}

async fn fake_place(
    State(w): State<Web>,
    headers: HeaderMap,
    Path(account): Path<String>,
    Json(p): Json<FakePlace>,
) -> Response {
    match fake_of(&w, &account, &headers) {
        Ok(f) => {
            f.set_place(&p.place, p.members, p.admin);
            Json(json!({ "ok": true })).into_response()
        }
        Err(r) => r,
    }
}

/// The fake service's sign-in page: it signs in whoever `as` names (and installs in `host`); the test's
/// browser carries the fake channel's token as `token`.
async fn fake_authorize(
    State(w): State<Web>,
    Path(account): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let mut h = HeaderMap::new();
    if let Ok(v) = header::HeaderValue::from_str(&format!(
        "Bearer {}",
        q.get("token").map_or("", String::as_str)
    )) {
        h.insert(header::AUTHORIZATION, v);
    }
    if let Err(r) = fake_of(&w, &account, &h) {
        return r;
    }
    let back = q.get("redirect_uri").cloned().unwrap_or_default();
    let Ok(mut u) = reqwest::Url::parse(&back) else {
        return error(StatusCode::BAD_REQUEST, "invalid", "redirect_uri");
    };
    {
        let mut qp = u.query_pairs_mut();
        qp.append_pair("state", q.get("state").map_or("", String::as_str))
            .append_pair("code", q.get("as").map_or("", String::as_str));
        if let Some(host) = q.get("host") {
            qp.append_pair("guild_id", host);
        }
        if let Some(n) = q.get("name") {
            qp.append_pair("name", n);
        }
    }
    redirect(u.as_str())
}

#[cfg(test)]
mod tests {
    use super::plain;

    #[test]
    fn a_page_in_plain_words_for_an_application() {
        assert_eq!(
            plain("<p>Sign in with the account that <b>started</b> &amp; again.</p>"),
            "Sign in with the account that started & again."
        );
        assert!(plain(&"x".repeat(400)).chars().count() == 300);
    }
}
