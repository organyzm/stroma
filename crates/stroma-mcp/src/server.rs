// SPDX-License-Identifier: AGPL-3.0-or-later
//! The MCP server on `/_stroma/mcp`: the streamable HTTP transport of the
//! Model Context Protocol (protocol versions 2025-11-25, 2025-06-18 and
//! 2025-03-26), JSON answers (no server-sent stream: `GET` answers 405),
//! sessions (`Mcp-Session-Id`), `Origin` checked, OAuth bearer tokens of
//! [`crate::oauth`] only.
//!
//! The signed-in account is an **agent**. Every tool acts for a person who
//! delegated to it ([`crate::tools`]): through `/_stroma/v1` with a session of
//! that person marked as this agent, so through the single write path (the
//! Authorizer as the person, then the delegation Gate), journaled like any call.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};
use stroma_graph::UserId;

use crate::oauth::MCP_PATH;
use crate::tools::Tools;

/// Protocol versions spoken, newest first.
pub const PROTOCOL_VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
const SESSION_HEADER: &str = "mcp-session-id";
const SESSION_TTL: Duration = Duration::from_secs(24 * 3600);

pub const INSTRUCTIONS: &str = "You are signed in to Stroma as an agent account. You act only for people who delegated \
actions to you (whoami lists them), only on their spaces and below, never beyond their own rights. Each delegated action is \
a tool; call_action calls any other action: what was not delegated waits for the person's approval from their own device \
(status held: follow it with get_call). Never ask for passwords, accounts or secrets: actions carrying secrets are never \
offered to agents. You never approve anything.";

#[derive(Debug, Clone)]
pub struct McpServer {
    pub tools: Tools,
    /// Origins of browsers allowed to call the server (besides Stroma's own).
    pub allowed_origins: Vec<String>,
    sessions: Arc<Mutex<HashMap<String, (UserId, Instant)>>>,
}

impl McpServer {
    pub fn new(tools: Tools, allowed_origins: Vec<String>) -> Self {
        Self {
            tools,
            allowed_origins,
            sessions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn origin_ok(&self, headers: &HeaderMap) -> bool {
        let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
            return true; // not a browser
        };
        let own = self.tools.oauth.config.public_url.trim_end_matches('/');
        origin == own
            || self
                .allowed_origins
                .iter()
                .any(|o| o.trim_end_matches('/') == origin)
    }
}

pub fn router(server: McpServer) -> Router {
    Router::new()
        .route(
            MCP_PATH,
            post(post_mcp)
                .get(no_stream)
                .delete(delete_session)
                .options(preflight),
        )
        .with_state(Arc::new(server))
}

fn cors(server: &McpServer, headers: &HeaderMap, mut res: Response) -> Response {
    if let Some(o) = headers.get(header::ORIGIN).cloned()
        && server.origin_ok(headers)
    {
        let h = res.headers_mut();
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, o);
        h.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("mcp-session-id, www-authenticate"),
        );
        h.insert(header::VARY, HeaderValue::from_static("origin"));
    }
    res
}

async fn preflight(State(s): State<Arc<McpServer>>, headers: HeaderMap) -> Response {
    if !s.origin_ok(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut res = StatusCode::NO_CONTENT.into_response();
    let h = res.headers_mut();
    h.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("authorization, content-type, accept, mcp-session-id, mcp-protocol-version, last-event-id"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("POST, GET, DELETE"),
    );
    cors(&s, &headers, res)
}

async fn no_stream() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST, DELETE")],
    )
        .into_response()
}

fn unauthorized(s: &McpServer, given: bool) -> Response {
    let mut v = format!(
        "Bearer resource_metadata=\"{}\", scope=\"{}\"",
        s.tools.oauth.config.resource_metadata_url(),
        crate::oauth::SCOPE
    );
    if given {
        v.push_str(", error=\"invalid_token\", error_description=\"unknown or expired token for this MCP server\"");
    }
    let mut res = (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": "unauthorized", "error_description": "sign in with OAuth (see WWW-Authenticate)" })),
    )
        .into_response();
    if let Ok(h) = HeaderValue::from_str(&v) {
        res.headers_mut().insert(header::WWW_AUTHENTICATE, h);
    }
    res
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        })
        .map(str::trim)
}

async fn delete_session(State(s): State<Arc<McpServer>>, headers: HeaderMap) -> Response {
    let Some(grant) = bearer(&headers).and_then(|t| s.tools.oauth.grant_of(t)) else {
        return unauthorized(&s, bearer(&headers).is_some());
    };
    if let Some(id) = headers.get(SESSION_HEADER).and_then(|v| v.to_str().ok()) {
        let mut m = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if m.get(id).is_some_and(|(u, _)| u == &grant.account) {
            m.remove(id);
        }
    }
    cors(&s, &headers, StatusCode::NO_CONTENT.into_response())
}

fn rpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message.into() } })
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

async fn post_mcp(State(s): State<Arc<McpServer>>, headers: HeaderMap, body: Bytes) -> Response {
    if !s.origin_ok(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "origin not allowed" })),
        )
            .into_response();
    }
    let res = handle(&s, &headers, &body).await;
    cors(&s, &headers, res)
}

async fn handle(s: &McpServer, headers: &HeaderMap, body: &[u8]) -> Response {
    let Some(grant) = bearer(headers).and_then(|t| s.tools.oauth.grant_of(t)) else {
        return unauthorized(s, bearer(headers).is_some());
    };
    if let Some(v) = headers
        .get("mcp-protocol-version")
        .and_then(|v| v.to_str().ok())
        && !PROTOCOL_VERSIONS.contains(&v)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(rpc_error(
                Value::Null,
                -32600,
                format!("unsupported protocol version {v}"),
            )),
        )
            .into_response();
    }
    let msg: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(rpc_error(Value::Null, -32700, e.to_string())),
            )
                .into_response();
        }
    };
    if msg.is_array() {
        return (
            StatusCode::BAD_REQUEST,
            Json(rpc_error(Value::Null, -32600, "batches are not supported")),
        )
            .into_response();
    }
    let method = msg.get("method").and_then(Value::as_str);
    let id = msg.get("id").cloned();
    let (Some(method), Some(id)) = (method, id) else {
        // A notification or a response: accepted, nothing to answer.
        return StatusCode::ACCEPTED.into_response();
    };
    let session = headers
        .get(SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if method != "initialize"
        && let Some(sid) = &session
    {
        let now = Instant::now();
        let mut m = s.sessions.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, (_, at)| now.duration_since(*at) < SESSION_TTL);
        match m.get_mut(sid) {
            Some((u, at)) if u == &grant.account => *at = now,
            _ => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(rpc_error(id, -32001, "unknown session: initialize again")),
                )
                    .into_response();
            }
        }
    }
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let agent = grant.account.clone();
    let out = match method {
        "initialize" => {
            let asked = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let version = if PROTOCOL_VERSIONS.contains(&asked) {
                asked
            } else {
                PROTOCOL_VERSIONS[0]
            };
            let sid = uuid::Uuid::new_v4().simple().to_string();
            s.sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(sid.clone(), (agent.clone(), Instant::now()));
            tracing::info!(agent = %agent, version, "MCP session opened");
            let body = rpc_result(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false }, "resources": { "listChanged": false } },
                    "serverInfo": { "name": "stroma", "title": "Stroma", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": INSTRUCTIONS,
                }),
            );
            let mut res = Json(body).into_response();
            if let Ok(h) = HeaderValue::from_str(&sid) {
                res.headers_mut().insert(SESSION_HEADER, h);
            }
            return res;
        }
        "ping" => rpc_result(id, json!({})),
        "tools/list" => match s.tools.list(&agent, &params).await {
            Ok(tools) => {
                let mut r = json!({ "tools": tools });
                if let Some(meta) = s.tools.list_meta(&agent, &params).await {
                    r["_meta"] = meta;
                }
                rpc_result(id, r)
            }
            Err(e) => rpc_error(id, -32603, e),
        },
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match s.tools.call(&agent, name, args).await {
                Ok(result) => rpc_result(id, result),
                Err(e) => rpc_error(id, -32602, e),
            }
        }
        "resources/list" => rpc_result(id, json!({ "resources": s.tools.resources() })),
        "resources/read" => {
            let uri = params
                .get("uri")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match s.tools.read_resource(uri) {
                Ok(v) => rpc_result(id, v),
                Err(e) => rpc_error(id, -32002, e),
            }
        }
        "prompts/list" => rpc_result(id, json!({ "prompts": [] })),
        other => rpc_error(id, -32601, format!("unknown method {other}")),
    };
    Json(out).into_response()
}
