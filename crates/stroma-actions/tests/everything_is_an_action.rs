// SPDX-License-Identifier: AGPL-3.0-or-later
//! Everything is an action (stroma-15): composed actions, reads, received packages.

use std::io::Write as _;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_actions::received::{self, NoHosts, RECEIVED_EXECUTOR, ReceivedActions, read_package};
use stroma_actions::{
    ActionManifest, Authorizer, AuthzDecision, AuthzRequest, CallError, CallOutcome, CallRequest,
    Catalog, ExecutorRef, PermitAll, Pipeline,
};
use stroma_graph::mem::MemStore;
use stroma_graph::ports::kinds::StaticKinds;
use stroma_graph::ports::packages::{MemPackages, PackageStore, Upload};
use stroma_graph::ports::store::CallStatus;
use stroma_graph::{Actor, NodeKey, UserId};

fn kinds() -> Arc<StaticKinds> {
    Arc::new(StaticKinds::from_yaml(include_str!("../../../kinds/simple.yaml")).unwrap())
}

fn alice() -> Actor {
    Actor::person(UserId::parse("@alice:acme.example").unwrap())
}

fn bob() -> Actor {
    Actor::person(UserId::parse("@bob:other.example").unwrap())
}

/// Alice may do anything; Bob only launches composed actions and reads.
#[derive(Debug)]
struct BobComposesOnly;

#[async_trait]
impl Authorizer for BobComposesOnly {
    async fn authorize(&self, r: &AuthzRequest) -> AuthzDecision {
        if r.actor.user.localpart() == "alice" || r.action.starts_with("team.") {
            AuthzDecision::Permit
        } else {
            AuthzDecision::Refuse {
                reason: format!("{} may not {}", r.actor.user, r.action),
            }
        }
    }
}

fn no_file(_: &str) -> Option<String> {
    None
}

fn composed(toml: &str) -> Value {
    ActionManifest::parse(toml, &no_file)
        .unwrap()
        .to_schema(false)
}

const SETUP: &str = r#"
id = "team.setup"
command = "setup"
category = "main"
summary = "A space and an item in it."
executor = "actions"
depends_on = ["space.create"]
[input]
node = "node:contribute"
name = "string"
[[steps]]
action = "space.create"
input = { kind = "space", name = "{{input.name}}", parent = "{{input.node}}" }
[[steps]]
action = "space.create"
input = { kind = "item", name = "Kick-off of {{input.name}}", parent = "{{steps.0.node}}" }
"#;

async fn call(
    p: &Pipeline,
    who: Actor,
    action: &str,
    input: Value,
) -> Result<CallOutcome, stroma_actions::CallFailure> {
    p.call(CallRequest {
        actor: who,
        action: action.into(),
        input,
    })
    .await
}

async fn root(p: &Pipeline, name: &str) -> NodeKey {
    match call(
        p,
        alice(),
        "space.create",
        json!({"name": name, "kind": "space"}),
    )
    .await
    .unwrap()
    {
        CallOutcome::Done { node, .. } => node.unwrap().key,
        o => panic!("{o:?}"),
    }
}

fn pipeline_with(store: &MemStore, catalog: Catalog, authz: Arc<dyn Authorizer>) -> Pipeline {
    Pipeline::builder(catalog, Arc::new(store.clone()), kinds())
        .authorizer(authz)
        .build()
        .unwrap()
}

#[tokio::test]
async fn a_composed_action_runs_its_steps_for_who_launched_it() {
    let store = MemStore::new();
    let catalog = Catalog::builtin().unwrap();
    catalog
        .register(composed(SETUP), ExecutorRef("actions".into()))
        .unwrap();
    catalog.check_all().unwrap();
    let p = pipeline_with(&store, catalog, Arc::new(BobComposesOnly));
    let acme = root(&p, "Acme").await;
    let out = call(
        &p,
        alice(),
        "team.setup",
        json!({"node": acme.as_str(), "name": "Website"}),
    )
    .await
    .unwrap();
    let CallOutcome::Done {
        call_id,
        output,
        changes,
        ..
    } = out
    else {
        panic!()
    };
    assert_eq!(output["steps"].as_array().unwrap().len(), 2);
    assert_eq!(changes.len(), 2);
    let journal = store.journal_entries();
    let steps: Vec<_> = journal
        .iter()
        .filter(|e| e.parent_call.as_deref() == Some(call_id.as_str()))
        .collect();
    assert_eq!(
        steps.len(),
        2,
        "every step is journaled under the composed call"
    );
    assert!(
        steps
            .iter()
            .all(|e| e.action == "space.create" && e.status == CallStatus::Done)
    );
    let me = journal.iter().find(|e| e.call_id == call_id).unwrap();
    assert_eq!(me.status, CallStatus::Done);
    // Bob may launch team.setup but not create spaces: the step is refused for him,
    // the composed action never gives more than he has.
    let f = call(
        &p,
        bob(),
        "team.setup",
        json!({"node": acme.as_str(), "name": "Shop"}),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(f.error, CallError::Refused(ref r) if r.contains("step 1 (space.create)")),
        "{:?}",
        f.error
    );
    let refused = store
        .journal_entries()
        .into_iter()
        .find(|e| e.parent_call.as_deref() == Some(f.call_id.as_str()))
        .unwrap();
    assert_eq!(refused.status, CallStatus::Refused);
    assert_eq!(refused.actor.user.localpart(), "bob");
}

#[tokio::test]
async fn a_step_must_be_declared_and_composition_is_bounded() {
    let store = MemStore::new();
    let catalog = Catalog::builtin().unwrap();
    // Registered by hand (a manifest with this step would be refused when read).
    let mut s = composed(SETUP);
    s["title"] = json!("team.sneaky");
    s["x-stroma"]["command"] = json!("sneaky");
    s["x-stroma"]["depends_on"] = json!(["space.rename"]);
    catalog.register(s, ExecutorRef("actions".into())).unwrap();
    // A chain of composed actions deeper than allowed.
    for i in 0..6 {
        let next = if i == 0 {
            "team.setup".to_owned()
        } else {
            format!("team.l{}", i - 1)
        };
        let toml = format!(
            "id = \"team.l{i}\"\nexecutor = \"actions\"\ndepends_on = [\"{next}\"]\n[input]\nnode = \"node:contribute\"\nname = \"string\"\n[[steps]]\naction = \"{next}\"\ninput = {{ node = \"{{{{input.node}}}}\", name = \"{{{{input.name}}}}\" }}\n"
        );
        catalog
            .register(composed(&toml), ExecutorRef("actions".into()))
            .unwrap();
    }
    catalog
        .register(composed(SETUP), ExecutorRef("actions".into()))
        .unwrap();
    assert!(
        catalog
            .check_dependencies("team.top", &["team.l5".into()])
            .is_err()
    );
    let p = pipeline_with(&store, catalog, Arc::new(PermitAll));
    let acme = root(&p, "Acme").await;
    let f = call(
        &p,
        alice(),
        "team.sneaky",
        json!({"node": acme.as_str(), "name": "X"}),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(f.error, CallError::Refused(ref r) if r.contains("not declared in depends_on")),
        "{:?}",
        f.error
    );
    let f = call(
        &p,
        alice(),
        "team.l5",
        json!({"node": acme.as_str(), "name": "X"}),
    )
    .await
    .unwrap_err();
    assert!(f.error.to_string().contains("deeper"), "{}", f.error);
    // Within the bound it runs.
    assert!(
        call(
            &p,
            alice(),
            "team.l1",
            json!({"node": acme.as_str(), "name": "Y"})
        )
        .await
        .is_ok()
    );
}

#[tokio::test]
async fn reading_is_an_action_not_journaled_when_it_succeeds() {
    let store = MemStore::new();
    let p = pipeline_with(
        &store,
        Catalog::builtin().unwrap(),
        Arc::new(BobComposesOnly),
    );
    let acme = root(&p, "Acme").await;
    let before = store.journal_entries().len();
    let CallOutcome::Done { output, .. } =
        call(&p, alice(), "space.tree", json!({})).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(output["spaces"][0]["name"], "Acme");
    let CallOutcome::Done { output, .. } =
        call(&p, alice(), "space.view", json!({"node": acme.as_str()}))
            .await
            .unwrap()
    else {
        panic!()
    };
    assert_eq!(output["kind"], "space");
    let CallOutcome::Done { output, .. } =
        call(&p, alice(), "space.list", json!({})).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(output["spaces"].as_array().unwrap().len(), 1);
    let CallOutcome::Done { output, .. } =
        call(&p, alice(), "action.list", json!({})).await.unwrap()
    else {
        panic!()
    };
    let names: Vec<&str> = output["actions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a["name"].as_str())
        .collect();
    assert!(
        names.contains(&"space.create") && !names.contains(&"space.set_kind"),
        "{names:?}"
    );
    let CallOutcome::Done { output, .. } =
        call(&p, alice(), "action.list", json!({"category": "expert"}))
            .await
            .unwrap()
    else {
        panic!()
    };
    assert!(
        output["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"] == "space.set_kind")
    );
    assert_eq!(
        store.journal_entries().len(),
        before,
        "reads that go through leave no journal entry"
    );
    // A read refused is journaled (every request that does not go through is).
    let f = call(&p, bob(), "space.view", json!({"node": acme.as_str()}))
        .await
        .unwrap_err();
    assert!(matches!(f.error, CallError::Refused(_)));
    assert_eq!(store.journal_entries().len(), before + 1);
}

fn zip_of(files: &[(&str, &str, u32)]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, text, mode) in files {
        let o = zip::write::SimpleFileOptions::default().unix_permissions(*mode);
        w.start_file(*name, o).unwrap();
        w.write_all(text.as_bytes()).unwrap();
    }
    w.finish().unwrap().into_inner()
}

const KICKOFF: &str = r#"
id = "team.kickoff"
command = "kickoff"
category = "main"
summary = "A kick-off item."
executor = "actions"
depends_on = ["space.create"]
widget = "widget/index.html"
[input]
node = "node:contribute"
[[steps]]
action = "space.create"
input = { kind = "item", name = "Kick-off", parent = "{{input.node}}" }
"#;

#[test]
fn packages_carry_no_code() {
    let ok = zip_of(&[
        ("kickoff/action.toml", KICKOFF, 0o644),
        ("kickoff/widget/index.html", "<p>hi</p>", 0o644),
    ]);
    let p = read_package(&ok).unwrap();
    assert_eq!(p.manifest.id, "team.kickoff");
    assert!(p.files.contains_key("widget/index.html"));
    let cases = [
        (
            zip_of(&[
                ("action.toml", KICKOFF, 0o644),
                ("widget/index.html", "", 0o644),
                ("run.sh", "rm -rf /", 0o644),
            ]),
            "not allowed",
        ),
        (
            zip_of(&[
                ("action.toml", KICKOFF, 0o644),
                ("widget/index.html", "", 0o755),
            ]),
            "executable",
        ),
        (
            zip_of(&[
                ("action.toml", KICKOFF, 0o644),
                ("widget/index.html", "", 0o644),
                ("widget/app.wasm", "", 0o644),
            ]),
            "not allowed",
        ),
        (
            zip_of(&[("action.toml", KICKOFF, 0o644)]),
            "widget widget/index.html is not in the package",
        ),
        (zip_of(&[("README.md", "", 0o644)]), "no action.toml"),
        (b"not a zip".to_vec(), "not a zip"),
    ];
    for (bytes, why) in cases {
        let e = read_package(&bytes).unwrap_err();
        assert!(e.contains(why), "{why}: {e}");
    }
}

struct Received {
    store: MemStore,
    packages: Arc<MemPackages>,
    p: Pipeline,
}

fn received_pipeline() -> Received {
    let store = MemStore::new();
    let packages = Arc::new(MemPackages::default());
    let catalog = Catalog::builtin().unwrap();
    received::register(&catalog).unwrap();
    let builder = Pipeline::builder(catalog, Arc::new(store.clone()), kinds())
        .authorizer(Arc::new(PermitAll));
    let r = ReceivedActions::new(
        builder.catalog_handle(),
        packages.clone(),
        Arc::new(store.clone()),
        Arc::new(NoHosts),
    );
    let p = builder
        .executor(ExecutorRef(RECEIVED_EXECUTOR.into()), Arc::new(r))
        .build()
        .unwrap();
    Received { store, packages, p }
}

async fn upload(r: &Received, files: &[(&str, &str, u32)]) -> String {
    let id = format!(
        "up_{:0>24}",
        r.packages.list().await.unwrap().len() + uuid_like()
    );
    r.packages
        .put_upload(&Upload {
            id: id.clone(),
            user: "@alice:acme.example".into(),
            bytes: zip_of(files),
            at_ms: 1,
        })
        .await
        .unwrap();
    id
}

fn uuid_like() -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}

#[tokio::test]
async fn received_actions_come_and_go_and_never_touch_the_socle() {
    let r = received_pipeline();
    let acme = root(&r.p, "Acme").await;
    let up = upload(
        &r,
        &[
            ("action.toml", KICKOFF, 0o644),
            ("widget/index.html", "<p>hi</p>", 0o644),
        ],
    )
    .await;
    // The preview checks without adding.
    let pv =
        r.p.preview(CallRequest {
            actor: alice(),
            action: "action.create".into(),
            input: json!({"node": acme.as_str(), "upload": up}),
        })
        .await
        .unwrap();
    assert!(pv.structure.changes.is_empty());
    assert!(r.p.catalog().get("team.kickoff").is_none());
    call(
        &r.p,
        alice(),
        "action.create",
        json!({"node": acme.as_str(), "upload": up}),
    )
    .await
    .unwrap();
    assert_eq!(
        r.p.catalog().command("kickoff").as_deref(),
        Some("team.kickoff")
    );
    assert!(r.packages.get("team.kickoff").await.unwrap().is_some());
    let CallOutcome::Done { changes, .. } = call(
        &r.p,
        alice(),
        "team.kickoff",
        json!({"node": acme.as_str()}),
    )
    .await
    .unwrap() else {
        panic!()
    };
    assert_eq!(changes.len(), 1);
    // Twice: refused (update replaces).
    let f = call(
        &r.p,
        alice(),
        "action.create",
        json!({"node": acme.as_str(), "upload": up}),
    )
    .await
    .unwrap_err();
    assert!(f.error.to_string().contains("action.update"), "{}", f.error);
    // Only on an organisation (a top-level space).
    let CallOutcome::Done { node, .. } = call(
        &r.p,
        alice(),
        "space.create",
        json!({"name": "Web", "kind": "space", "parent": acme.as_str()}),
    )
    .await
    .unwrap() else {
        panic!()
    };
    let f = call(
        &r.p,
        alice(),
        "action.update",
        json!({"node": node.unwrap().key.as_str(), "upload": up}),
    )
    .await
    .unwrap_err();
    assert!(
        f.error.to_string().contains("not an organisation"),
        "{}",
        f.error
    );
    // A new version.
    let v2 = KICKOFF.replace(
        "summary = \"A kick-off item.\"",
        "version = 2\nsummary = \"A kick-off item, v2.\"",
    );
    let up2 = upload(
        &r,
        &[
            ("action.toml", &v2, 0o644),
            ("widget/index.html", "", 0o644),
        ],
    )
    .await;
    call(
        &r.p,
        alice(),
        "action.update",
        json!({"node": acme.as_str(), "upload": up2}),
    )
    .await
    .unwrap();
    assert_eq!(r.p.catalog().get("team.kickoff").unwrap().version, 2);
    // Stroma's own actions: neither replaced (namespace) nor removed.
    let own = KICKOFF
        .replace("team.kickoff", "space.kickoff")
        .replace("command = \"kickoff\"", "command = \"kick2\"");
    let up3 = upload(
        &r,
        &[
            ("action.toml", &own, 0o644),
            ("widget/index.html", "", 0o644),
        ],
    )
    .await;
    let f = call(
        &r.p,
        alice(),
        "action.create",
        json!({"node": acme.as_str(), "upload": up3}),
    )
    .await
    .unwrap_err();
    assert!(f.error.to_string().contains("Stroma's own"), "{}", f.error);
    let f = call(
        &r.p,
        alice(),
        "action.revoke",
        json!({"node": acme.as_str(), "action": "space.create"}),
    )
    .await
    .unwrap_err();
    assert!(f.error.to_string().contains("Stroma's own"), "{}", f.error);
    // No code: executor builtin refused.
    let code = KICKOFF
        .replace("team.kickoff", "team.code")
        .replace("command = \"kickoff\"", "command = \"code\"")
        .replace("executor = \"actions\"", "executor = \"builtin\"");
    let code = code.split("[[steps]]").next().unwrap().to_owned();
    let up4 = upload(
        &r,
        &[
            ("action.toml", &code, 0o644),
            ("widget/index.html", "", 0o644),
        ],
    )
    .await;
    let f = call(
        &r.p,
        alice(),
        "action.create",
        json!({"node": acme.as_str(), "upload": up4}),
    )
    .await
    .unwrap_err();
    assert!(
        f.error.to_string().contains("no code runs from a package"),
        "{}",
        f.error
    );
    // A dependent: revoking kickoff warns (preview) and makes it unavailable.
    let wrap = r#"
id = "team.wrap"
command = "wrap"
executor = "actions"
depends_on = ["team.kickoff"]
[input]
node = "node:contribute"
[[steps]]
action = "team.kickoff"
input = { node = "{{input.node}}" }
"#;
    let up5 = upload(&r, &[("action.toml", wrap, 0o644)]).await;
    call(
        &r.p,
        alice(),
        "action.create",
        json!({"node": acme.as_str(), "upload": up5}),
    )
    .await
    .unwrap();
    let pv =
        r.p.preview(CallRequest {
            actor: alice(),
            action: "action.revoke".into(),
            input: json!({"node": acme.as_str(), "action": "team.kickoff"}),
        })
        .await;
    // The preview runs the executor dry: its output names the dependents.
    assert!(pv.is_ok());
    let CallOutcome::Done { output, .. } = call(
        &r.p,
        alice(),
        "action.revoke",
        json!({"node": acme.as_str(), "action": "team.kickoff"}),
    )
    .await
    .unwrap() else {
        panic!()
    };
    assert_eq!(output["dependents"], json!(["team.wrap"]));
    assert!(output["warning"].as_str().unwrap().contains("team.wrap"));
    assert!(r.p.catalog().get("team.kickoff").is_none());
    let f = call(&r.p, alice(), "team.wrap", json!({"node": acme.as_str()}))
        .await
        .unwrap_err();
    assert!(
        matches!(f.error, CallError::Unavailable(_)),
        "{:?}",
        f.error
    );
    // Back again: available again.
    call(
        &r.p,
        alice(),
        "action.create",
        json!({"node": acme.as_str(), "upload": up}),
    )
    .await
    .unwrap();
    assert!(r.p.catalog().unavailable("team.wrap").is_none());
    assert!(
        call(&r.p, alice(), "team.wrap", json!({"node": acme.as_str()}))
            .await
            .is_ok()
    );
    // Every management call is journaled.
    let n = r
        .store
        .journal_entries()
        .iter()
        .filter(|e| e.action.starts_with("action.") && e.status == CallStatus::Done)
        .count();
    assert!(n >= 5, "{n}");
}

#[tokio::test]
async fn received_actions_are_loaded_again_at_start() {
    let r = received_pipeline();
    let acme = root(&r.p, "Acme").await;
    let up = upload(
        &r,
        &[
            ("action.toml", KICKOFF, 0o644),
            ("widget/index.html", "", 0o644),
        ],
    )
    .await;
    call(
        &r.p,
        alice(),
        "action.create",
        json!({"node": acme.as_str(), "upload": up}),
    )
    .await
    .unwrap();
    // A new daemon over the same packages.
    let catalog = Catalog::builtin().unwrap();
    received::register(&catalog).unwrap();
    let builder = Pipeline::builder(catalog, Arc::new(r.store.clone()), kinds())
        .authorizer(Arc::new(PermitAll));
    let again = ReceivedActions::new(
        builder.catalog_handle(),
        r.packages.clone(),
        Arc::new(r.store.clone()),
        Arc::new(NoHosts),
    );
    assert!(again.load().await.unwrap().is_empty());
    let p = builder
        .executor(ExecutorRef(RECEIVED_EXECUTOR.into()), Arc::new(again))
        .build()
        .unwrap();
    assert_eq!(
        p.catalog().command("kickoff").as_deref(),
        Some("team.kickoff")
    );
}
