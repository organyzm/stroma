// SPDX-License-Identifier: AGPL-3.0-or-later
//! Accounts of a capability with `account = "user_or_space"` (oz-stroma-23): the caller's own
//! account first, with her own settings (an AI of her account), else the space's; an instance named
//! in the call takes the space's; `account.disconnect` takes hers away; `capability.copy` installs on
//! another space what holds on one, its account sealed again for the other space by Stroma.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum::routing::post;
use serde_json::{Value, json};
use stroma_actions::{
    CallOutcome, CallRequest, Catalog, ExecutorRef, OpenGate, PermitAll, Pipeline,
};
use stroma_capabilities::{
    CapabilitiesExecutor, CapabilityGate, HttpExecutor, Manifest, MemCapStore, Registry, Sealer,
    SecretScope, SecretsImpacts, Service, Signer,
};
use stroma_graph::mem::MemStore;
use stroma_graph::ports::impacts::NoImpacts;
use stroma_graph::ports::kinds::StaticKinds;
use stroma_graph::{Actor, UserId};

const KEY: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
const SIGNING: &[u8] = b"a signing secret of at least 32 characters";

#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Vec<Value>>>);

async fn action(State(seen): State<Seen>, Path(_): Path<String>, body: Bytes) -> impl IntoResponse {
    let v: Value = serde_json::from_slice(&body).unwrap();
    seen.0.lock().unwrap().push(v);
    axum::Json(json!({"output": {"answered": true}}))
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

fn carla() -> Actor {
    Actor::person(UserId::parse("@carla:other.example").unwrap())
}

#[tokio::test]
async fn hers_first_then_the_space_s_and_a_copy_with_its_account() {
    let seen = Seen::default();
    let url = serve(seen.clone()).await;
    let manifest = Manifest::from_toml(
        r#"
name = "ai"
account = "user_or_space"
[secrets]
api_key = "the provider's key"
[actions.answer]
requires = "view"
[actions.answer.input]
question = "string"
"#,
    )
    .unwrap();
    let mut reg = Registry::new();
    reg.add(Service {
        manifest,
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
    let http = Arc::new(HttpExecutor::new(
        reg.clone(),
        Arc::new(caps.clone()),
        Arc::new(graph.clone()),
        Some(sealer.clone()),
        None,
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
        .executor(ExecutorRef("ai".into()), http)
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
    let as_ = |actor: Actor, action: &str, input: Value| CallRequest {
        actor,
        action: action.into(),
        input,
    };
    let call = |action: &str, input: Value| as_(bob(), action, input);
    let mut nodes = Vec::new();
    for name in ["Dupont", "Martin"] {
        let Ok(CallOutcome::Done {
            node: Some(node), ..
        }) = pipeline
            .call(call("space.create", json!({"name": name, "kind": "n"})))
            .await
        else {
            panic!("create {name}");
        };
        nodes.push(node.to_string());
    }
    let (dupont, martin) = (nodes[0].clone(), nodes[1].clone());
    let last = || seen.0.lock().unwrap().last().cloned().unwrap();
    let ask = |node: &str| json!({"node": node, "question": "when?"});

    // The space's account and settings.
    let r = pipeline
        .call(call(
            "capability.enable",
            json!({"node": dupont, "capability": "ai", "settings": {"model": "space-model"},
                   "account": {"api_key": "space-key"}}),
        ))
        .await;
    assert!(matches!(r, Ok(CallOutcome::Done { .. })), "{r:?}");
    let r = pipeline.call(call("ai.answer", ask(&dupont))).await;
    assert!(matches!(r, Ok(CallOutcome::Done { .. })), "{r:?}");
    let v = last();
    assert_eq!(v["account_of"], "space");
    assert_eq!(v["account"]["api_key"], "space-key");
    assert_eq!(v["settings"]["model"], "space-model");

    // Hers: connected with her own settings (readable), never her key.
    let r = pipeline
        .call(call(
            "account.connect",
            json!({"capability": "ai", "account": {"api_key": "bob-key"}, "settings": {"model": "bob-model"}}),
        ))
        .await;
    let Ok(CallOutcome::Done { output, .. }) = r else {
        panic!("connect {r:?}");
    };
    assert_eq!(output["settings"]["model"], "bob-model");
    assert!(!output.to_string().contains("bob-key"));
    let mine: Vec<_> = caps
        .accounts()
        .into_iter()
        .filter(|a| matches!(a.scope, SecretScope::User(_)))
        .collect();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].settings, Some(json!({"model": "bob-model"})));
    pipeline
        .call(call("ai.answer", ask(&dupont)))
        .await
        .unwrap();
    let v = last();
    assert_eq!(v["account_of"], "user");
    assert_eq!(v["account"]["api_key"], "bob-key");
    assert_eq!(v["settings"], json!({"model": "bob-model"}));
    // Someone else still gets the space's.
    pipeline
        .call(as_(carla(), "ai.answer", ask(&dupont)))
        .await
        .unwrap();
    assert_eq!(last()["account"]["api_key"], "space-key");
    // An instance named in the call is the space's.
    pipeline
        .call(call(
            "ai.answer",
            json!({"node": dupont, "question": "x", "instance": "default"}),
        ))
        .await
        .unwrap();
    assert_eq!(last()["account_of"], "space");

    // Disconnected: the space's again; a second time, nothing to take away.
    let r = pipeline
        .call(call("account.disconnect", json!({"capability": "ai"})))
        .await;
    assert!(matches!(r, Ok(CallOutcome::Done { .. })), "{r:?}");
    assert!(
        pipeline
            .call(call("account.disconnect", json!({"capability": "ai"})))
            .await
            .is_err()
    );
    pipeline
        .call(call("ai.answer", ask(&dupont)))
        .await
        .unwrap();
    assert_eq!(last()["account"]["api_key"], "space-key");

    // Not on Martin yet (denied by the Gate); copied from Dupont: settings and key follow, the key
    // sealed again for Martin's row (other bytes), never in the output.
    assert!(
        pipeline
            .call(call("ai.answer", ask(&martin)))
            .await
            .is_err()
    );
    let r = pipeline
        .call(call(
            "capability.copy",
            json!({"node": dupont, "capability": "ai", "to": martin}),
        ))
        .await;
    let Ok(CallOutcome::Done { output, .. }) = r else {
        panic!("copy {r:?}");
    };
    assert_eq!(output["account_fields"], json!(["api_key"]));
    assert!(!output.to_string().contains("space-key"));
    pipeline
        .call(call("ai.answer", ask(&martin)))
        .await
        .unwrap();
    let v = last();
    assert_eq!(v["account"]["api_key"], "space-key");
    assert_eq!(v["settings"]["model"], "space-model");
    let spaces: Vec<_> = caps
        .accounts()
        .into_iter()
        .filter(|a| matches!(a.scope, SecretScope::Space(_)))
        .collect();
    assert_eq!(spaces.len(), 2);
    assert_ne!(spaces[0].sealed, spaces[1].sealed);
    // Copying onto the same space is refused.
    assert!(
        pipeline
            .call(call(
                "capability.copy",
                json!({"node": dupont, "capability": "ai", "to": dupont}),
            ))
            .await
            .is_err()
    );
}
