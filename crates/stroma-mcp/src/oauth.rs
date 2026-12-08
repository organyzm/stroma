// SPDX-License-Identifier: AGPL-3.0-or-later
//! OAuth 2.1 for MCP clients (MCP authorization, spec 2025-06-18 and later).
//!
//! Stroma is both the protected resource (`/_stroma/mcp`, RFC 9728 metadata,
//! `WWW-Authenticate: Bearer resource_metadata=…` on 401) and the
//! authorization server of its own tokens (RFC 8414 metadata under
//! `/_stroma/oauth`, dynamic client registration RFC 7591, authorization code
//! with PKCE S256 only, refresh tokens rotated at each use, RFC 8707
//! `resource` bound to the MCP URL). A token is valid on `/_stroma/mcp` only:
//! neither a session of `/_stroma/v1` nor a Matrix token is ever accepted there,
//! and the tokens issued here are not sessions of the API.
//!
//! Who signs in is the **agent's own Matrix account**, proved by:
//! - **MAS** (local accounts): Stroma is a client of the Matrix Authentication
//!   Service (authorization code + PKCE), asks the homeserver who the token
//!   belongs to (`whoami`), then revokes that token at once;
//! - **any homeserver** (decision 9: designed for, not tested across servers):
//!   the server's SSO redirect gives a login token, exchanged for an access token
//!   that asks the server for an OpenID token; Stroma checks that one with the
//!   person's own server, as `login/openid` does, then logs the access token out;
//! - **token exchange** (RFC 8693) at the token endpoint, for agents without a
//!   browser: a Matrix OpenID token (`subject_token_type =
//!   urn:stroma:params:oauth:token-type:matrix-openid`, with
//!   `matrix_server_name`), checked with the account's own server.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use reqwest::Url;
use serde_json::{Value, json};
use stroma_api::OpenIdVerifier;
use stroma_graph::UserId;

use crate::store::{McpStore, OAuthClient, RefreshRecord};
use crate::util::{html, now_ms, pkce_s256, token, token_hash};

/// Where the MCP server answers.
pub const MCP_PATH: &str = "/_stroma/mcp";
/// The authorization server's base path (its issuer is `<public_url>/_stroma/oauth`).
pub const OAUTH_PATH: &str = "/_stroma/oauth";
/// The one scope: act as the signed-in agent through MCP.
pub const SCOPE: &str = "stroma";
pub const TOKEN_EXCHANGE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
pub const MATRIX_OPENID_TOKEN_TYPE: &str = "urn:stroma:params:oauth:token-type:matrix-openid";
const ACCESS_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:access_token";
const COOKIE: &str = "stroma_oauth";
const PENDING_TTL: Duration = Duration::from_secs(900);
const CODE_TTL: Duration = Duration::from_secs(120);

/// Sign-in of local accounts through MAS.
#[derive(Debug, Clone)]
pub struct MasConfig {
    /// MAS's issuer (`https://auth.example/`): its `.well-known/openid-configuration`.
    pub issuer: String,
    /// Stroma's client at MAS (a static client: `client_secret_post`, redirect URI
    /// `<public_url>/_stroma/oauth/mas/callback`).
    pub client_id: String,
    pub client_secret: String,
    /// Where Stroma asks who a MAS token belongs to (`[matrix] homeserver_url`).
    pub homeserver_url: String,
    /// Where Stroma itself reaches MAS (discovery, token, revocation), when not at
    /// its issuer (a private network); browsers always go to the issuer.
    pub internal_url: Option<String>,
}

impl MasConfig {
    /// A back-channel URL of MAS: the issuer's prefix replaced by `internal_url`.
    fn back(&self, url: &str) -> String {
        let issuer = self.issuer.trim_end_matches('/');
        match (&self.internal_url, url.strip_prefix(issuer)) {
            (Some(internal), Some(rest)) => format!("{}{rest}", internal.trim_end_matches('/')),
            _ => url.to_owned(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct OAuthConfig {
    /// Where clients reach Stroma (`[api] public_url`).
    pub public_url: String,
    pub access_ttl: Duration,
    pub refresh_ttl: Duration,
    pub mas: Option<MasConfig>,
    /// Sign-in by any homeserver's SSO (other servers; designed for, not tested).
    pub matrix_sso: bool,
    /// Client-server URLs of homeservers (server name -> base URL), instead of
    /// their `.well-known/matrix/client`.
    pub client_urls: BTreeMap<String, String>,
}

impl OAuthConfig {
    pub fn resource(&self) -> String {
        format!("{}{MCP_PATH}", self.public_url.trim_end_matches('/'))
    }

    pub fn issuer(&self) -> String {
        format!("{}{OAUTH_PATH}", self.public_url.trim_end_matches('/'))
    }

    pub fn resource_metadata_url(&self) -> String {
        format!(
            "{}/.well-known/oauth-protected-resource{MCP_PATH}",
            self.public_url.trim_end_matches('/')
        )
    }

    fn same_resource(&self, r: &str) -> bool {
        r.trim_end_matches('/') == self.resource()
    }
}

/// What an MCP access token stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessGrant {
    pub account: UserId,
    pub client_id: String,
    pub resource: String,
    until: Instant,
}

#[derive(Debug, Clone)]
struct Pending {
    client_id: String,
    redirect_uri: String,
    state: Option<String>,
    code_challenge: String,
    resource: String,
    scope: String,
    login_hint: Option<String>,
    created: Instant,
    /// The upstream step under way (MAS or a homeserver's SSO).
    upstream_state: Option<String>,
    upstream_verifier: Option<String>,
    hs_base: Option<String>,
    expected: Option<UserId>,
}

#[derive(Debug, Clone)]
struct CodeGrant {
    client_id: String,
    redirect_uri: String,
    code_challenge: String,
    account: UserId,
    resource: String,
    scope: String,
    until: Instant,
}

#[derive(Debug, Default)]
struct Memory {
    access: HashMap<String, AccessGrant>,
    pending: HashMap<String, Pending>,
    codes: HashMap<String, CodeGrant>,
}

/// The authorization server and the token check of the MCP server.
#[derive(Debug, Clone)]
pub struct OAuth {
    pub config: Arc<OAuthConfig>,
    store: Arc<dyn McpStore>,
    verifier: Arc<dyn OpenIdVerifier>,
    http: reqwest::Client,
    mem: Arc<Mutex<Memory>>,
    mas_meta: Arc<Mutex<Option<Value>>>,
}

fn oauth_error(status: StatusCode, error: &str, description: impl Into<String>) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "error": error, "error_description": description.into() })),
    )
        .into_response()
}

fn page(status: StatusCode, title: &str, body: &str) -> Response {
    let doc = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\">\
<title>{t}</title><style>body{{font:16px/1.5 system-ui,sans-serif;max-width:34rem;margin:3rem auto;padding:0 1rem;color:#1d1d24}}\
a.b,button{{display:inline-block;padding:.6rem 1rem;border-radius:.4rem;border:1px solid #333;background:#1d1d24;color:#fff;text-decoration:none;font:inherit;cursor:pointer}}\
input{{font:inherit;padding:.5rem;width:100%;box-sizing:border-box;margin:.4rem 0 .8rem}}small{{color:#555}}</style></head><body>\
<h1>{t}</h1>{body}</body></html>",
        t = html(title)
    );
    (
        status,
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'",
            ),
        ],
        Html(doc),
    )
        .into_response()
}

fn redirect(to: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, to.to_owned())]).into_response()
}

fn cookie_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE)
        .map(|(_, v)| v.to_owned())
}

/// A redirect URI a public client may register: https, http on a loopback
/// address, or a private-use scheme (RFC 8252: `com.example.app:/cb`).
pub fn redirect_uri_ok(uri: &str) -> bool {
    let Ok(u) = Url::parse(uri) else { return false };
    if u.fragment().is_some() {
        return false;
    }
    match u.scheme() {
        "https" => u.host_str().is_some(),
        "http" => matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
        "javascript" | "data" | "file" | "blob" | "about" | "vbscript" => false,
        s => s.contains('.'),
    }
}

/// Whether `given` is one of `registered`: exact, or the same loopback URI on
/// another port (RFC 8252 §7.3).
fn redirect_matches(registered: &[String], given: &str) -> bool {
    if registered.iter().any(|r| r == given) {
        return true;
    }
    let Ok(g) = Url::parse(given) else {
        return false;
    };
    if g.scheme() != "http" || !matches!(g.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")) {
        return false;
    }
    registered.iter().any(|r| {
        Url::parse(r).is_ok_and(|mut r| {
            let _ = r.set_port(g.port());
            r.as_str() == g.as_str()
        })
    })
}

impl OAuth {
    #[allow(deprecated)] // ring: see stroma_matrix::transport::client::install_tls
    pub fn new(
        config: OAuthConfig,
        store: Arc<dyn McpStore>,
        verifier: Arc<dyn OpenIdVerifier>,
    ) -> Result<Self, String> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            config: Arc::new(config),
            store,
            verifier,
            http,
            mem: Arc::new(Mutex::new(Memory::default())),
            mas_meta: Arc::new(Mutex::new(None)),
        })
    }

    fn mem(&self) -> std::sync::MutexGuard<'_, Memory> {
        self.mem.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The grant of a live MCP access token, for this resource only.
    pub fn grant_of(&self, token: &str) -> Option<AccessGrant> {
        let now = Instant::now();
        let m = self.mem();
        m.access
            .get(token)
            .filter(|g| g.until > now && self.config.same_resource(&g.resource))
            .cloned()
    }

    /// Issues an access token (and, unless exchanged, a refresh token).
    async fn issue(
        &self,
        account: UserId,
        client_id: &str,
        resource: &str,
        scope: &str,
        refresh: bool,
    ) -> Response {
        let access = token("stmcp_");
        {
            let mut m = self.mem();
            let now = Instant::now();
            m.access.retain(|_, g| g.until > now);
            m.access.insert(
                access.clone(),
                AccessGrant {
                    account: account.clone(),
                    client_id: client_id.to_owned(),
                    resource: resource.to_owned(),
                    until: now + self.config.access_ttl,
                },
            );
        }
        let mut body = json!({
            "access_token": access, "token_type": "Bearer",
            "expires_in": self.config.access_ttl.as_secs(), "scope": scope,
        });
        if refresh {
            let rt = token("stmr_");
            let rec = RefreshRecord {
                token_hash: token_hash(&rt),
                client_id: client_id.to_owned(),
                account: account.clone(),
                resource: resource.to_owned(),
                scope: scope.to_owned(),
                expires_at_ms: now_ms()
                    + i64::try_from(self.config.refresh_ttl.as_millis()).unwrap_or(i64::MAX),
            };
            if let Err(e) = self.store.put_refresh(&rec).await {
                tracing::error!(error = %e, "cannot store a refresh token");
            } else {
                body["refresh_token"] = json!(rt);
            }
        } else {
            body["issued_token_type"] = json!(ACCESS_TOKEN_TYPE);
        }
        tracing::info!(agent = %account, client = client_id, "MCP token issued");
        (
            StatusCode::OK,
            [(header::CACHE_CONTROL, "no-store")],
            Json(body),
        )
            .into_response()
    }

    /// Ends a sign-in: a code for the client, back to its redirect URI.
    fn finish(&self, id: &str, account: UserId) -> Response {
        let Some(p) = self.mem().pending.remove(id) else {
            return page(
                StatusCode::BAD_REQUEST,
                "Sign-in expired",
                "<p>Start again from your MCP client.</p>",
            );
        };
        if let Some(expected) = &p.expected
            && expected != &account
        {
            return page(
                StatusCode::FORBIDDEN,
                "Another account",
                &format!(
                    "<p>You signed in as {}, not {}.</p>",
                    html(account.as_str()),
                    html(expected.as_str())
                ),
            );
        }
        let code = token("stcode_");
        self.mem().codes.insert(
            code.clone(),
            CodeGrant {
                client_id: p.client_id.clone(),
                redirect_uri: p.redirect_uri.clone(),
                code_challenge: p.code_challenge.clone(),
                account: account.clone(),
                resource: p.resource.clone(),
                scope: p.scope.clone(),
                until: Instant::now() + CODE_TTL,
            },
        );
        tracing::info!(agent = %account, client = %p.client_id, "MCP sign-in done");
        let Ok(mut u) = Url::parse(&p.redirect_uri) else {
            return page(StatusCode::BAD_REQUEST, "Bad redirect", "");
        };
        {
            let mut q = u.query_pairs_mut();
            q.append_pair("code", &code);
            if let Some(s) = &p.state {
                q.append_pair("state", s);
            }
            q.append_pair("iss", &self.config.issuer());
        }
        redirect(u.as_str())
    }

    fn pending_for(&self, id: &str, headers: &HeaderMap) -> Result<Pending, Response> {
        let now = Instant::now();
        let mut m = self.mem();
        m.pending
            .retain(|_, p| now.duration_since(p.created) < PENDING_TTL);
        let Some(p) = m.pending.get(id).cloned() else {
            return Err(page(
                StatusCode::BAD_REQUEST,
                "Sign-in expired",
                "<p>Start again from your MCP client.</p>",
            ));
        };
        // The browser that started the sign-in ends it (no sign-in swapped in).
        if cookie_of(headers).as_deref() != Some(id) {
            return Err(page(
                StatusCode::FORBIDDEN,
                "Another browser",
                "<p>Finish the sign-in in the browser that started it.</p>",
            ));
        }
        Ok(p)
    }

    async fn mas_metadata(&self, mas: &MasConfig) -> Result<Value, String> {
        if let Some(v) = self
            .mas_meta
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Ok(v);
        }
        let url = mas.back(&format!(
            "{}/.well-known/openid-configuration",
            mas.issuer.trim_end_matches('/')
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
        *self.mas_meta.lock().unwrap_or_else(|e| e.into_inner()) = Some(v.clone());
        Ok(v)
    }

    async fn client_base(&self, server: &str) -> String {
        if let Some(b) = self.config.client_urls.get(server) {
            return b.trim_end_matches('/').to_owned();
        }
        let wk = format!("https://{server}/.well-known/matrix/client");
        if let Ok(r) = self.http.get(&wk).send().await
            && let Ok(v) = r.json::<Value>().await
            && let Some(b) = v.pointer("/m.homeserver/base_url").and_then(Value::as_str)
        {
            return b.trim_end_matches('/').to_owned();
        }
        format!("https://{server}")
    }
}

pub fn router(oauth: OAuth) -> Router {
    let o = Arc::new(oauth);
    Router::new()
        .route(
            &format!("/.well-known/oauth-protected-resource{MCP_PATH}"),
            get(resource_metadata),
        )
        .route(
            "/.well-known/oauth-protected-resource",
            get(resource_metadata),
        )
        .route(
            &format!("/.well-known/oauth-authorization-server{OAUTH_PATH}"),
            get(server_metadata),
        )
        .route(
            &format!("/.well-known/openid-configuration{OAUTH_PATH}"),
            get(server_metadata),
        )
        .route(
            &format!("{OAUTH_PATH}/.well-known/oauth-authorization-server"),
            get(server_metadata),
        )
        .route(
            &format!("{OAUTH_PATH}/.well-known/openid-configuration"),
            get(server_metadata),
        )
        .route(
            &format!("{OAUTH_PATH}/register"),
            post(register).options(preflight),
        )
        .route(&format!("{OAUTH_PATH}/authorize"), get(authorize))
        .route(&format!("{OAUTH_PATH}/mas"), get(mas_start))
        .route(&format!("{OAUTH_PATH}/mas/callback"), get(mas_callback))
        .route(&format!("{OAUTH_PATH}/matrix"), get(matrix_start))
        .route(
            &format!("{OAUTH_PATH}/matrix/callback"),
            get(matrix_callback),
        )
        .route(
            &format!("{OAUTH_PATH}/token"),
            post(token_endpoint).options(preflight),
        )
        .route(
            &format!("{OAUTH_PATH}/revoke"),
            post(revoke).options(preflight),
        )
        .layer(axum::middleware::map_response(open_cors))
        .with_state(o)
}

/// Discovery and token endpoints answer browsers of any origin (no cookie is
/// read there): browser-based MCP clients discover and sign in from their page.
async fn open_cors(mut res: Response) -> Response {
    let h = res.headers_mut();
    h.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("authorization, content-type, mcp-protocol-version"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    res
}

async fn preflight() -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn resource_metadata(State(o): State<Arc<OAuth>>) -> Json<Value> {
    let c = &o.config;
    Json(json!({
        "resource": c.resource(),
        "authorization_servers": [c.issuer()],
        "bearer_methods_supported": ["header"],
        "scopes_supported": [SCOPE],
        "resource_name": "Stroma",
        "resource_documentation": format!("{}/_stroma/v1/openapi.json", c.public_url.trim_end_matches('/')),
    }))
}

async fn server_metadata(State(o): State<Arc<OAuth>>) -> Json<Value> {
    let iss = o.config.issuer();
    Json(json!({
        "issuer": iss,
        "authorization_endpoint": format!("{iss}/authorize"),
        "token_endpoint": format!("{iss}/token"),
        "registration_endpoint": format!("{iss}/register"),
        "revocation_endpoint": format!("{iss}/revoke"),
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "grant_types_supported": ["authorization_code", "refresh_token", TOKEN_EXCHANGE],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": [SCOPE],
        "authorization_response_iss_parameter_supported": true,
        "client_id_metadata_document_supported": false,
    }))
}

async fn register(State(o): State<Arc<OAuth>>, Json(body): Json<Value>) -> Response {
    let uris: Vec<String> = body
        .get("redirect_uris")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if uris.is_empty() || uris.len() > 10 {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_redirect_uri",
            "one to ten redirect_uris",
        );
    }
    if let Some(bad) = uris.iter().find(|u| !redirect_uri_ok(u)) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_redirect_uri",
            format!(
                "not allowed: {bad} (https, http on a loopback address, or a private-use scheme)"
            ),
        );
    }
    let name = body
        .get("client_name")
        .and_then(Value::as_str)
        .map(|s| s.chars().take(100).collect::<String>());
    let c = OAuthClient {
        client_id: format!("mcp_{}", uuid::Uuid::now_v7().simple()),
        name: name.clone(),
        redirect_uris: uris.clone(),
        created_at_ms: now_ms(),
    };
    if let Err(e) = o.store.put_client(&c).await {
        return oauth_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "temporarily_unavailable",
            e.to_string(),
        );
    }
    tracing::info!(client = %c.client_id, name = name.as_deref().unwrap_or("-"), "MCP client registered");
    (
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "client_id": c.client_id, "client_id_issued_at": c.created_at_ms / 1000,
            "client_name": name, "redirect_uris": uris,
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"],
            "scope": SCOPE,
        })),
    )
        .into_response()
}

async fn authorize(
    State(o): State<Arc<OAuth>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let get = |k: &str| q.get(k).map(String::as_str).filter(|s| !s.is_empty());
    let Some(client_id) = get("client_id") else {
        return page(
            StatusCode::BAD_REQUEST,
            "Unknown client",
            "<p>client_id is missing.</p>",
        );
    };
    let client = match o.store.client(client_id).await {
        Ok(Some(c)) => c,
        Ok(None) => {
            return page(
                StatusCode::BAD_REQUEST,
                "Unknown client",
                "<p>Register the client first.</p>",
            );
        }
        Err(e) => {
            return page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Unavailable",
                &html(&e.to_string()),
            );
        }
    };
    let redirect_uri = match get("redirect_uri") {
        Some(r) if redirect_matches(&client.redirect_uris, r) => r.to_owned(),
        None if client.redirect_uris.len() == 1 => client.redirect_uris[0].clone(),
        _ => {
            return page(
                StatusCode::BAD_REQUEST,
                "Wrong redirect",
                "<p>This redirect URI is not the client's.</p>",
            );
        }
    };
    // From here on, errors go back to the client.
    let back = |error: &str, desc: &str| -> Response {
        let Ok(mut u) = Url::parse(&redirect_uri) else {
            return page(StatusCode::BAD_REQUEST, "Bad redirect", "");
        };
        {
            let mut qp = u.query_pairs_mut();
            qp.append_pair("error", error)
                .append_pair("error_description", desc);
            if let Some(s) = get("state") {
                qp.append_pair("state", s);
            }
            qp.append_pair("iss", &o.config.issuer());
        }
        redirect(u.as_str())
    };
    if get("response_type") != Some("code") {
        return back("unsupported_response_type", "response_type must be code");
    }
    let Some(challenge) = get("code_challenge") else {
        return back("invalid_request", "PKCE is required (code_challenge, S256)");
    };
    if get("code_challenge_method") != Some("S256") {
        return back("invalid_request", "code_challenge_method must be S256");
    }
    let resource = match get("resource") {
        Some(r) if o.config.same_resource(r) => o.config.resource(),
        Some(_) => {
            return back(
                "invalid_target",
                "this server only issues tokens for its MCP endpoint",
            );
        }
        None => o.config.resource(),
    };
    if let Some(s) = get("scope")
        && s.split_whitespace().any(|x| x != SCOPE)
    {
        return back("invalid_scope", "the only scope is stroma");
    }
    let id = token("p_");
    let login_hint = get("login_hint").map(|h| h.trim_start_matches("mxid:").to_owned());
    o.mem().pending.insert(
        id.clone(),
        Pending {
            client_id: client.client_id.clone(),
            redirect_uri: redirect_uri.clone(),
            state: get("state").map(str::to_owned),
            code_challenge: challenge.to_owned(),
            resource,
            scope: SCOPE.to_owned(),
            login_hint: login_hint.clone(),
            created: Instant::now(),
            upstream_state: None,
            upstream_verifier: None,
            hs_base: None,
            expected: None,
        },
    );
    let who = client.name.as_deref().unwrap_or("An MCP client");
    let mut body = format!(
        "<p><b>{}</b> asks to act through Stroma as an <b>agent</b>. Sign in with the agent's <b>own</b> Matrix \
account (not yours): it will act only for the people who delegated actions to it, never beyond their rights, and \
what they did not delegate waits for their approval.</p><p><small>Redirect: {}</small></p>",
        html(who),
        html(&redirect_uri)
    );
    if o.config.mas.is_some() {
        body.push_str(&format!(
            "<p><a class=\"b\" href=\"{OAUTH_PATH}/mas?p={}\">Sign in with this server's account</a></p>",
            html(&id)
        ));
    }
    if o.config.matrix_sso {
        body.push_str(&format!(
            "<form method=\"get\" action=\"{OAUTH_PATH}/matrix\"><input type=\"hidden\" name=\"p\" value=\"{}\">\
<label>Account on another Matrix server<input name=\"user\" placeholder=\"@agent:example.org\" value=\"{}\" required></label>\
<button type=\"submit\">Sign in with its server</button></form>",
            html(&id),
            html(login_hint.as_deref().unwrap_or(""))
        ));
    }
    if o.config.mas.is_none() && !o.config.matrix_sso {
        body.push_str(
            "<p>No sign-in is configured on this Stroma: agents use the token exchange.</p>",
        );
    }
    let mut res = page(StatusCode::OK, "Sign in an agent", &body);
    if let Ok(v) = HeaderValue::from_str(&format!(
        "{COOKIE}={id}; Path={OAUTH_PATH}; Max-Age=900; HttpOnly; Secure; SameSite=Lax"
    )) {
        res.headers_mut().insert(header::SET_COOKIE, v);
    }
    res
}

async fn mas_start(
    State(o): State<Arc<OAuth>>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let id = q.get("p").cloned().unwrap_or_default();
    let p = match o.pending_for(&id, &headers) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let Some(mas) = o.config.mas.clone() else {
        return page(StatusCode::NOT_FOUND, "Not configured", "");
    };
    let meta = match o.mas_metadata(&mas).await {
        Ok(m) => m,
        Err(e) => return page(StatusCode::BAD_GATEWAY, "Sign-in unavailable", &html(&e)),
    };
    let Some(endpoint) = meta.get("authorization_endpoint").and_then(Value::as_str) else {
        return page(
            StatusCode::BAD_GATEWAY,
            "Sign-in unavailable",
            "MAS has no authorization endpoint",
        );
    };
    let state = token("ms_");
    let verifier = token("v_");
    let device = uuid::Uuid::new_v4().simple().to_string()[..10].to_uppercase();
    {
        let mut m = o.mem();
        if let Some(pp) = m.pending.get_mut(&id) {
            pp.upstream_state = Some(state.clone());
            pp.upstream_verifier = Some(verifier.clone());
        }
    }
    let Ok(mut u) = Url::parse(endpoint) else {
        return page(
            StatusCode::BAD_GATEWAY,
            "Sign-in unavailable",
            "bad MAS endpoint",
        );
    };
    {
        let mut qp = u.query_pairs_mut();
        qp.append_pair("response_type", "code")
            .append_pair("client_id", &mas.client_id)
            .append_pair("redirect_uri", &format!("{}/mas/callback", o.config.issuer()))
            .append_pair(
                "scope",
                &format!(
                    "openid urn:matrix:org.matrix.msc2967.client:api:* urn:matrix:org.matrix.msc2967.client:device:{device}"
                ),
            )
            .append_pair("state", &state)
            .append_pair("code_challenge", &pkce_s256(&verifier))
            .append_pair("code_challenge_method", "S256");
        if let Some(h) = &p.login_hint {
            qp.append_pair("login_hint", &format!("mxid:{h}"));
        }
    }
    redirect(u.as_str())
}

async fn mas_callback(
    State(o): State<Arc<OAuth>>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let state = q.get("state").cloned().unwrap_or_default();
    let id = {
        let m = o.mem();
        m.pending
            .iter()
            .find(|(_, p)| p.upstream_state.as_deref() == Some(state.as_str()) && !state.is_empty())
            .map(|(k, _)| k.clone())
    };
    let Some(id) = id else {
        return page(
            StatusCode::BAD_REQUEST,
            "Sign-in expired",
            "<p>Start again from your MCP client.</p>",
        );
    };
    let p = match o.pending_for(&id, &headers) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Some(e) = q.get("error") {
        o.mem().pending.remove(&id);
        return page(StatusCode::FORBIDDEN, "Sign-in refused", &html(e));
    }
    let (Some(mas), Some(code)) = (o.config.mas.clone(), q.get("code")) else {
        return page(StatusCode::BAD_REQUEST, "Sign-in failed", "no code");
    };
    let meta = match o.mas_metadata(&mas).await {
        Ok(m) => m,
        Err(e) => return page(StatusCode::BAD_GATEWAY, "Sign-in unavailable", &html(&e)),
    };
    let token_url = mas.back(
        meta.get("token_endpoint")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        (
            "redirect_uri",
            &format!("{}/mas/callback", o.config.issuer()),
        ),
        (
            "code_verifier",
            p.upstream_verifier.as_deref().unwrap_or_default(),
        ),
        ("client_id", mas.client_id.as_str()),
        ("client_secret", mas.client_secret.as_str()),
    ];
    let tok: Value = match o.http.post(&token_url).form(&form).send().await {
        Ok(r) if r.status().is_success() => r.json().await.unwrap_or(Value::Null),
        Ok(r) => {
            let s = r.status();
            tracing::warn!(status = %s, "MAS refused the code");
            return page(
                StatusCode::BAD_GATEWAY,
                "Sign-in failed",
                &format!("MAS answered {s}"),
            );
        }
        Err(e) => {
            return page(
                StatusCode::BAD_GATEWAY,
                "Sign-in failed",
                &html(&e.to_string()),
            );
        }
    };
    let Some(access) = tok.get("access_token").and_then(Value::as_str) else {
        return page(
            StatusCode::BAD_GATEWAY,
            "Sign-in failed",
            "no token from MAS",
        );
    };
    let who = o
        .http
        .get(format!(
            "{}/_matrix/client/v3/account/whoami",
            mas.homeserver_url.trim_end_matches('/')
        ))
        .bearer_auth(access)
        .send()
        .await;
    let user = match who {
        Ok(r) if r.status().is_success() => r.json::<Value>().await.ok().and_then(|v| {
            v.get("user_id")
                .and_then(Value::as_str)
                .and_then(|u| UserId::parse(u).ok())
        }),
        _ => None,
    };
    // Stroma keeps no Matrix token: the one MAS gave is revoked at once.
    if let Some(rev) = meta
        .get("revocation_endpoint")
        .and_then(Value::as_str)
        .map(|r| mas.back(r))
    {
        let form = [
            ("token", access),
            ("client_id", mas.client_id.as_str()),
            ("client_secret", mas.client_secret.as_str()),
        ];
        if let Err(e) = o.http.post(&rev).form(&form).send().await {
            tracing::warn!(error = %e, "could not revoke the MAS token");
        }
    }
    match user {
        Some(u) => o.finish(&id, u),
        None => page(
            StatusCode::BAD_GATEWAY,
            "Sign-in failed",
            "the homeserver did not say who signed in",
        ),
    }
}

async fn matrix_start(
    State(o): State<Arc<OAuth>>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let id = q.get("p").cloned().unwrap_or_default();
    if let Err(r) = o.pending_for(&id, &headers) {
        return r;
    }
    if !o.config.matrix_sso {
        return page(StatusCode::NOT_FOUND, "Not configured", "");
    }
    let Some(user) = q.get("user").and_then(|u| UserId::parse(u.trim()).ok()) else {
        return page(
            StatusCode::BAD_REQUEST,
            "Not a Matrix ID",
            "<p>Write it as @name:server.</p>",
        );
    };
    let base = o.client_base(user.server_name()).await;
    {
        let mut m = o.mem();
        if let Some(pp) = m.pending.get_mut(&id) {
            pp.hs_base = Some(base.clone());
            pp.expected = Some(user.clone());
        }
    }
    let back = format!("{}/matrix/callback?p={id}", o.config.issuer());
    let Ok(mut u) = Url::parse(&format!("{base}/_matrix/client/v3/login/sso/redirect")) else {
        return page(StatusCode::BAD_REQUEST, "Unknown server", "");
    };
    u.query_pairs_mut().append_pair("redirectUrl", &back);
    redirect(u.as_str())
}

async fn matrix_callback(
    State(o): State<Arc<OAuth>>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let id = q.get("p").cloned().unwrap_or_default();
    let p = match o.pending_for(&id, &headers) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let (Some(base), Some(expected), Some(login_token)) =
        (p.hs_base.clone(), p.expected.clone(), q.get("loginToken"))
    else {
        return page(StatusCode::BAD_REQUEST, "Sign-in failed", "no login token");
    };
    match exchange_login_token(&o, &base, &expected, login_token).await {
        Ok(user) => o.finish(&id, user),
        Err(e) => {
            tracing::warn!(error = %e, user = %expected, "sign-in through another server failed");
            page(StatusCode::FORBIDDEN, "Sign-in failed", &html(&e))
        }
    }
}

/// A login token of `base` → an access token → an OpenID token, checked with
/// the account's own server; the access token is then logged out.
async fn exchange_login_token(
    o: &OAuth,
    base: &str,
    expected: &UserId,
    login_token: &str,
) -> Result<UserId, String> {
    let login: Value = o
        .http
        .post(format!("{base}/_matrix/client/v3/login"))
        .json(&json!({ "type": "m.login.token", "token": login_token,
                       "initial_device_display_name": "Stroma sign-in (logged out at once)" }))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let access = login
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or("the server refused the login token")?;
    let user = login
        .get("user_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let openid = o
        .http
        .post(format!(
            "{base}/_matrix/client/v3/user/{}/openid/request_token",
            user.replace('@', "%40").replace(':', "%3A")
        ))
        .bearer_auth(access)
        .json(&json!({}))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json::<Value>()
        .await
        .map_err(|e| e.to_string());
    let _ = o
        .http
        .post(format!("{base}/_matrix/client/v3/logout"))
        .bearer_auth(access)
        .json(&json!({}))
        .send()
        .await;
    let openid = openid?;
    let tok = openid
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let server = openid
        .get("matrix_server_name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let checked = o.verifier.verify(tok, server).await.map_err(|e| e.0)?;
    if &checked != expected {
        return Err(format!("signed in as {checked}, not {expected}"));
    }
    Ok(checked)
}

async fn token_endpoint(
    State(o): State<Arc<OAuth>>,
    Form(f): Form<HashMap<String, String>>,
) -> Response {
    let get = |k: &str| f.get(k).map(String::as_str).filter(|s| !s.is_empty());
    match get("grant_type") {
        Some("authorization_code") => {
            let Some(code) = get("code") else {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "code is required",
                );
            };
            let Some(g) = o.mem().codes.remove(code) else {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "unknown or used code",
                );
            };
            if g.until < Instant::now() {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "the code expired");
            }
            if get("client_id").is_some_and(|c| c != g.client_id) {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "the code is another client's",
                );
            }
            if get("redirect_uri").is_some_and(|r| r != g.redirect_uri) {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "redirect_uri differs",
                );
            }
            if get("code_verifier").map(pkce_s256).as_deref() != Some(g.code_challenge.as_str()) {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "PKCE: the code_verifier does not match",
                );
            }
            if get("resource").is_some_and(|r| !o.config.same_resource(r)) {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_target",
                    "not this MCP server",
                );
            }
            o.issue(g.account, &g.client_id, &g.resource, &g.scope, true)
                .await
        }
        Some("refresh_token") => {
            let Some(rt) = get("refresh_token") else {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "refresh_token is required",
                );
            };
            let rec = match o.store.take_refresh(&token_hash(rt), now_ms()).await {
                Ok(Some(r)) => r,
                Ok(None) => {
                    return oauth_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_grant",
                        "unknown, used or expired refresh token",
                    );
                }
                Err(e) => {
                    return oauth_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "temporarily_unavailable",
                        e.to_string(),
                    );
                }
            };
            if get("client_id").is_some_and(|c| c != rec.client_id) {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "the token is another client's",
                );
            }
            o.issue(rec.account, &rec.client_id, &rec.resource, &rec.scope, true)
                .await
        }
        Some(TOKEN_EXCHANGE) => {
            if get("subject_token_type") != Some(MATRIX_OPENID_TOKEN_TYPE) {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    format!("subject_token_type must be {MATRIX_OPENID_TOKEN_TYPE}"),
                );
            }
            let (Some(subject), Some(server)) = (get("subject_token"), get("matrix_server_name"))
            else {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "subject_token (a Matrix OpenID token) and matrix_server_name are required",
                );
            };
            for k in ["resource", "audience"] {
                if get(k).is_some_and(|r| !o.config.same_resource(r)) {
                    return oauth_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_target",
                        "not this MCP server",
                    );
                }
            }
            let user = match o.verifier.verify(subject, server).await {
                Ok(u) => u,
                Err(e) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", e.0),
            };
            if get("user_id").is_some_and(|u| u != user.as_str()) {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    format!("this OpenID token is {user}'s"),
                );
            }
            let client = get("client_id").unwrap_or("token-exchange").to_owned();
            o.issue(user, &client, &o.config.resource(), SCOPE, false)
                .await
        }
        _ => oauth_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            "authorization_code, refresh_token or token exchange",
        ),
    }
}

async fn revoke(State(o): State<Arc<OAuth>>, Form(f): Form<HashMap<String, String>>) -> Response {
    if let Some(t) = f.get("token") {
        o.mem().access.remove(t);
        let _ = o.store.take_refresh(&token_hash(t), now_ms()).await;
    }
    StatusCode::OK.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_uris() {
        assert!(redirect_uri_ok("https://claude.ai/api/mcp/auth_callback"));
        assert!(redirect_uri_ok("http://127.0.0.1:33418/callback"));
        assert!(redirect_uri_ok("http://localhost/cb"));
        assert!(redirect_uri_ok("com.example.app:/oauth"));
        assert!(!redirect_uri_ok("http://evil.example/cb"));
        assert!(!redirect_uri_ok("javascript:alert(1)"));
        assert!(!redirect_uri_ok("https://x.example/cb#frag"));
        assert!(!redirect_uri_ok("myapp:/cb"));
        let reg = vec![
            "http://127.0.0.1:1000/cb".to_owned(),
            "https://a.example/cb".to_owned(),
        ];
        assert!(redirect_matches(&reg, "http://127.0.0.1:5555/cb"));
        assert!(redirect_matches(&reg, "https://a.example/cb"));
        assert!(!redirect_matches(&reg, "https://a.example/cb2"));
        assert!(!redirect_matches(&reg, "http://127.0.0.1:5555/other"));
    }
}
