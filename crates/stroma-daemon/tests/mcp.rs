// SPDX-License-Identifier: AGPL-3.0-or-later
//! The MCP server and delegations, assembled as the daemon does (in memory):
//! an agent signs in by token exchange, sees the tools of what was delegated,
//! acts within the delegation, waits for its person outside it, is refused
//! beyond the person's rights, after a revocation and after expiry.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use stroma_actions::{CallOutcome, CallRequest};
use stroma_api::{AuthError, OpenIdVerifier};
use stroma_daemon::wiring::{self, Components, McpWiring};
use stroma_graph::mem::MemStore;
use stroma_graph::ports::kinds::StaticKinds;
use stroma_graph::{Actor, IdentityTrust, UserId};
use stroma_matrix::state::MemMatrixState;
use stroma_matrix::testing::FakeMatrix;
use tower::ServiceExt;

/// Accepts "<localpart>-token" from any server.
#[derive(Debug)]
struct FakeOpenId;

#[async_trait]
impl OpenIdVerifier for FakeOpenId {
    async fn verify(&self, token: &str, server: &str) -> Result<UserId, AuthError> {
        let local = token
            .strip_suffix("-token")
            .ok_or_else(|| AuthError("bad token".into()))?;
        UserId::parse(&format!("@{local}:{server}")).map_err(|e| AuthError(e.to_string()))
    }
}

const PUBLIC: &str = "https://stroma.example.org";
const EVE: &str = "@stroma_agent_eve:example.org";

fn components() -> Components {
    components_with(&[])
}

/// The components, `[agents] present_acts` given.
fn components_with(present_acts: &[&str]) -> Components {
    let store = MemStore::new();
    let matrix = Arc::new(FakeMatrix::new("@stroma:example.org"));
    let authz = Arc::new(stroma_authz::Authz::new(
        stroma_authz::Model::default_model(),
        Arc::new(store.clone()),
        Arc::new(store.clone()),
        Arc::new(stroma_authz::MemAuthzStore::new(Arc::new(store.clone()))),
        None,
        Some(matrix.clone()),
    ));
    Components {
        store: Arc::new(store.clone()),
        feed: Arc::new(store),
        kinds: Arc::new(
            StaticKinds::from_yaml(include_str!("../../../kinds/organyzm.yaml")).unwrap(),
        ),
        matrix,
        state: Arc::new(MemMatrixState::default()),
        verifier: Arc::new(FakeOpenId),
        public_url: Some(PUBLIC.into()),
        session_ttl: Duration::from_secs(600),
        authz,
        requests: None,
        approval: None,
        capabilities: None,
        cors_origins: Vec::new(),
        packages: None,
        widgets_origin: None,
        instance: None,
        channels: None,
        invitations: None,
        mcp: Some(McpWiring {
            store: Arc::new(stroma_mcp::MemMcpStore::new()),
            user_prefix: "stroma_".into(),
            server_name: "example.org".into(),
            oauth: Some(stroma_mcp::OAuthConfig {
                public_url: PUBLIC.into(),
                access_ttl: Duration::from_secs(600),
                refresh_ttl: Duration::from_secs(3600),
                mas: None,
                matrix_sso: true,
                client_urls: Default::default(),
            }),
            allowed_origins: Vec::new(),
            present_acts: present_acts.iter().map(|a| (*a).to_owned()).collect(),
            resources: vec![stroma_mcp::Resource {
                uri: "acme://guide".into(),
                name: "Guide".into(),
                description: "How Acme works".into(),
                mime_type: "text/markdown".into(),
                path: std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")),
            }],
            mandate: None,
            node_agent: None,
        }),
    }
}

/// The components with an account mandate: roots of kind organization, called from the organization itself or a
/// project, the node's own agent @stroma_agent_<key>.
fn components_mandate() -> Components {
    let mut c = components_with(&[]);
    if let Some(m) = c.mcp.as_mut() {
        m.mandate = Some(stroma_mcp::MandateConfig {
            root_kind: "organization".into(),
            places: vec!["organization".into(), "project".into()],
            default_on: true,
        });
        m.node_agent = Some("@stroma_agent_{key}:example.org".into());
    }
    c
}

async fn raw(app: &Router, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Value) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(t) = token {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let (s, _, v) = raw(app, req.body(Body::from(body.to_string())).unwrap()).await;
    (s, v)
}

async fn form(app: &Router, uri: &str, pairs: &[(&str, &str)]) -> (StatusCode, Value) {
    let body = pairs
        .iter()
        .map(|(k, v)| format!("{k}={}", v.replace('@', "%40").replace(':', "%3A")))
        .collect::<Vec<_>>()
        .join("&");
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    let (s, _, v) = raw(app, req).await;
    (s, v)
}

async fn login(app: &Router, who: &str) -> String {
    let (s, b) = send(
        app,
        "POST",
        "/_stroma/v1/login/openid",
        None,
        json!({"access_token": format!("{who}-token"), "matrix_server_name": "example.org"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b["token"].as_str().unwrap().to_owned()
}

struct Mcp {
    app: Router,
    token: String,
    session: Option<String>,
}

impl Mcp {
    async fn rpc(&mut self, method: &str, params: Value) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method("POST")
            .uri("/_stroma/mcp")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("authorization", format!("Bearer {}", self.token));
        if let Some(s) = &self.session {
            req = req
                .header("mcp-session-id", s)
                .header("mcp-protocol-version", "2025-06-18");
        }
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let (s, h, v) = raw(&self.app, req.body(Body::from(body.to_string())).unwrap()).await;
        if let Some(sid) = h.get("mcp-session-id") {
            self.session = Some(sid.to_str().unwrap().to_owned());
        }
        (s, v)
    }

    async fn tool(&mut self, name: &str, args: Value) -> Value {
        let (s, v) = self
            .rpc("tools/call", json!({"name": name, "arguments": args}))
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert!(v.get("error").is_none(), "{v}");
        v["result"].clone()
    }
}

async fn exchange(app: &Router, who: &str) -> (StatusCode, Value) {
    let t = format!("{who}-token");
    form(
        app,
        "/_stroma/oauth/token",
        &[
            ("grant_type", stroma_mcp::oauth::TOKEN_EXCHANGE),
            (
                "subject_token_type",
                stroma_mcp::oauth::MATRIX_OPENID_TOKEN_TYPE,
            ),
            ("subject_token", &t),
            ("matrix_server_name", "example.org"),
            ("resource", "https://stroma.example.org/_stroma/mcp"),
        ],
    )
    .await
}

#[tokio::test]
async fn an_agent_acts_within_its_delegation_and_waits_outside_it() {
    let c = components();
    let a = wiring::assemble(&c, wiring::authorizer(&c)).unwrap();
    let app = a.api.clone();
    let alice = login(&app, "alice").await;
    let bob = login(&app, "bob").await;
    let mk = |name: &str, kind: &str, parent: Option<&str>| {
        let mut v = json!({"name": name, "kind": kind});
        if let Some(p) = parent {
            v["parent"] = json!(p);
        }
        v
    };
    let (_, acme) = send(
        &app,
        "POST",
        "/_stroma/v1/actions/space.create",
        Some(&alice),
        mk("Acme", "organization", None),
    )
    .await;
    let acme = acme["node"].as_str().unwrap().to_owned();
    let (_, web) = send(
        &app,
        "POST",
        "/_stroma/v1/actions/space.create",
        Some(&alice),
        mk("Website", "project", Some(&acme)),
    )
    .await;
    let web = web["node"].as_str().unwrap().to_owned();
    let (_, other) = send(
        &app,
        "POST",
        "/_stroma/v1/actions/space.create",
        Some(&alice),
        mk("Intranet", "project", Some(&acme)),
    )
    .await;
    let other = other["node"].as_str().unwrap().to_owned();
    let (s, b) = send(
        &app,
        "POST",
        "/_stroma/v1/actions/role.grant",
        Some(&alice),
        json!({"node": acme, "user": "@bob:example.org", "role": "member"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");

    // Discovery: 401 with the resource metadata; both metadata documents.
    let (s, h, _) = raw(
        &app,
        Request::builder()
            .method("POST")
            .uri("/_stroma/mcp")
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap(),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let www = h
        .get("www-authenticate")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(www.contains("resource_metadata=\"https://stroma.example.org/.well-known/oauth-protected-resource/_stroma/mcp\""), "{www}");
    let (s, prm) = send(
        &app,
        "GET",
        "/.well-known/oauth-protected-resource/_stroma/mcp",
        None,
        Value::Null,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(prm["resource"], "https://stroma.example.org/_stroma/mcp");
    assert_eq!(
        prm["authorization_servers"][0],
        "https://stroma.example.org/_stroma/oauth"
    );
    let (s, asm) = send(
        &app,
        "GET",
        "/.well-known/oauth-authorization-server/_stroma/oauth",
        None,
        Value::Null,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(asm["code_challenge_methods_supported"], json!(["S256"]));

    // Delegation: device-only (an API session is refused without a device to confirm on);
    // never to a non-agent account, never account.* nor approval.decide.
    let grant = json!({"agent": EVE, "node": web, "actions": ["space.create", "role.grant"], "duration": "1h"});
    let (s, b) = send(
        &app,
        "POST",
        "/_stroma/v1/actions/delegation.grant",
        Some(&bob),
        grant.clone(),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let bob_id = UserId::parse("@bob:example.org").unwrap();
    let bob_device = Actor::person(bob_id.clone()).from_device("BOBDEV", IdentityTrust::Verified);
    let call = |input: Value| CallRequest {
        actor: bob_device.clone(),
        action: "delegation.grant".into(),
        input,
    };
    for bad in [
        json!({"agent": "@carla:example.org", "node": web, "actions": ["space.create"]}),
        json!({"agent": EVE, "node": web, "actions": ["approval.decide"]}),
        json!({"agent": EVE, "node": web, "actions": ["account.*"]}),
        json!({"agent": "@bob:example.org", "node": web, "actions": ["space.create"]}),
    ] {
        assert!(a.pipeline.call(call(bad.clone())).await.is_err(), "{bad}");
    }
    let Ok(CallOutcome::Done { output, .. }) = a.pipeline.call(call(grant)).await else {
        panic!("grant")
    };
    let d1 = output["id"].as_str().unwrap().to_owned();

    // Sign-in of the agent by token exchange (an OpenID token of its own account).
    let (s, t) = exchange(&app, "stroma_agent_eve").await;
    assert_eq!(s, StatusCode::OK, "{t}");
    let token = t["access_token"].as_str().unwrap().to_owned();
    assert!(t.get("refresh_token").is_none());
    let (s, _) = exchange(&app, "nobody").await;
    assert_eq!(s, StatusCode::OK); // any account may sign in; it acts only where people delegated
    let (s, e) = form(
        &app,
        "/_stroma/oauth/token",
        &[
            ("grant_type", stroma_mcp::oauth::TOKEN_EXCHANGE),
            (
                "subject_token_type",
                stroma_mcp::oauth::MATRIX_OPENID_TOKEN_TYPE,
            ),
            ("subject_token", "forged"),
            ("matrix_server_name", "example.org"),
        ],
    )
    .await;
    assert_eq!(
        (s, e["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    // Audiences: an API session is not an MCP token, an MCP token is not an API session.
    let (s, _) = send(
        &app,
        "POST",
        "/_stroma/mcp",
        Some(&bob),
        json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = send(&app, "GET", "/_stroma/v1/whoami", Some(&token), Value::Null).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    let mut eve = Mcp {
        app: app.clone(),
        token,
        session: None,
    };
    let (s, init) = eve.rpc("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}})).await;
    assert_eq!(s, StatusCode::OK, "{init}");
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert!(eve.session.is_some());
    let (_, list) = eve.rpc("tools/list", json!({})).await;
    let names: Vec<String> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    for want in [
        "space_create",
        "role_grant",
        "call_action",
        "get_call",
        "whoami",
        "get_tree",
        "search_spaces",
    ] {
        assert!(names.contains(&want.to_owned()), "{want} in {names:?}");
    }
    for never in [
        "space_archive",
        "approval_decide",
        "delegation_grant",
        "agent_register",
        "space_rename",
    ] {
        assert!(!names.contains(&never.to_owned()), "{never} in {names:?}");
    }

    // Delegated: done, journaled in Bob's name with the agent.
    let r = eve
        .tool(
            "space_create",
            json!({"name": "Homepage", "kind": "deliverable", "parent": web}),
        )
        .await;
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["status"], "done", "{r}");
    let done_call = r["structuredContent"]["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (_, j) = send(
        &app,
        "GET",
        &format!("/_stroma/v1/calls/{done_call}"),
        Some(&bob),
        Value::Null,
    )
    .await;
    assert_eq!(j["actor"]["user"], "@bob:example.org", "{j}");
    assert_eq!(j["actor"]["agent"], EVE);
    assert_eq!(j["actor"]["kind"], "agent");

    // Outside the delegated node: held for Bob.
    let r = eve
        .tool(
            "space_create",
            json!({"name": "Wiki", "kind": "project", "parent": other}),
        )
        .await;
    assert_eq!(r["structuredContent"]["status"], "held", "{r}");
    assert!(
        r["structuredContent"]["reason"]
            .as_str()
            .unwrap()
            .contains("outside what @bob:example.org delegated"),
        "{r}"
    );
    let held = r["structuredContent"]["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let g = eve.tool("get_call", json!({"call_id": held})).await;
    assert_eq!(g["structuredContent"]["status"], "held", "{g}");
    let (_, ap) = send(
        &app,
        "GET",
        &format!("/_stroma/v1/approvals/{held}"),
        Some(&bob),
        Value::Null,
    )
    .await;
    assert_eq!(ap["by"]["user"], "@bob:example.org", "{ap}");
    // An action not delegated, within Bob's rights: held too.
    let r = eve
        .tool(
            "call_action",
            json!({"action": "space.hydrate", "input": {"node": web}}),
        )
        .await;
    assert_eq!(r["structuredContent"]["status"], "held", "{r}");

    // Beyond Bob's rights (delegated or not): refused by the model.
    let r = eve
        .tool(
            "role_grant",
            json!({"node": web, "user": "@carla:example.org", "role": "owner"}),
        )
        .await;
    assert_eq!(
        (
            r["isError"].as_bool(),
            r["structuredContent"]["code"].as_str()
        ),
        (Some(true), Some("refused")),
        "{r}"
    );
    let r = eve
        .tool(
            "call_action",
            json!({"action": "space.archive", "input": {"node": web}}),
        )
        .await;
    assert_eq!(r["structuredContent"]["code"], "refused", "{r}");
    // Never for an agent, even through call_action.
    let r = eve
        .tool(
            "call_action",
            json!({"action": "approval.decide", "input": {"call": held, "decision": "approve"}}),
        )
        .await;
    assert_eq!(r["structuredContent"]["code"], "denied", "{r}");
    // Reads stay within the delegated spaces.
    let r = eve.tool("get_space", json!({"node": other})).await;
    assert_eq!(r["structuredContent"]["code"], "out_of_delegation", "{r}");
    let r = eve.tool("get_space", json!({"node": web})).await;
    assert_eq!(r["isError"], false, "{r}");

    // Another account's token acts for nobody.
    let (_, t) = exchange(&app, "stroma_agent_other").await;
    let mut other_agent = Mcp {
        app: app.clone(),
        token: t["access_token"].as_str().unwrap().to_owned(),
        session: None,
    };
    other_agent
        .rpc("initialize", json!({"protocolVersion": "2025-11-25"}))
        .await;
    let (_, list) = other_agent.rpc("tools/list", json!({})).await;
    assert!(
        !list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "space_create")
    );
    let r = other_agent
        .tool(
            "call_action",
            json!({"action": "space.create", "on_behalf_of": "@bob:example.org",
        "input": {"name": "X", "kind": "deliverable", "parent": web}}),
        )
        .await;
    assert_eq!(r["structuredContent"]["code"], "no_delegation", "{r}");
    // A session of Eve's MCP token is hers only.
    let sid = eve.session.clone();
    other_agent.session = sid;
    let (s, _) = other_agent.rpc("tools/list", json!({})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Revoked: refused, journaled.
    let (s, b) = send(
        &app,
        "POST",
        "/_stroma/v1/actions/delegation.revoke",
        Some(&bob),
        json!({"id": d1}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let r = eve
        .tool(
            "space_create",
            json!({"name": "Late", "kind": "deliverable", "parent": web}),
        )
        .await;
    assert_eq!(r["structuredContent"]["code"], "denied", "{r}");
    assert!(
        r["structuredContent"]["error"]
            .as_str()
            .unwrap()
            .contains("revoked"),
        "{r}"
    );

    // Expired: refused.
    let short = json!({"agent": EVE, "node": web, "actions": ["space.create"], "duration": "1s"});
    assert!(matches!(
        a.pipeline.call(call(short)).await,
        Ok(CallOutcome::Done { .. })
    ));
    tokio::time::sleep(Duration::from_millis(1300)).await;
    let r = eve
        .tool(
            "space_create",
            json!({"name": "Later", "kind": "deliverable", "parent": web}),
        )
        .await;
    assert_eq!(r["structuredContent"]["code"], "denied", "{r}");
    assert!(
        r["structuredContent"]["error"]
            .as_str()
            .unwrap()
            .contains("expired"),
        "{r}"
    );
}

#[tokio::test]
async fn oauth_code_flow_with_pkce_and_refresh_rotation() {
    let c = components();
    let a = wiring::assemble(&c, wiring::authorizer(&c)).unwrap();
    let app = a.api.clone();
    let (s, reg) = send(
        &app,
        "POST",
        "/_stroma/oauth/register",
        None,
        json!({"redirect_uris": ["http://127.0.0.1:4711/cb"], "client_name": "Test client"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{reg}");
    let client = reg["client_id"].as_str().unwrap().to_owned();
    let (s, _) = send(
        &app,
        "POST",
        "/_stroma/oauth/register",
        None,
        json!({"redirect_uris": ["http://evil.example/cb"]}),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Without PKCE: back to the client with an error.
    let (s, h, _) = raw(&app, Request::builder().uri(format!(
        "/_stroma/oauth/authorize?response_type=code&client_id={client}&redirect_uri=http%3A%2F%2F127.0.0.1%3A4711%2Fcb&state=s1"))
        .body(Body::empty()).unwrap()).await;
    assert_eq!(s, StatusCode::FOUND);
    assert!(
        h.get("location")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("error=invalid_request")
    );
    // With PKCE: the sign-in page, its cookie.
    let challenge = stroma_mcp::util::pkce_s256("verifier-0123456789-0123456789-0123456789");
    let (s, h, _) = raw(&app, Request::builder().uri(format!(
        "/_stroma/oauth/authorize?response_type=code&client_id={client}&redirect_uri=http%3A%2F%2F127.0.0.1%3A4711%2Fcb&state=s1&code_challenge={challenge}&code_challenge_method=S256&resource=https%3A%2F%2Fstroma.example.org%2F_stroma%2Fmcp"))
        .body(Body::empty()).unwrap()).await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        h.get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("HttpOnly")
    );
    // Another resource: refused.
    let (s, h, _) = raw(&app, Request::builder().uri(format!(
        "/_stroma/oauth/authorize?response_type=code&client_id={client}&redirect_uri=http%3A%2F%2F127.0.0.1%3A4711%2Fcb&code_challenge={challenge}&code_challenge_method=S256&resource=https%3A%2F%2Fother.example%2Fmcp"))
        .body(Body::empty()).unwrap()).await;
    assert_eq!(s, StatusCode::FOUND);
    assert!(
        h.get("location")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("error=invalid_target")
    );
    // A wrong code, a wrong grant type.
    let (s, e) = form(
        &app,
        "/_stroma/oauth/token",
        &[
            ("grant_type", "authorization_code"),
            ("code", "nope"),
            ("code_verifier", "x"),
        ],
    )
    .await;
    assert_eq!(
        (s, e["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    let (s, e) = form(&app, "/_stroma/oauth/token", &[("grant_type", "password")]).await;
    assert_eq!(
        (s, e["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("unsupported_grant_type"))
    );
}

/// `[agents] present_acts` (option B of Organyzm's Glia): an agent present in a space by a role of its own runs those
/// actions there for a person without her delegation, within both their rights; elsewhere, or another action, it waits
/// for the person (`by: self`); beyond her rights it is refused; its role taken back, it waits again.
#[tokio::test]
async fn an_agent_present_by_its_own_role_acts_there_without_a_delegation() {
    let c = components_with(&["space.create"]);
    let a = wiring::assemble(&c, wiring::authorizer(&c)).unwrap();
    let app = a.api.clone();
    let alice = login(&app, "alice").await;
    let _bob = login(&app, "bob").await;
    let create = |name: &str, kind: &str, parent: Option<&str>| {
        let mut v = json!({"name": name, "kind": kind});
        if let Some(p) = parent {
            v["parent"] = json!(p);
        }
        v
    };
    let node = |b: Value| b["node"].as_str().unwrap().to_owned();
    let (_, b) = send(
        &app,
        "POST",
        "/_stroma/v1/actions/space.create",
        Some(&alice),
        create("Acme", "organization", None),
    )
    .await;
    let acme = node(b);
    let (_, b) = send(
        &app,
        "POST",
        "/_stroma/v1/actions/space.create",
        Some(&alice),
        create("Website", "project", Some(&acme)),
    )
    .await;
    let web = node(b);
    let (_, b) = send(
        &app,
        "POST",
        "/_stroma/v1/actions/space.create",
        Some(&alice),
        create("Intranet", "project", Some(&acme)),
    )
    .await;
    let other = node(b);
    for (n, user) in [(&acme, "@bob:example.org"), (&web, EVE)] {
        let (s, b) = send(
            &app,
            "POST",
            "/_stroma/v1/actions/role.grant",
            Some(&alice),
            json!({"node": n, "user": user, "role": "member"}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    let (_, t) = exchange(&app, "stroma_agent_eve").await;
    let mut eve = Mcp {
        app: app.clone(),
        token: t["access_token"].as_str().unwrap().to_owned(),
        session: None,
    };
    eve.rpc("initialize", json!({"protocolVersion": "2025-11-25"}))
        .await;
    let who = eve.tool("whoami", json!({})).await;
    assert_eq!(
        who["structuredContent"]["present_acts"],
        json!(["space.create"]),
        "{who}"
    );
    let call = |action: &str, input: Value, person: &str| json!({"action": action, "input": input, "on_behalf_of": person});

    // Reads without a delegation: a space where its own role holds, as Bob sees it; nowhere else.
    let r = eve
        .tool(
            "get_space",
            json!({"node": web, "on_behalf_of": "@bob:example.org"}),
        )
        .await;
    assert_eq!(r["isError"], false, "{r}");
    let r = eve
        .tool(
            "get_space",
            json!({"node": other, "on_behalf_of": "@bob:example.org"}),
        )
        .await;
    assert_eq!(r["structuredContent"]["code"], "out_of_presence", "{r}");
    let r = eve
        .tool("get_tree", json!({"on_behalf_of": "@bob:example.org"}))
        .await;
    assert_eq!(r["structuredContent"]["code"], "out_of_presence", "{r}");

    // tools/list for a person on a space: what she may ask there (her rights), recalculated.
    let names = |v: &Value| -> Vec<String> {
        v["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let (_, all) = eve.rpc("tools/list", json!({})).await;
    assert!(!names(&all).contains(&"space_create".to_owned()), "{all}");
    let (_, al) = eve
        .rpc(
            "tools/list",
            json!({"_meta": {"stroma/on_behalf_of": "@alice:example.org", "stroma/node": web}}),
        )
        .await;
    let (_, bo) = eve
        .rpc(
            "tools/list",
            json!({"on_behalf_of": "@bob:example.org", "node": web}),
        )
        .await;
    let (al, bo) = (names(&al), names(&bo));
    assert!(al.contains(&"space_create".to_owned()), "{al:?}");
    assert!(al.contains(&"role_grant".to_owned()), "{al:?}");
    assert!(bo.contains(&"space_create".to_owned()), "{bo:?}");
    assert!(!bo.contains(&"space_archive".to_owned()), "{bo:?}");
    assert!(al.contains(&"space_archive".to_owned()), "{al:?}");
    assert!(!al.contains(&"approval_decide".to_owned()), "{al:?}");
    let (_, dan) = eve
        .rpc(
            "tools/list",
            json!({"on_behalf_of": "@dan:example.org", "node": web}),
        )
        .await;
    assert!(dan.get("error").is_some(), "{dan}");

    // The deployment's documents, to every MCP client.
    let (_, res) = eve.rpc("resources/list", json!({})).await;
    assert_eq!(
        res["result"]["resources"][0]["uri"], "acme://guide",
        "{res}"
    );
    let (_, doc) = eve
        .rpc("resources/read", json!({"uri": "acme://guide"}))
        .await;
    assert!(
        doc["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("stroma-daemon"),
        "{doc}"
    );
    let (_, none) = eve
        .rpc("resources/read", json!({"uri": "acme://nothing"}))
        .await;
    assert!(none.get("error").is_some(), "{none}");

    // Where its own role holds: done for Bob at once, journaled in his name with the agent; no delegation anywhere.
    let r = eve
        .tool(
            "call_action",
            call(
                "space.create",
                json!({"name": "Homepage", "kind": "deliverable", "parent": web}),
                "@bob:example.org",
            ),
        )
        .await;
    assert_eq!(r["structuredContent"]["status"], "done", "{r}");
    let done = r["structuredContent"]["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let g = eve
        .tool(
            "get_call",
            json!({"call_id": done, "on_behalf_of": "@bob:example.org"}),
        )
        .await;
    assert_eq!(g["structuredContent"]["actor"]["agent"], EVE, "{g}");
    assert_eq!(
        g["structuredContent"]["actor"]["user"], "@bob:example.org",
        "{g}"
    );

    // Where it has no role (Intranet): held for Bob (by: self), nothing done.
    let r = eve
        .tool(
            "call_action",
            call(
                "space.create",
                json!({"name": "Wiki", "kind": "deliverable", "parent": other}),
                "@bob:example.org",
            ),
        )
        .await;
    assert_eq!(r["structuredContent"]["status"], "held", "{r}");
    let held = r["structuredContent"]["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let g = eve
        .tool(
            "get_call",
            json!({"call_id": held, "on_behalf_of": "@bob:example.org"}),
        )
        .await;
    assert_eq!(g["structuredContent"]["status"], "held", "{g}");

    // Another action, on its own space, within Alice's rights: held for Alice.
    let r = eve
        .tool(
            "call_action",
            call(
                "space.rename",
                json!({"node": web, "name": "Site"}),
                "@alice:example.org",
            ),
        )
        .await;
    assert_eq!(r["structuredContent"]["status"], "held", "{r}");

    // Beyond the person's rights (Dan has none): refused by the model, before any Gate.
    let r = eve
        .tool(
            "call_action",
            call(
                "space.create",
                json!({"name": "X", "kind": "deliverable", "parent": web}),
                "@dan:example.org",
            ),
        )
        .await;
    assert_eq!(
        (
            r["isError"].as_bool(),
            r["structuredContent"]["code"].as_str()
        ),
        (Some(true), Some("refused")),
        "{r}"
    );

    // Never for an agent, present or not.
    let r = eve
        .tool(
            "call_action",
            call(
                "approval.decide",
                json!({"call": held, "decision": "approve"}),
                "@bob:example.org",
            ),
        )
        .await;
    assert_eq!(r["structuredContent"]["code"], "denied", "{r}");

    // Its role taken back (the switch off): it waits for Bob again.
    let (s, b) = send(
        &app,
        "POST",
        "/_stroma/v1/actions/role.revoke",
        Some(&alice),
        json!({"node": web, "user": EVE}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let r = eve
        .tool(
            "call_action",
            call(
                "space.create",
                json!({"name": "Late", "kind": "deliverable", "parent": web}),
                "@bob:example.org",
            ),
        )
        .await;
    assert_eq!(r["structuredContent"]["status"], "held", "{r}");
}

/// `[agents.mandate]`: the own agent of a place of Alice alone acts for her with all her rights, on any space she has
/// access to, at once (here: renaming a space of another organization, creating an organization, reading her whole
/// tree); beyond her rights refused; the own agent of a place she shares acts as before (nothing here: no delegation);
/// switched off by her, as before; switched on again, at once; never switched by an agent.
#[tokio::test]
async fn the_account_mandate_acts_with_all_her_rights_from_her_own_places_only() {
    let c = components_mandate();
    let a = wiring::assemble(&c, wiring::authorizer(&c)).unwrap();
    let app = a.api.clone();
    let alice = login(&app, "alice").await;
    let bob = login(&app, "bob").await;
    let create = |name: &str, kind: &str, parent: Option<&str>| {
        let mut v = json!({"name": name, "kind": kind});
        if let Some(p) = parent {
            v["parent"] = json!(p);
        }
        v
    };
    async fn made(app: &Router, who: &str, body: Value) -> String {
        let (s, b) = send(
            app,
            "POST",
            "/_stroma/v1/actions/space.create",
            Some(who),
            body,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b["node"].as_str().unwrap().to_owned()
    }
    let mine = made(&app, &alice, create("Alice", "organization", None)).await;
    let private = made(&app, &alice, create("Private", "project", Some(&mine))).await;
    let acme = made(&app, &alice, create("Acme", "organization", None)).await;
    let web = made(&app, &alice, create("Web", "project", Some(&acme))).await;
    let bobco = made(&app, &bob, create("Bobco", "organization", None)).await;
    let (s, b) = send(
        &app,
        "POST",
        "/_stroma/v1/actions/role.grant",
        Some(&alice),
        json!({"node": acme, "user": "@bob:example.org", "role": "member"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let agent = |r: &str| format!("stroma_agent_{}", r.rsplit('~').next().unwrap());
    async fn mcp_of(app: &Router, local: &str) -> Mcp {
        let (_, t) = exchange(app, local).await;
        let mut m = Mcp {
            app: app.clone(),
            token: t["access_token"].as_str().unwrap().to_owned(),
            session: None,
        };
        m.rpc("initialize", json!({"protocolVersion": "2025-11-25"}))
            .await;
        m
    }
    let mut own = mcp_of(&app, &agent(&private)).await;
    let alice_id = "@alice:example.org";
    let call = |action: &str, input: Value| json!({"action": action, "input": input, "on_behalf_of": alice_id});

    // From her own place: the mandate holds, told to the agent.
    let who = own.tool("whoami", json!({"on_behalf_of": alice_id})).await;
    assert_eq!(who["structuredContent"]["mandate"]["holds"], true, "{who}");
    let (_, list) = own
        .rpc(
            "tools/list",
            json!({"_meta": {"stroma/on_behalf_of": alice_id}}),
        )
        .await;
    assert_eq!(
        list["result"]["_meta"]["stroma/mandate"]["holds"], true,
        "{list}"
    );
    let names: Vec<String> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(names.contains(&"space_create".to_owned()), "{names:?}");
    assert!(!names.contains(&"approval_decide".to_owned()), "{names:?}");
    let (_, there) = own
        .rpc("tools/list", json!({"on_behalf_of": alice_id, "node": web}))
        .await;
    assert!(
        there["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "space_rename"),
        "{there}"
    );

    // Anything within her rights, anywhere, at once: another organization's space renamed, an organization created.
    let r = own
        .tool(
            "call_action",
            call("space.rename", json!({"node": web, "name": "Site"})),
        )
        .await;
    assert_eq!(r["structuredContent"]["status"], "done", "{r}");
    let r = own
        .tool(
            "call_action",
            call("space.create", create("Newco", "organization", None)),
        )
        .await;
    assert_eq!(r["structuredContent"]["status"], "done", "{r}");
    // Her whole tree, as she sees it.
    let t = own
        .tool("get_tree", json!({"on_behalf_of": alice_id}))
        .await;
    assert_eq!(t["isError"], false, "{t}");
    let tree = t["structuredContent"].to_string();
    assert!(tree.contains("Acme") && tree.contains("Newco"), "{tree}");
    assert!(!tree.contains("Bobco"), "{tree}");

    // Beyond her rights: refused by the model.
    let r = own
        .tool(
            "call_action",
            call("space.create", create("Hack", "project", Some(&bobco))),
        )
        .await;
    assert_eq!(r["isError"], true, "{r}");
    assert_ne!(r["structuredContent"]["status"], "done", "{r}");

    // Never for an agent: switching her mandate.
    let r = own
        .tool(
            "call_action",
            call("agent.mandate", json!({"node": mine, "on": true})),
        )
        .await;
    assert_eq!(r["structuredContent"]["code"], "denied", "{r}");

    // From a place she shares (Web, with Bob): as before (no delegation, no presence: nothing).
    let mut shared = mcp_of(&app, &agent(&web)).await;
    let r = shared
        .tool(
            "call_action",
            call("space.rename", json!({"node": web, "name": "Shared"})),
        )
        .await;
    assert_ne!(r["structuredContent"]["status"], "done", "{r}");
    let who = shared
        .tool("whoami", json!({"on_behalf_of": alice_id}))
        .await;
    assert_eq!(who["structuredContent"]["mandate"]["holds"], false, "{who}");

    // Only her own root is switched, by her.
    let (s, b) = send(
        &app,
        "POST",
        "/_stroma/v1/actions/agent.mandate",
        Some(&alice),
        json!({"node": acme, "on": false}),
    )
    .await;
    assert_ne!(s, StatusCode::OK, "{b}");
    // Off: as before.
    let (s, b) = send(
        &app,
        "POST",
        "/_stroma/v1/actions/agent.mandate",
        Some(&alice),
        json!({"node": mine, "on": false}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let r = own
        .tool(
            "call_action",
            call("space.rename", json!({"node": web, "name": "Off"})),
        )
        .await;
    assert_ne!(r["structuredContent"]["status"], "done", "{r}");
    let who = own.tool("whoami", json!({"on_behalf_of": alice_id})).await;
    assert_eq!(
        who["structuredContent"]["mandate"]["switched_off"], true,
        "{who}"
    );
    // Its row is never an ordinary delegation, and shows as the mandate among what she gave.
    let (_, given) = send(
        &app,
        "GET",
        "/_stroma/v1/delegations",
        Some(&alice),
        Value::Null,
    )
    .await;
    assert_eq!(given["given"][0]["mandate"], true, "{given}");
    // On again: at once.
    let (s, b) = send(
        &app,
        "POST",
        "/_stroma/v1/actions/agent.mandate",
        Some(&alice),
        json!({"node": mine, "on": true}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let r = own
        .tool(
            "call_action",
            call("space.rename", json!({"node": web, "name": "Again"})),
        )
        .await;
    assert_eq!(r["structuredContent"]["status"], "done", "{r}");
}
