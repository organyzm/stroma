// SPDX-License-Identifier: AGPL-3.0-or-later
//! A capability served over HTTP (a mock endpoint on the loopback), through the
//! whole write path: enabled on a space with its account (journaled without the
//! secret), refused where it is not enabled, previewed with its `secrets` impact,
//! called with a signed body carrying the account and the call ID, journaled done;
//! an error answer is journaled failed.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use serde_json::{Value, json};
use stroma_actions::{
    CallError, CallOutcome, CallRequest, Catalog, ExecutorRef, OpenGate, PermitAll, Pipeline,
};
use stroma_capabilities::executor::Callback;
use stroma_capabilities::{
    CapabilitiesExecutor, CapabilityGate, HttpExecutor, Manifest, MemCapStore, Registry,
    SealedAccount, Sealer, SecretsImpacts, Service, Signer,
};
use stroma_graph::mem::MemStore;
use stroma_graph::ports::impacts::NoImpacts;
use stroma_graph::ports::kinds::StaticKinds;
use stroma_graph::ports::store::CallStatus;
use stroma_graph::{Actor, UserId};

const SECRET: &str = "smtp://user:Pa55-very-secret@mail.example:25";
const KEY: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
const SIGNING: &[u8] = b"a signing secret of at least 32 characters";

/// A request the mock capability received: action, headers, body, signature good.
type Received = (String, HeaderMap, Value, bool);

#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Vec<Received>>>);

async fn action(
    State(seen): State<Seen>,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let ok = Signer::new(SIGNING)
        .verify(
            headers
                .get("stroma-signature")
                .and_then(|v| v.to_str().ok()),
            &body,
            now,
        )
        .is_ok();
    let v: Value = serde_json::from_slice(&body).unwrap();
    seen.0.lock().unwrap().push((name, headers, v.clone(), ok));
    if !ok {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": "bad signature"})),
        );
    }
    if v["input"]["subject"] == "fail" {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": "mailbox refused"})),
        );
    }
    (
        StatusCode::OK,
        axum::Json(json!({"output": {"sent": true, "to": v["input"]["to"]}})),
    )
}

async fn serve(seen: Seen) -> String {
    let app = Router::new()
        .route("/actions/{name}", post(action))
        .with_state(seen);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    url
}

fn bob() -> Actor {
    Actor::person(UserId::parse("@bob:acme.example").unwrap())
}

#[tokio::test]
async fn a_capability_through_the_write_path() {
    let seen = Seen::default();
    let url = serve(seen.clone()).await;
    let manifest = Manifest::from_toml(
        r#"
name = "mail"
account = "space"
[secrets]
smtp_url = "smtp://user:password@host:port"
[actions.send]
requires = "contribute"
[actions.send.input]
to = "string"
subject = "string"
"#,
    )
    .unwrap();
    let mut reg = Registry::new();
    reg.add(Service {
        manifest,
        url: url.clone(),
        signer: Signer::new(SIGNING),
        oauth: None,
    })
    .unwrap();
    // A capability that calls the graph back (D123): role.* with the call's bounded token.
    reg.add(Service {
        manifest: Manifest::from_toml(
            "name = \"cb\"\naccount = \"none\"\ncalls = [\"role.*\"]\n[actions.go]\nrequires = \"view\"\n",
        )
        .unwrap(),
        url,
        signer: Signer::new(SIGNING),
        oauth: None,
    })
    .unwrap();
    let reg = Arc::new(reg);
    let graph = MemStore::new();
    let caps = MemCapStore::new();
    let sealer = Arc::new(Sealer::from_hex(KEY).unwrap());
    let kinds = Arc::new(
        StaticKinds::from_yaml("name: any\nversion: 1\nkinds:\n  n: {room: space, hydrate: on_demand, root: true, children: [\"*\"]}\n")
            .unwrap(),
    );
    let catalog = Catalog::builtin().unwrap();
    stroma_capabilities::mgmt::register(&catalog).unwrap();
    reg.register(&catalog).unwrap();
    let sessions = stroma_api::Sessions::new(std::time::Duration::from_secs(60));
    let token_sessions = sessions.clone();
    let http = Arc::new(HttpExecutor::new(
        reg.clone(),
        Arc::new(caps.clone()),
        Arc::new(graph.clone()),
        Some(sealer.clone()),
        Some(Callback {
            sessions,
            api_url: "http://stroma.invalid/_stroma/v0".into(),
            ttl: std::time::Duration::from_secs(60),
        }),
    ));
    let pipeline = Pipeline::builder(catalog, Arc::new(graph.clone()), kinds.clone())
        .authorizer(Arc::new(PermitAll))
        .gate(Arc::new(CapabilityGate::new(
            Arc::new(OpenGate),
            reg.clone(),
            Arc::new(caps.clone()),
            kinds,
        )))
        .impacts(Arc::new(SecretsImpacts::new(
            Arc::new(NoImpacts),
            reg.clone(),
            Arc::new(caps.clone()),
        )))
        .executor(ExecutorRef("mail".into()), http.clone())
        .executor(ExecutorRef("cb".into()), http)
        .executor(
            ExecutorRef(stroma_capabilities::MGMT_EXECUTOR.into()),
            Arc::new(CapabilitiesExecutor::new(
                reg.clone(),
                Arc::new(caps.clone()),
                Arc::new(graph.clone()),
                Some(sealer.clone()),
            )),
        )
        .build()
        .unwrap();
    let call = |action: &str, input: Value| CallRequest {
        actor: bob(),
        action: action.into(),
        input,
    };
    let Ok(CallOutcome::Done {
        node: Some(node), ..
    }) = pipeline
        .call(call("space.create", json!({"name": "Dupont", "kind": "n"})))
        .await
    else {
        panic!("create");
    };
    let node = node.to_string();
    let send = json!({"node": node, "to": "client@bakery.fr", "subject": "Hello"});

    // Not enabled: denied by the Gate, nothing sent.
    let e = pipeline
        .call(call("mail.send", send.clone()))
        .await
        .unwrap_err();
    assert!(
        matches!(&e.error, CallError::Denied(r) if r.contains("not enabled")),
        "{e:?}"
    );
    assert!(seen.0.lock().unwrap().is_empty());

    // Enabled with its account: journaled without the secret, sealed in the store.
    let enable = json!({"node": node, "capability": "mail", "settings": {"from": "studio@acme.example"},
                        "account": {"smtp_url": SECRET}});
    let Ok(CallOutcome::Done {
        call_id, output, ..
    }) = pipeline.call(call("capability.enable", enable)).await
    else {
        panic!("enable");
    };
    assert_eq!(output["account_fields"], json!(["smtp_url"]));
    // The capability store journals the call with its write (in memory here).
    let cj = caps.journal();
    let cj = cj.iter().find(|e| e.call_id == call_id).unwrap();
    assert_eq!(cj.status, CallStatus::Done);
    assert_eq!(cj.input["account"], json!("[secret]"));
    assert!(!serde_json::to_string(&cj).unwrap().contains("very-secret"));
    let acc: Vec<SealedAccount> = caps.accounts();
    assert_eq!(acc[0].fields, vec!["smtp_url".to_owned()]);
    assert!(!acc[0].sealed.windows(6).any(|w| w == b"secret"));

    // Preview: which account would be used, never its value.
    let p = pipeline
        .preview(call("mail.send", send.clone()))
        .await
        .unwrap();
    let imp = p
        .impacts
        .iter()
        .find(|i| i.kind == "secrets.used")
        .expect("secrets impact");
    assert!(
        imp.summary.contains("smtp_url") && !imp.summary.contains("very-secret"),
        "{imp:?}"
    );
    assert!(seen.0.lock().unwrap().is_empty(), "a preview calls nothing");

    // The call: signed, with the account and the call ID; journaled done.
    let Ok(CallOutcome::Done {
        call_id, output, ..
    }) = pipeline.call(call("mail.send", send.clone())).await
    else {
        panic!("send");
    };
    assert_eq!(output, json!({"sent": true, "to": "client@bakery.fr"}));
    {
        let s = seen.0.lock().unwrap();
        let (name, headers, body, ok) = &s[0];
        assert!(ok, "signature checked by the capability");
        assert_eq!(name, "mail.send");
        assert_eq!(headers["stroma-call-id"], call_id.as_str());
        assert_eq!(headers["idempotency-key"], call_id.as_str());
        assert_eq!(body["account"]["smtp_url"], SECRET);
        assert_eq!(body["settings"]["from"], "studio@acme.example");
        assert_eq!(body["actor"]["user"], "@bob:acme.example");
        assert_eq!(body["instance"], "default");
        assert!(
            body["api"]["token"].as_str().is_none(),
            "no calls declared: no token"
        );
    }
    let entries = graph.journal_entries();
    let j = entries.iter().find(|e| e.call_id == call_id).unwrap();
    assert_eq!(j.status, CallStatus::Done);
    assert_eq!(j.output, Some(output));

    // An error answer: failed, journaled with the reason.
    let mut bad = send.clone();
    bad["subject"] = json!("fail");
    let e = pipeline.call(call("mail.send", bad)).await.unwrap_err();
    assert!(
        matches!(&e.error, CallError::Executor(r) if r.contains("mailbox refused")),
        "{e:?}"
    );
    let entries = graph.journal_entries();
    assert_eq!(
        entries
            .iter()
            .find(|x| x.call_id == e.call_id)
            .unwrap()
            .status,
        CallStatus::Failed
    );

    // A secret in a message is refused before it runs.
    let parsed = stroma_capabilities::mgmt::SCHEMAS.len();
    assert_eq!(parsed, 6);
    let catalog = pipeline.catalog();
    assert!(catalog.has_secrets("capability.enable"));
    assert!(!catalog.has_secrets("mail.send"));

    // D123: the bounded token of a call the person sent from her device carries that proof to the
    // sub-calls (named by the call); from a session, or an agent's call, it carries nothing.
    let Ok(CallOutcome::Done { .. }) = pipeline
        .call(call(
            "capability.enable",
            json!({"node": node, "capability": "cb"}),
        ))
        .await
    else {
        panic!("enable cb");
    };
    let eve = UserId::parse("@stroma_agent_eve:acme.example").unwrap();
    for (actor, carried) in [
        (bob(), false),
        (
            bob().from_device("BOBDEV", stroma_graph::IdentityTrust::Verified),
            true,
        ),
        (Actor::agent_for(bob().user, eve), false),
    ] {
        let before = seen.0.lock().unwrap().len();
        let out = pipeline
            .call(CallRequest {
                actor,
                action: "cb.go".into(),
                input: json!({"node": node}),
            })
            .await;
        assert!(matches!(out, Ok(CallOutcome::Done { .. })), "{out:?}");
        let s = seen.0.lock().unwrap();
        let body = &s[before].2;
        assert_eq!(body["api"]["calls"], json!(["role.*"]));
        let got = token_sessions
            .actor(body["api"]["token"].as_str().unwrap())
            .unwrap();
        assert_eq!(got.user, bob().user);
        assert_eq!(got.proof.is_carried(), carried, "{body}");
        assert_eq!(got.is_device_checked(), carried);
        if carried {
            assert_eq!(got.proof.through(), body["call_id"].as_str());
        }
    }
}

/// A Gate that holds everything.
#[derive(Debug)]
struct HoldAll;

#[async_trait::async_trait]
impl stroma_actions::Gate for HoldAll {
    async fn check(&self, _req: &stroma_actions::GateRequest) -> stroma_actions::GateDecision {
        stroma_actions::GateDecision::Hold(stroma_actions::Hold {
            reason: "test".into(),
            by: stroma_graph::ports::held::Approver::Permission("manage".into()),
            node: None,
            expires_at_ms: 0,
            flow: "stroma/default/approval".into(),
            level: Default::default(),
        })
    }
}

#[tokio::test]
async fn an_action_carrying_secrets_never_waits() {
    let mut reg = Registry::new();
    reg.add(Service {
        manifest: Manifest::from_toml(
            "name = \"mail\"\naccount = \"space\"\n[secrets]\nsmtp_url = \"x\"\n[actions.send]\n",
        )
        .unwrap(),
        url: "http://127.0.0.1:9".into(),
        signer: Signer::new(SIGNING),
        oauth: None,
    })
    .unwrap();
    let reg = Arc::new(reg);
    let graph = MemStore::new();
    let caps = MemCapStore::new();
    let kinds = Arc::new(
        StaticKinds::from_yaml("name: any\nversion: 1\nkinds:\n  n: {room: space, hydrate: on_demand, root: true, children: [\"*\"]}\n")
            .unwrap(),
    );
    let catalog = Catalog::builtin().unwrap();
    stroma_capabilities::mgmt::register(&catalog).unwrap();
    reg.register(&catalog).unwrap();
    let pipeline = Pipeline::builder(catalog, Arc::new(graph.clone()), kinds)
        .authorizer(Arc::new(PermitAll))
        .gate(Arc::new(HoldAll))
        .executor(
            ExecutorRef("mail".into()),
            Arc::new(HttpExecutor::new(
                reg.clone(),
                Arc::new(caps.clone()),
                Arc::new(graph.clone()),
                None,
                None,
            )),
        )
        .executor(
            ExecutorRef(stroma_capabilities::MGMT_EXECUTOR.into()),
            Arc::new(CapabilitiesExecutor::new(
                reg,
                Arc::new(caps.clone()),
                Arc::new(graph.clone()),
                None,
            )),
        )
        .build()
        .unwrap();
    let e = pipeline
        .call(CallRequest {
            actor: bob(),
            action: "account.connect".into(),
            input: json!({"capability": "mail", "account": {"smtp_url": SECRET}}),
        })
        .await
        .unwrap_err();
    assert!(
        matches!(&e.error, CallError::Denied(r) if r.contains("carries secrets")),
        "{e:?}"
    );
    assert!(graph.held_entries().is_empty(), "nothing held");
    let j = graph.journal_entries();
    let j = j.iter().find(|x| x.call_id == e.call_id).unwrap();
    assert_eq!(j.status, CallStatus::Denied);
    assert_eq!(j.input["account"], json!("[secret]"));
    assert!(
        graph
            .journal_entries()
            .iter()
            .all(|x| !x.input.to_string().contains("very-secret"))
    );
}
