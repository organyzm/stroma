// SPDX-License-Identifier: AGPL-3.0-or-later
//! Assembly test: the daemon's parts put together in memory (MemStore,
//! FakeMatrix), driven through the HTTP API. Replacing the Authorizer by a
//! test implementation is one argument of `wiring::assemble`: nothing else
//! changes (criterion of stroma-03).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use stroma_actions::{Authorizer, AuthzDecision, AuthzRequest};
use stroma_api::{AuthError, OpenIdVerifier};
use stroma_daemon::wiring::{self, Components};
use stroma_graph::UserId;
use stroma_graph::mem::MemStore;
use stroma_graph::ports::kinds::StaticKinds;
use stroma_matrix::state::MemMatrixState;
use stroma_matrix::testing::FakeMatrix;
use tower::ServiceExt;

/// Accepts "<localpart>-token" from example.org.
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

#[derive(Debug)]
struct RefuseAll;

#[async_trait]
impl Authorizer for RefuseAll {
    async fn authorize(&self, _r: &AuthzRequest) -> AuthzDecision {
        AuthzDecision::Refuse {
            reason: "test authorizer".into(),
        }
    }
}

fn components() -> (Components, MemStore) {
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
    let c = Components {
        store: Arc::new(store.clone()),
        feed: Arc::new(store.clone()),
        kinds: Arc::new(
            StaticKinds::from_yaml(include_str!("../../../kinds/organyzm.yaml")).unwrap(),
        ),
        matrix,
        state: Arc::new(MemMatrixState::default()),
        verifier: Arc::new(FakeOpenId),
        public_url: None,
        session_ttl: Duration::from_secs(60),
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
        mcp: None,
    };
    (c, store)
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
    let res = app
        .clone()
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn login(app: &Router, who: &str) -> String {
    let (s, b) = send(app, "POST", "/_stroma/v0/login/openid", None,
        json!({"access_token": format!("{who}-token"), "matrix_server_name": "example.org", "token_type": "Bearer"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["user_id"], format!("@{who}:example.org"));
    b["token"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn the_authorizer_is_chosen_in_wiring_only() {
    let (c, store) = components();
    let refusing = wiring::assemble(&c, Arc::new(RefuseAll)).unwrap();
    let token = login(&refusing.api, "alice").await;
    let (s, b) = send(
        &refusing.api,
        "POST",
        "/_stroma/v0/actions/space.create",
        Some(&token),
        json!({"name": "Acme", "kind": "organization"}),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["code"], "refused");
    assert!(b["error"].as_str().unwrap().contains("test authorizer"));
    assert!(store.nodes().is_empty());

    let real = wiring::assemble(&c, wiring::authorizer(&c)).unwrap();
    let token = login(&real.api, "alice").await;
    let (s, b) = send(
        &real.api,
        "POST",
        "/_stroma/v0/actions/space.create",
        Some(&token),
        json!({"name": "Acme", "kind": "organization"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(store.nodes().len(), 1);
}

#[tokio::test]
async fn the_api_reads_previews_and_refuses() {
    let (c, _store) = components();
    let a = wiring::assemble(&c, wiring::authorizer(&c)).unwrap();
    let (s, _) = send(&a.api, "GET", "/_stroma/v0/tree", None, Value::Null).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let t = login(&a.api, "alice").await;
    let (_, acme) = send(
        &a.api,
        "POST",
        "/_stroma/v0/actions/space.create",
        Some(&t),
        json!({"name": "Acme", "kind": "organization"}),
    )
    .await;
    let acme = acme["node"].as_str().unwrap().to_owned();
    // The projection gives Acme its room; Alice owns it (she made it).
    a.projection.start().await.unwrap();
    while a.projection.run_once(100).await.unwrap() > 0 {}
    let (s, n) = send(
        &a.api,
        "GET",
        &format!("/_stroma/v0/nodes/{acme}"),
        Some(&t),
        Value::Null,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(n["hydration"], "ready");
    // Alice made Acme: she owns it and creates under it; Bob has no role.
    let (s, b) = send(
        &a.api,
        "POST",
        "/_stroma/v0/actions/space.create",
        Some(&t),
        json!({"name": "Clients", "kind": "folder", "parent": acme}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let tb = login(&a.api, "bob").await;
    let (s, b) = send(
        &a.api,
        "POST",
        "/_stroma/v0/actions/space.create",
        Some(&tb),
        json!({"name": "Bob's", "kind": "folder", "parent": acme}),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert!(b["error"].as_str().unwrap().contains("no role"), "{b}");
    // Bob sees nothing of the tree until Alice gives him a role.
    let (_, b) = send(&a.api, "GET", "/_stroma/v0/tree", Some(&tb), Value::Null).await;
    assert_eq!(b["total"], 0, "{b}");
    let (s, b) = send(
        &a.api,
        "GET",
        &format!("/_stroma/v0/nodes/{acme}"),
        Some(&tb),
        Value::Null,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    let (s, b) = send(
        &a.api,
        "POST",
        "/_stroma/v0/actions/role.grant",
        Some(&t),
        json!({"node": acme, "user": "@bob:example.org", "role": "member"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (_, b) = send(&a.api, "GET", "/_stroma/v0/tree", Some(&tb), Value::Null).await;
    assert_eq!(b["total"], 2, "{b}");
    let (s, b) = send(
        &a.api,
        "GET",
        &format!("/_stroma/v0/can?user=bob&permission=contribute&node={acme}"),
        Some(&tb),
        Value::Null,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["allowed"], true, "{b}");
    assert!(
        b["reason"].as_str().unwrap().contains("member on Acme"),
        "{b}"
    );
    // The grouped check (D121): Bob's own answers, in order; a space he does not see is not_found.
    let (s, b) = send(
        &a.api,
        "POST",
        "/_stroma/v1/can",
        Some(&tb),
        json!({"checks": [
            {"permission": "contribute", "node": acme},
            {"permission": "manage", "node": acme},
            {"permission": "view", "node": "nowhere"},
            {"permission": "contribute", "node": acme},
        ]}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["user"], "@bob:example.org", "{b}");
    let res = b["results"].as_array().unwrap();
    assert_eq!(res.len(), 4, "{b}");
    assert_eq!(res[0]["allowed"], true, "{b}");
    assert_eq!(res[0]["permission"], "contribute", "{b}");
    assert_eq!(res[1]["allowed"], false, "{b}");
    assert_eq!(res[2]["allowed"], false, "{b}");
    assert_eq!(res[2]["code"], "not_found", "{b}");
    assert_eq!(res[3], res[0], "{b}");
    // For the signed-in person only; bounded.
    let (s, b) = send(
        &a.api,
        "POST",
        "/_stroma/v1/can",
        Some(&tb),
        json!({"checks": [{"permission": "manage", "node": acme, "user": "@alice:example.org"}]}),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    let many: Vec<Value> = (0..101)
        .map(|_| json!({"permission": "view", "node": acme}))
        .collect();
    let (s, b) = send(
        &a.api,
        "POST",
        "/_stroma/v1/can",
        Some(&tb),
        json!({ "checks": many }),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    let (s, _) = send(
        &a.api,
        "POST",
        "/_stroma/v1/can",
        None,
        json!({"checks": []}),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // Bob may not give a role he does not hold.
    let (s, b) = send(
        &a.api,
        "POST",
        "/_stroma/v0/actions/role.grant",
        Some(&tb),
        json!({"node": acme, "user": "@carla:example.org", "role": "owner"}),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let (s, b) = send(
        &a.api,
        "POST",
        "/_stroma/v0/preview/space.create",
        Some(&t),
        json!({"name": "X", "kind": "organization"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["structure"]["changes"][0]["type"], "node.created");
    let (s, b) = send(
        &a.api,
        "POST",
        "/_stroma/v0/actions/space.move",
        Some(&t),
        json!({"node": acme.clone(), "to": acme.clone()}),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "cycle");
    let (s, b) = send(
        &a.api,
        "GET",
        "/_stroma/v0/tree?limit=1",
        Some(&t),
        Value::Null,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(b["nodes"].as_array().unwrap().len(), 1);
    // Each entry says the visibility set on the node by itself: the model's
    // default until space.set_visibility sets another (an app ranges the
    // public spaces apart).
    let entry = |b: &Value| {
        b["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == json!(acme))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let (_, b) = send(&a.api, "GET", "/_stroma/v0/tree", Some(&t), Value::Null).await;
    assert_eq!(entry(&b)["visibility"], "private", "{b}");
    let (s, b) = send(
        &a.api,
        "POST",
        "/_stroma/v0/actions/space.set_visibility",
        Some(&t),
        json!({"node": acme.clone(), "visibility": "public"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (_, b) = send(&a.api, "GET", "/_stroma/v0/tree", Some(&t), Value::Null).await;
    assert_eq!(entry(&b)["visibility"], "public", "{b}");
    let (s, b) = send(
        &a.api,
        "POST",
        "/_stroma/v0/actions/space.set_visibility",
        Some(&t),
        json!({"node": acme.clone(), "visibility": "private"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = send(&a.api, "GET", "/_stroma/v0/kinds", Some(&t), Value::Null).await;
    assert_eq!((s, b["name"].as_str()), (StatusCode::OK, Some("organyzm")));
    let (s, b) = send(&a.api, "GET", "/_stroma/v0/openapi.json", None, Value::Null).await;
    assert_eq!(s, StatusCode::OK);
    assert!(b["paths"].get("/_stroma/v1/tree").is_some());
    let (s, b) = send(
        &a.api,
        "POST",
        "/_stroma/v0/login/openid",
        None,
        json!({"access_token": "nope", "matrix_server_name": "example.org"}),
    )
    .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::UNAUTHORIZED, Some("openid"))
    );
}

#[tokio::test]
async fn requests_wire_a_device_gate_the_vouch_and_the_verification_page() {
    let (mut c, store) = components();
    // Without stroma-requests: no vouch in the catalog, the Gate still keeps
    // the model's device actions for device-checked callers.
    let plain = wiring::assemble(&c, wiring::authorizer(&c)).unwrap();
    assert!(plain.pipeline.catalog().get("member.vouch").is_none());
    assert!(plain.processor.is_none());
    c.requests = Some(wiring::RequestsWiring {
        handle: stroma_requests::DeviceHandle::new(),
        links: stroma_requests::SecretLinks::new(None),
        store: Arc::new(stroma_requests::MemRequestStore::default()),
        mode: stroma_requests::IdentityMode::Verified,
        verify_code: "a-long-verify-code".into(),
    });
    let a = wiring::assemble(&c, wiring::authorizer(&c)).unwrap();
    assert!(a.pipeline.catalog().get("member.vouch").is_some());
    assert!(a.processor.is_some());
    let token = login(&a.api, "alice").await;
    let (s, b) = send(
        &a.api,
        "POST",
        "/_stroma/v0/actions/space.create",
        Some(&token),
        json!({"name": "Acme", "kind": "organization"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let acme = b["node"].as_str().unwrap().to_owned();
    // The owner of Acme, through the API (the server's word only): denied.
    let (s, b) = send(
        &a.api,
        "POST",
        "/_stroma/v0/actions/member.vouch",
        Some(&token),
        json!({"node": acme, "user": "@carla:example.org", "master_key": "A".repeat(43)}),
    )
    .await;
    assert_ne!(s, StatusCode::OK, "{b}");
    assert!(
        b.to_string().contains("only runs from a checked device"),
        "{b}"
    );
    assert!(store.nodes().len() == 1);
    // The verification page is served, behind its code.
    let (s, _) = send(&a.api, "GET", "/_stroma/verify", None, Value::Null).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn v1_search_journal_and_approvals_with_v0_as_an_alias() {
    let (c, _store) = components();
    let a = wiring::assemble(&c, wiring::authorizer(&c)).unwrap();
    let (s, v) = send(&a.api, "GET", "/_stroma/v1/version", None, Value::Null).await;
    assert_eq!((s, v["api"].as_str()), (StatusCode::OK, Some("1")));
    let (s, _) = send(&a.api, "GET", "/_stroma/v1/calls", None, Value::Null).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let alice = login(&a.api, "alice").await;
    let bob = login(&a.api, "bob").await;
    let create = |name: &str, parent: Option<&str>| {
        let mut input = json!({ "name": name, "kind": if parent.is_some() { "project" } else { "organization" } });
        if let Some(p) = parent {
            input["parent"] = json!(p);
        }
        input
    };
    let (s, acme) = send(
        &a.api,
        "POST",
        "/_stroma/v1/actions/space.create",
        Some(&alice),
        create("Acme Studio", None),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{acme}");
    let acme = acme["node"].as_str().unwrap().to_owned();
    let (_, dupont) = send(
        &a.api,
        "POST",
        "/_stroma/v0/actions/space.create",
        Some(&alice),
        create("Dupont Bakery", Some(&acme)),
    )
    .await;
    let dupont = dupont["node"].as_str().unwrap().to_owned();
    send(
        &a.api,
        "POST",
        "/_stroma/v1/actions/space.create",
        Some(&alice),
        create("Website", Some(&acme)),
    )
    .await;

    // One action of the catalog; an unknown one.
    let (s, d) = send(
        &a.api,
        "GET",
        "/_stroma/v1/actions/space.create",
        Some(&alice),
        Value::Null,
    )
    .await;
    assert_eq!(
        (s, d["name"].as_str()),
        (StatusCode::OK, Some("space.create"))
    );
    let (s, d) = send(
        &a.api,
        "GET",
        "/_stroma/v1/actions/nope.nope",
        Some(&alice),
        Value::Null,
    )
    .await;
    assert_eq!(
        (s, d["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("unknown_action"))
    );

    // Search: every word, with the path above; Bob (no role) finds nothing.
    let (s, r) = send(
        &a.api,
        "GET",
        "/_stroma/v1/search?q=bakery%20dup",
        Some(&alice),
        Value::Null,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["total"], 1);
    assert_eq!(r["nodes"][0]["id"], json!(dupont));
    assert_eq!(r["nodes"][0]["path"], json!(["Acme Studio"]));
    let (_, r) = send(
        &a.api,
        "GET",
        &format!("/_stroma/v1/search?root={acme}&kind=project"),
        Some(&alice),
        Value::Null,
    )
    .await;
    assert_eq!(r["total"], 2);
    let (_, r) = send(
        &a.api,
        "GET",
        "/_stroma/v1/search?q=bakery",
        Some(&bob),
        Value::Null,
    )
    .await;
    assert_eq!(r["total"], 0);

    // The journal: Alice's own calls, newest first, in pages; Bob sees none of them.
    let (_, page) = send(
        &a.api,
        "GET",
        "/_stroma/v1/calls?limit=2",
        Some(&alice),
        Value::Null,
    )
    .await;
    let calls = page["calls"].as_array().unwrap();
    assert_eq!(calls.len(), 2, "{page}");
    assert_eq!(calls[0]["status"], "done");
    let cursor = page["next_cursor"].as_str().unwrap().to_owned();
    let (_, rest) = send(
        &a.api,
        "GET",
        &format!("/_stroma/v1/calls?cursor={cursor}"),
        Some(&alice),
        Value::Null,
    )
    .await;
    assert!(rest["next_cursor"].is_null());
    let all: Vec<Value> = calls
        .iter()
        .chain(rest["calls"].as_array().unwrap())
        .cloned()
        .collect();
    let mut names: Vec<&str> = all
        .iter()
        .filter_map(|c| c["input"]["name"].as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["Acme Studio", "Dupont Bakery", "Website"], "{rest}");
    let first = all
        .iter()
        .find(|c| c["input"]["name"] == "Acme Studio")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (s, one) = send(
        &a.api,
        "GET",
        &format!("/_stroma/v1/calls/{first}"),
        Some(&alice),
        Value::Null,
    )
    .await;
    assert_eq!(
        (s, one["input"]["name"].as_str()),
        (StatusCode::OK, Some("Acme Studio"))
    );
    let (s, _) = send(
        &a.api,
        "GET",
        &format!("/_stroma/v1/calls/{first}"),
        Some(&bob),
        Value::Null,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Approvals: nothing held here.
    let (s, ap) = send(
        &a.api,
        "GET",
        "/_stroma/v1/approvals",
        Some(&alice),
        Value::Null,
    )
    .await;
    assert_eq!(
        (s, ap["approvals"].as_array().map(Vec::len)),
        (StatusCode::OK, Some(0))
    );
    let (s, _) = send(
        &a.api,
        "GET",
        &format!("/_stroma/v1/approvals/{first}"),
        Some(&alice),
        Value::Null,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // v0 answers the same routes.
    let (s, r) = send(
        &a.api,
        "GET",
        "/_stroma/v0/search?q=website",
        Some(&alice),
        Value::Null,
    )
    .await;
    assert_eq!((s, r["total"].as_u64()), (StatusCode::OK, Some(1)));
}
