// SPDX-License-Identifier: AGPL-3.0-or-later
//! The trunk of channels with the fake adapter, over the graph in memory: links, identities, entries,
//! hosts and private places, commands; nothing assumes a local account.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_actions::{
    Access, AccessError, Audience, CallError, CallOutcome, CallRequest, Catalog, ExecutorRef,
    Explanation, PermitAll, Pipeline,
};
use stroma_channels::adapters::fake::FakeAdapter;
use stroma_channels::caps::{Caps, Host};
use stroma_channels::commands::Lang;
use stroma_channels::matrix::{Hs, hash};
use stroma_channels::model::{ExtUser, Inbound};
use stroma_channels::ports::NoQueries;
use stroma_channels::seal::{Sealer, Session};
use stroma_channels::store::Identity;
use stroma_channels::store::{ChannelStore, MemChannelStore, Pending, Token};
use stroma_channels::{
    Account, ChannelExecutor, Channels, ChannelsConfig, Unlinked, connector, presence,
};
use stroma_graph::mem::MemStore;
use stroma_graph::ports::kinds::StaticKinds;
use stroma_graph::ports::store::{CallStatus, JournalEntry};
use stroma_graph::{Actor, NodeKey, UserId};
use stroma_graph::{Hydration, RoomId, RoomOrigin};

const KINDS: &str = r#"
name: t
version: 1
kinds:
  organization: {label: Org, room: space, hydrate: never, root: true, children: [team, vault], encrypted: false}
  team: {label: Team, room: space, hydrate: never, children: [team], encrypted: false}
  vault: {label: Vault, room: room, hydrate: never, children: [], encrypted: true}
  home: {label: Home, room: space, hydrate: never, root: true, children: [chat], encrypted: false}
  chat: {label: Chat, room: space, hydrate: never, children: [], encrypted: false}
"#;

/// Who is in each node's room (the model's job, set by the test); `.1`: every node's own agent is present.
#[derive(Debug, Default)]
struct Rooms(
    Mutex<BTreeMap<NodeKey, BTreeSet<UserId>>>,
    std::sync::atomic::AtomicBool,
);

/// A person's own nodes of a kind, read from the graph in memory (one person per test).
#[derive(Debug, Clone)]
struct KindQueries(MemStore);

#[async_trait]
impl stroma_channels::ports::GraphQueries for KindQueries {
    async fn nodes_with_role(
        &self,
        _user: &UserId,
        _roles: &[String],
    ) -> Result<Vec<NodeKey>, stroma_graph::ports::store::StoreError> {
        Ok(Vec::new())
    }
    async fn owned_of_kind(
        &self,
        _user: &UserId,
        kind: &str,
    ) -> Result<Vec<NodeKey>, stroma_graph::ports::store::StoreError> {
        Ok(of_kind(&self.0, kind).await)
    }
    async fn visibility(
        &self,
        _node: &NodeKey,
    ) -> Result<Option<String>, stroma_graph::ports::store::StoreError> {
        Ok(None)
    }
}

/// Every live node of a kind in the graph.
async fn of_kind(g: &MemStore, kind: &str) -> Vec<NodeKey> {
    use stroma_graph::ports::store::GraphStore;
    let mut tx = g.begin().await.unwrap();
    let mut all = Vec::new();
    for r in tx.roots().await.unwrap() {
        all.push(r.key.clone());
        all.extend(tx.descendants(&r.key).await.unwrap());
    }
    let mut out = Vec::new();
    for k in all {
        if let Some(n) = tx.node(&k).await.unwrap()
            && n.kind.as_str() == kind
            && !n.archived
            && !out.contains(&k)
        {
            out.push(k);
        }
    }
    let _ = tx.rollback().await;
    out
}

#[async_trait]
impl Access for Rooms {
    async fn visible(
        &self,
        _user: &UserId,
        nodes: &[NodeKey],
    ) -> Result<BTreeSet<NodeKey>, AccessError> {
        Ok(nodes.iter().cloned().collect())
    }
    async fn audience(&self, node: &NodeKey) -> Result<Audience, AccessError> {
        Ok(Audience {
            members: self
                .0
                .lock()
                .unwrap()
                .get(node)
                .cloned()
                .unwrap_or_default(),
            ..Audience::default()
        })
    }
    async fn explain(
        &self,
        user: &UserId,
        _permission: &str,
        node: &NodeKey,
    ) -> Result<Explanation, AccessError> {
        let agent = format!("@glia-{}:agents.example", node.as_str());
        let allowed = self
            .0
            .lock()
            .unwrap()
            .get(node)
            .is_some_and(|m| m.contains(user))
            || (self.1.load(std::sync::atomic::Ordering::SeqCst) && user.as_str() == agent);
        Ok(Explanation {
            allowed,
            reason: String::new(),
            path: Vec::new(),
        })
    }
}

struct World {
    p: Arc<Pipeline>,
    ch: Arc<Channels>,
    store: MemChannelStore,
    fake: Arc<FakeAdapter>,
    rooms: Arc<Rooms>,
    graph: MemStore,
}

fn alice() -> UserId {
    UserId::parse("@alice:acme.example").unwrap()
}

/// A person of another homeserver: nothing assumes a local account.
fn bob() -> UserId {
    UserId::parse("@bob:other.example").unwrap()
}

fn world(caps: Caps) -> World {
    world_with(caps, "http://127.0.0.1:9", |_, _| {})
}

/// A world whose configuration and account the test changes, with a homeserver at `hs`.
fn world_with(caps: Caps, hs: &str, f: impl FnOnce(&mut ChannelsConfig, &mut Account)) -> World {
    world_gated(caps, hs, Arc::new(stroma_actions::OpenGate), f)
}

/// The same, with the write path's Gate.
fn world_gated(
    caps: Caps,
    hs: &str,
    gate: Arc<dyn stroma_actions::Gate>,
    f: impl FnOnce(&mut ChannelsConfig, &mut Account),
) -> World {
    let graph = MemStore::new();
    let kinds = Arc::new(StaticKinds::from_yaml(KINDS).unwrap());
    let store = MemChannelStore::default();
    let rooms = Arc::new(Rooms::default());
    let fake = Arc::new(FakeAdapter::new(
        "fake",
        "Fake",
        "https://stroma.acme.example",
        caps,
    ));
    let cfg = ChannelsConfig {
        public_url: "https://stroma.acme.example".into(),
        stroma: UserId::parse("@stroma:acme.example").unwrap(),
        guest_prefix: "stroma_".into(),
        server_name: "acme.example".into(),
        agent: None,
        node_agent: Some("@glia-{key}:agents.example".into()),
        agent_name: "agent".into(),
        agent_commands: vec![],
        prefix: "!".into(),
        language: Lang::En,
        private_kind: None,
        link_page: None,
        connect_page: None,
        done_page: None,
        unlinked: Unlinked::Guest,
        manager_roles: vec!["owner".into()],
        manage_permission: "manage".into(),
        guest_role: "guest".into(),
        link_private_only: false,
        app_name: "Acme".into(),
        language_account_data: None,
        language_key: "language".into(),
        private_space: None,
        texts: Default::default(),
        typing: true,
        typing_max_secs: 120,
        read_receipts: true,
        private_mirror: true,
        asks: Default::default(),
    };
    let mut cfg = cfg;
    let mut account = Account {
        id: "fake".into(),
        adapter: fake.clone(),
        fake: Some((fake.clone(), "tok".into())),
        hosts: vec!["OP-HOST".into()],
        contact: None,
        private_kind: None,
        words: Default::default(),
    };
    f(&mut cfg, &mut account);
    let _ = NoQueries;
    let ch = Arc::new(Channels::new(
        cfg,
        vec![account],
        Arc::new(store.clone()),
        Arc::new(graph.clone()),
        kinds.clone(),
        rooms.clone(),
        Arc::new(KindQueries(graph.clone())),
        // By default nobody listens there: writing into Matrix fails at once (not under test here).
        Hs::new(hs, "as").unwrap(),
        None,
        Arc::new(Sealer::from_hex(&"cd".repeat(32)).unwrap()),
    ));
    let catalog = Catalog::builtin().unwrap();
    stroma_channels::register(&catalog).unwrap();
    let p = Arc::new(
        Pipeline::builder(catalog, Arc::new(graph.clone()), kinds)
            .authorizer(Arc::new(PermitAll))
            .gate(gate)
            .executor(
                ExecutorRef(stroma_channels::EXECUTOR.into()),
                Arc::new(ChannelExecutor::new(ch.clone())),
            )
            .build()
            .unwrap(),
    );
    ch.set_pipeline(&p);
    World {
        p,
        ch,
        store,
        fake,
        rooms,
        graph,
    }
}

async fn call(w: &World, who: &UserId, action: &str, input: Value) -> Result<Value, CallError> {
    match w
        .p
        .call(CallRequest {
            actor: Actor::person(who.clone()),
            action: action.into(),
            input,
        })
        .await
    {
        Ok(CallOutcome::Done { output, node, .. }) => {
            Ok(json!({ "output": output, "node": node.map(|n| n.to_string()) }))
        }
        Ok(CallOutcome::Held { reason, .. }) => Ok(json!({ "held": reason })),
        Err(f) => Err(f.error),
    }
}

async fn node(w: &World, name: &str, kind: &str, parent: Option<&str>) -> (String, NodeKey) {
    let mut input = json!({ "name": name, "kind": kind });
    if let Some(p) = parent {
        input["parent"] = json!(p);
    }
    let v = call(w, &alice(), "space.create", input).await.unwrap();
    let id = v["node"].as_str().unwrap().to_owned();
    let key = NodeKey::parse(id.split('~').next_back().unwrap()).unwrap();
    (id, key)
}

async fn settle() {
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
}

#[tokio::test]
async fn a_place_links_once_and_never_to_an_encrypted_node() {
    let w = world(Caps::default());
    let (org, _) = node(&w, "Acme", "organization", None).await;
    let (team, team_key) = node(&w, "Design", "team", Some(&org)).await;
    let out = call(
        &w,
        &alice(),
        "channel.link",
        json!({ "node": team, "channel": "fake", "place": "p1", "place_name": "#design" }),
    )
    .await
    .unwrap();
    assert!(out["output"]["link"].as_str().unwrap().starts_with("chl_"));
    let link = w.store.live_link_at("fake", "p1").await.unwrap().unwrap();
    assert_eq!((link.node, link.created_by.clone()), (team_key, alice()));
    // Once only.
    assert!(matches!(
        call(
            &w,
            &alice(),
            "channel.link",
            json!({ "node": team, "channel": "fake", "place": "p1" })
        )
        .await,
        Err(CallError::InvalidInput(_))
    ));
    // Never a node of an encrypted kind.
    let (vault, _) = node(&w, "Vault", "vault", Some(&org)).await;
    let refused = call(
        &w,
        &alice(),
        "channel.link",
        json!({ "node": vault, "channel": "fake", "place": "p2" }),
    )
    .await;
    assert!(
        matches!(&refused, Err(CallError::InvalidInput(m)) if m.contains("encrypted")),
        "{refused:?}"
    );
    // An unknown channel.
    assert!(
        call(
            &w,
            &alice(),
            "channel.link",
            json!({ "node": team, "channel": "irc", "place": "p3" })
        )
        .await
        .is_err()
    );
    // Both sides told: the place hears it (Matrix is not reachable here).
    settle().await;
    assert!(w.fake.ops(0).iter().any(|o| o["op"] == "send"
        && o["place"] == "p1"
        && o["text"].as_str().unwrap().contains("Design")));
    assert!(w.fake.ops(0).iter().any(|o| o["op"] == "describe"));
    // Unlink: told, left, nothing linked any more.
    let since = w.fake.ops(0).len() as u64;
    call(&w, &alice(), "channel.unlink", json!({ "node": team }))
        .await
        .unwrap();
    settle().await;
    assert!(w.store.live_link_at("fake", "p1").await.unwrap().is_none());
    let ops = w.fake.ops(since);
    assert!(
        ops.iter().any(|o| o["op"] == "leave" && o["place"] == "p1"),
        "{ops:?}"
    );
}

async fn pending(w: &World, user: &UserId, ext: &str) -> String {
    let id = format!("clp_{}", "0".repeat(31) + &ext.len().to_string());
    let s = Session {
        access_token: "mat_x".into(),
        refresh_token: None,
        device_id: "DEV1".into(),
        expires_at_ms: 0,
    };
    let sealed = w.ch.sealer.seal(&s, &id).unwrap();
    w.store
        .pending_put(&Pending {
            id: id.clone(),
            platform: "fake".into(),
            external_id: ext.into(),
            name: "Bob".into(),
            user: user.clone(),
            device_id: "DEV1".into(),
            session: sealed,
            expires_at_ms: i64::MAX,
        })
        .await
        .unwrap();
    id
}

#[tokio::test]
async fn an_identity_binds_only_its_own_sign_in_and_unbinds() {
    let w = world(Caps::default());
    let pid = pending(&w, &bob(), "u-bob").await;
    // Someone else cannot use Bob's sign-in.
    assert!(
        call(
            &w,
            &alice(),
            "identity.bind",
            json!({ "channel": "fake", "external_id": "u-bob", "pending": pid })
        )
        .await
        .is_err()
    );
    let out = call(
        &w,
        &bob(),
        "identity.bind",
        json!({ "channel": "fake", "external_id": "u-bob", "pending": pid }),
    )
    .await
    .unwrap();
    assert_eq!(out["output"]["user"], "@bob:other.example");
    let (i, sealed) = w.store.identity("fake", "u-bob").await.unwrap().unwrap();
    assert_eq!((i.user.clone(), i.device_id.as_str()), (bob(), "DEV1"));
    // Sealed for its own row now.
    assert_eq!(
        w.ch.sealer.open(&sealed, &i.row()).unwrap().access_token,
        "mat_x"
    );
    assert!(w.store.pending(&pid).await.unwrap().is_none());
    // The journal never shows the session.
    assert!(!format!("{:?}", w.store.journal_entries()).contains("mat_x"));
    settle().await;
    assert!(
        w.fake
            .ops(0)
            .iter()
            .any(|o| o["op"] == "direct" && o["user"] == "u-bob")
    );
    // Unbind: only one's own.
    assert!(
        call(
            &w,
            &alice(),
            "identity.unbind",
            json!({ "channel": "fake" })
        )
        .await
        .is_err()
    );
    call(&w, &bob(), "identity.unbind", json!({ "channel": "fake" }))
        .await
        .unwrap();
    assert!(w.store.identity("fake", "u-bob").await.unwrap().is_none());
}

#[tokio::test]
async fn entries_member_request_or_guest_by_whoever_linked_the_place() {
    let w = world(Caps::default());
    let (org, _) = node(&w, "Acme", "organization", None).await;
    let (team, key) = node(&w, "Design", "team", Some(&org)).await;
    call(
        &w,
        &alice(),
        "channel.link",
        json!({ "node": team, "channel": "fake", "place": "p1" }),
    )
    .await
    .unwrap();
    let link = w.store.live_link_at("fake", "p1").await.unwrap().unwrap();
    let pid = pending(&w, &bob(), "u-bob").await;
    call(
        &w,
        &bob(),
        "identity.bind",
        json!({ "channel": "fake", "external_id": "u-bob", "pending": pid }),
    )
    .await
    .unwrap();
    let admit = |ext: &str| json!({ "link": link.id, "external_id": ext });
    // Bound, not a member: a request.
    assert_eq!(
        call(&w, &alice(), "channel.admit", admit("u-bob"))
            .await
            .unwrap()["output"]["decision"],
        "request"
    );
    // Bound and a member: herself.
    w.rooms
        .0
        .lock()
        .unwrap()
        .entry(key.clone())
        .or_default()
        .insert(bob());
    assert_eq!(
        call(&w, &alice(), "channel.admit", admit("u-bob"))
            .await
            .unwrap()["output"]["decision"],
        "member"
    );
    // Not bound: a guest of Stroma's namespace on the configured server.
    let g = call(&w, &alice(), "channel.admit", admit("U X/9"))
        .await
        .unwrap();
    assert_eq!(g["output"]["decision"], "guest");
    assert_eq!(g["output"]["user"], "@stroma_ch_fake_u_x_9:acme.example");
    assert!(
        w.ch.is_guest("@stroma_ch_fake_u_x_9:acme.example")
            && !w.ch.is_guest("@stroma_ch_fake_x:other.example")
    );
    // Only on the authority of who linked the place.
    assert!(
        call(&w, &bob(), "channel.admit", admit("u-x"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_place_made_in_the_host_is_private_and_follows_the_members() {
    let caps = Caps {
        create_place: true,
        host: Host::Required,
        place_acl: true,
        oauth_identity: true,
        ..Caps::default()
    };
    let w = world(caps);
    let (org, org_key) = node(&w, "Acme", "organization", None).await;
    let (team, _) = node(&w, "Design", "team", Some(&org)).await;
    let (sub, sub_key) = node(&w, "Logo", "team", Some(&team)).await;
    // No host attached: refused.
    assert!(
        call(
            &w,
            &alice(),
            "channel.create_place",
            json!({ "node": sub, "channel": "fake" })
        )
        .await
        .is_err()
    );
    // A host needs the installation's proof, for this person and this host.
    let forged = call(
        &w,
        &alice(),
        "channel.attach_host",
        json!({ "node": org, "channel": "fake", "host": "H1", "proof": "nope-nope" }),
    )
    .await;
    assert!(forged.is_err());
    // A host the operator installed the connector in (configuration): no proof (the right to manage is the
    // Authorizer's, permissive here; the bench's DISCORD-REAL R2 refuses Bob).
    assert!(
        call(
            &w,
            &alice(),
            "channel.attach_host",
            json!({ "node": org, "channel": "fake", "host": "H9" })
        )
        .await
        .is_err(),
        "another host still needs its proof"
    );
    call(
        &w,
        &alice(),
        "channel.attach_host",
        json!({ "node": org, "channel": "fake", "host": "OP-HOST" }),
    )
    .await
    .unwrap();
    call(
        &w,
        &alice(),
        "channel.detach_host",
        json!({ "node": org, "channel": "fake", "host": "OP-HOST" }),
    )
    .await
    .unwrap();
    let proof = "cht_proof_for_alice";
    w.store
        .token_put(
            &hash(proof),
            &Token {
                kind: "host".into(),
                channel: "fake".into(),
                data: json!({ "host": "H1", "user": alice().as_str() }),
                expires_at_ms: i64::MAX,
                used: false,
            },
        )
        .await
        .unwrap();
    assert!(
        call(
            &w,
            &bob(),
            "channel.attach_host",
            json!({ "node": org, "channel": "fake", "host": "H1", "proof": proof })
        )
        .await
        .is_err()
    );
    call(
        &w,
        &alice(),
        "channel.attach_host",
        json!({ "node": org, "channel": "fake", "host": "H1", "proof": proof }),
    )
    .await
    .unwrap();
    assert_eq!(w.store.hosts("fake").await.unwrap()[0].node, org_key);
    // Bob is linked and a member of Logo: he sees the place; Alice is not linked.
    let pid = pending(&w, &bob(), "u-bob").await;
    call(
        &w,
        &bob(),
        "identity.bind",
        json!({ "channel": "fake", "external_id": "u-bob", "pending": pid }),
    )
    .await
    .unwrap();
    w.rooms
        .0
        .lock()
        .unwrap()
        .entry(sub_key.clone())
        .or_default()
        .extend([alice(), bob()]);
    let made = call(
        &w,
        &alice(),
        "channel.create_place",
        json!({ "node": sub, "channel": "fake" }),
    )
    .await
    .unwrap();
    assert_eq!(made["output"]["private"], true);
    // In the host, in the group of the first level under the organisation.
    assert_eq!(
        (
            made["output"]["host"].as_str(),
            made["output"]["group"].as_str()
        ),
        (Some("H1"), Some("Design"))
    );
    settle().await;
    let place = made["output"]["place"].as_str().unwrap().to_owned();
    let acl = |w: &World| {
        w.fake
            .ops(0)
            .into_iter()
            .rev()
            .find(|o| o["op"] == "acl" && o["place"] == place.as_str())
    };
    assert_eq!(acl(&w).unwrap()["allowed"], json!(["u-bob"]));
    // Bob leaves the room (role revoked): the place closes to him.
    w.rooms
        .0
        .lock()
        .unwrap()
        .get_mut(&sub_key)
        .unwrap()
        .remove(&bob());
    let link = w.store.live_link_at("fake", &place).await.unwrap().unwrap();
    connector::sync_acl(&w.ch, &link).await;
    assert_eq!(acl(&w).unwrap()["allowed"], json!([]));
}

#[tokio::test]
async fn the_connector_copies_nothing_until_a_linked_member_connects() {
    let w = world(Caps::default());
    let anna = ExtUser {
        id: "u-anna".into(),
        name: "Anna".into(),
        avatar: None,
    };
    // A message in a place nobody linked: nothing at all.
    connector::inbound(
        &w.ch,
        "fake",
        Inbound::Message {
            place: Some("p9".into()),
            id: "m1".into(),
            author: anna.clone(),
            text: "hello".into(),
            mentions: vec![],
            reply_to: None,
            attachments: vec![],
        },
    )
    .await
    .unwrap();
    assert!(w.fake.ops(0).is_empty());
    // !connect by someone not linked: link first.
    connector::inbound(
        &w.ch,
        "fake",
        Inbound::Message {
            place: Some("p9".into()),
            id: "m2".into(),
            author: anna.clone(),
            text: "!relier".into(),
            mentions: vec![],
            reply_to: None,
            attachments: vec![],
        },
    )
    .await
    .unwrap();
    let ops = w.fake.ops(0);
    assert!(
        ops.iter()
            .any(|o| o["op"] == "send" && o["text"].as_str().unwrap().contains("Liez d'abord")),
        "{ops:?}"
    );
    // Linked: the choice comes privately, a one-time link.
    let pid = pending(&w, &bob(), "u-anna").await;
    call(
        &w,
        &bob(),
        "identity.bind",
        json!({ "channel": "fake", "external_id": "u-anna", "pending": pid }),
    )
    .await
    .unwrap();
    let since = w.fake.ops(0).len() as u64 + 1;
    connector::inbound(
        &w.ch,
        "fake",
        Inbound::Message {
            place: Some("p9".into()),
            id: "m3".into(),
            author: anna.clone(),
            text: "!connect".into(),
            mentions: vec![],
            reply_to: None,
            attachments: vec![],
        },
    )
    .await
    .unwrap();
    let ops = w.fake.ops(since);
    let dm = ops
        .iter()
        .find(|o| o["op"] == "direct")
        .expect("a private message");
    assert!(
        dm["text"]
            .as_str()
            .unwrap()
            .contains("https://stroma.acme.example/_stroma/channels/connect/cht_")
    );
    assert!(ops.iter().any(|o| o["op"] == "send" && o["place"] == "p9"));
    // `link` in private when already linked: said so, no new link.
    connector::inbound(
        &w.ch,
        "fake",
        Inbound::Message {
            place: None,
            id: "m4".into(),
            author: anna,
            text: "lier".into(),
            mentions: vec![],
            reply_to: None,
            attachments: vec![],
        },
    )
    .await
    .unwrap();
    assert!(
        w.fake.ops(0).last().unwrap()["text"]
            .as_str()
            .unwrap()
            .contains("déjà lié")
    );
}

#[tokio::test]
async fn the_agent_of_a_node_is_named_by_the_configuration() {
    let w = world(Caps::default());
    let k = NodeKey::parse("k3x9a2").unwrap();
    assert_eq!(
        w.ch.agent_of(&k).unwrap().as_str(),
        "@glia-k3x9a2:agents.example"
    );
    assert_eq!(
        w.ch.page("/_stroma/channels/link", None, "t"),
        "https://stroma.acme.example/_stroma/channels/link/t"
    );
    assert_eq!(
        w.ch.page(
            "/x",
            Some(&"https://app.example/link/{token}".to_owned()),
            "t"
        ),
        "https://app.example/link/t"
    );
}

fn msg(place: Option<&str>, id: &str, who: &ExtUser, text: &str) -> Inbound {
    Inbound::Message {
        place: place.map(str::to_owned),
        id: id.into(),
        author: who.clone(),
        text: text.into(),
        mentions: vec![],
        reply_to: None,
        attachments: vec![],
    }
}

fn texts(ops: &[Value], op: &str) -> Vec<String> {
    ops.iter()
        .filter(|o| o["op"] == op)
        .map(|o| o["text"].as_str().unwrap_or_default().to_owned())
        .collect()
}

#[tokio::test]
async fn linking_in_a_place_of_several_people_is_refused_with_a_word_in_private() {
    let w = world_with(Caps::default(), "http://127.0.0.1:9", |c, a| {
        c.link_private_only = true;
        c.language = Lang::Fr;
        a.words.insert("identity.fr".into(), "numéro Signal".into());
        a.words.insert("identity.en".into(), "Signal number".into());
    });
    let anna = ExtUser {
        id: "u-anna".into(),
        name: "Anna".into(),
        avatar: None,
    };
    // In a group: never a link, a word to write in private instead, in the command's language.
    for (i, (t, expect)) in [
        ("!lier", "ça te dit qu'on fasse ça en privé plutôt ? Envoie-moi `!lier` dans une conversation privée pour que je connecte ton numéro Signal à ton compte Acme."),
        ("!link", "shall we do this in private instead? Send me `!link` in a private conversation so I can connect your Signal number to your Acme account."),
        ("lier", "en privé plutôt"),
        ("Link", "in private instead"),
    ]
    .into_iter()
    .enumerate()
    {
        let since = w.fake.ops(0).len();
        connector::inbound(&w.ch, "fake", msg(Some("g1"), &format!("g{i}"), &anna, t))
            .await
            .unwrap();
        let ops = w.fake.ops(0)[since..].to_vec();
        let said = texts(&ops, "send");
        assert!(said.len() == 1 && said[0].contains(expect), "{t}: {ops:?}");
        assert!(ops.iter().all(|o| o["place"] == "g1" && o["op"] == "send"), "{t}: {ops:?}");
        assert!(!format!("{ops:?}").contains("cht_"), "{t}: no link in a group");
    }
    // A sentence that only holds the word is a message, not a command.
    let since = w.fake.ops(0).len();
    connector::inbound(
        &w.ch,
        "fake",
        msg(Some("g1"), "g9", &anna, "tu peux lier ça ?"),
    )
    .await
    .unwrap();
    assert!(texts(&w.fake.ops(0)[since..], "send").is_empty());
    // In private: the four ways, each a one-time link, in the command's language.
    for (i, (t, expect)) in [
        ("lier", "Ouvrez ce lien"),
        ("!lier", "Ouvrez ce lien"),
        ("link", "Open this link"),
        ("!link", "Open this link"),
    ]
    .into_iter()
    .enumerate()
    {
        let since = w.fake.ops(0).len();
        connector::inbound(&w.ch, "fake", msg(None, &format!("d{i}"), &anna, t))
            .await
            .unwrap();
        let dm = texts(&w.fake.ops(0)[since..], "direct");
        assert!(
            dm.len() == 1
                && dm[0].contains(expect)
                && dm[0].contains("/_stroma/channels/link/cht_"),
            "{t}: {dm:?}"
        );
    }
    // Not linked, writing something else in private: the language of her last command (English).
    let since = w.fake.ops(0).len();
    connector::inbound(&w.ch, "fake", msg(None, "d9", &anna, "hello"))
        .await
        .unwrap();
    let dm = texts(&w.fake.ops(0)[since..], "direct");
    assert!(
        dm.len() == 1 && dm[0].contains("Link your account first"),
        "{dm:?}"
    );
}

#[tokio::test]
async fn without_the_option_a_link_still_comes_in_private_from_a_place() {
    let w = world(Caps::default());
    let anna = ExtUser {
        id: "u-anna".into(),
        name: "Anna".into(),
        avatar: None,
    };
    connector::inbound(&w.ch, "fake", msg(Some("g1"), "m1", &anna, "!link"))
        .await
        .unwrap();
    let dm = texts(&w.fake.ops(0), "direct");
    assert!(dm.len() == 1 && dm[0].contains("cht_"), "{dm:?}");
}

/// The own spaces of the channel and their parents.
async fn own(w: &World) -> (usize, usize) {
    (
        of_kind(&w.graph, "home").await.len(),
        of_kind(&w.graph, "chat").await.len(),
    )
}

fn own_space_world(hs: &str) -> World {
    own_space_world_with(hs, Caps::default())
}

fn own_space_world_with(hs: &str, caps: Caps) -> World {
    world_with(caps, hs, |c, a| {
        c.language = Lang::Fr;
        c.app_name = "Acme".into();
        c.agent_name = "glia".into();
        c.private_space = Some(stroma_channels::PrivateSpace {
            parent_kind: Some("home".into()),
            parent_name: [
                ("fr".to_owned(), "Mon compte".to_owned()),
                ("en".to_owned(), "My account".to_owned()),
            ]
            .into_iter()
            .collect(),
            agent_role: "agent".into(),
            agent_permission: "contribute".into(),
            backfill: true,
        });
        a.private_kind = Some("chat".into());
        a.words.insert("identity.fr".into(), "numéro Signal".into());
        a.words.insert("place.fr".into(), "groupe".into());
    })
}

async fn bind(w: &World, ext: &str) {
    let pid = pending(w, &bob(), ext).await;
    call(
        w,
        &bob(),
        "identity.bind",
        json!({ "channel": "fake", "external_id": ext, "pending": pid }),
    )
    .await
    .unwrap();
    settle().await;
}

#[tokio::test]
async fn the_own_space_of_a_channel_is_made_once_at_the_linking_with_its_welcome() {
    let w = own_space_world("http://127.0.0.1:9");
    assert_eq!(own(&w).await, (0, 0));
    // The agent is absent: the welcome says where her messages go.
    bind(&w, "u-bob").await;
    assert_eq!(own(&w).await, (1, 1), "a parent and its space");
    let home = of_kind(&w.graph, "home").await.remove(0);
    let chat = of_kind(&w.graph, "chat").await.remove(0);
    assert_eq!(w.ch.node(&home).await.unwrap().name, "Mon compte");
    let n = w.ch.node(&chat).await.unwrap();
    assert_eq!(
        (n.name.as_str(), n.parents.clone()),
        ("Fake", vec![home.clone()])
    );
    let dm = texts(&w.fake.ops(0), "direct");
    let last = dm.last().unwrap();
    assert!(
        last.starts_with("C'est fait, ton numéro Signal est relié à ton compte Acme. Tes messages ici arrivent dans ton espace « Fake »."),
        "{last}"
    );
    assert!(
        last.contains(
            "Pour relier un groupe Fake à un espace, ajoute-moi au groupe et écris `!relier`."
        ),
        "{last}"
    );
    // Unlinked then linked again: the same space, never a second; the agent now present.
    call(&w, &bob(), "identity.unbind", json!({ "channel": "fake" }))
        .await
        .unwrap();
    w.rooms.1.store(true, std::sync::atomic::Ordering::SeqCst);
    bind(&w, "u-bob").await;
    assert_eq!(own(&w).await, (1, 1), "reused");
    let dm = texts(&w.fake.ops(0), "direct");
    let last = dm.last().unwrap();
    assert!(
        last.starts_with("C'est fait, ton numéro Signal est relié à ton compte Acme. Ici, tu parles directement avec Glia : pose-lui des questions"),
        "{last}"
    );
    // Her private conversation now goes to that space (its own kind for this account).
    assert_eq!(
        w.ch.private_kind_of(w.ch.account("fake").unwrap()),
        Some("chat")
    );
    assert!(w.ch.is_private_kind("chat") && !w.ch.is_private_kind("home"));
}

#[tokio::test]
async fn a_sentence_is_replaced_by_the_configuration() {
    let w = world_with(Caps::default(), "http://127.0.0.1:9", |c, _| {
        c.link_private_only = true;
        c.texts.insert(
            "private_only.en".into(),
            "Privately, please: {link}.".into(),
        );
    });
    let anna = ExtUser {
        id: "u-anna".into(),
        name: "Anna".into(),
        avatar: None,
    };
    connector::inbound(&w.ch, "fake", msg(Some("g1"), "m1", &anna, "!link"))
        .await
        .unwrap();
    assert_eq!(
        texts(&w.fake.ops(0), "send"),
        vec!["Privately, please: `!link`.".to_owned()]
    );
}

/// A homeserver that answers every request with `body` (the person's account data).
async fn homeserver(body: &'static str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let _ = s.read(&mut buf).await;
                let r = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(r.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn once_linked_the_connector_speaks_the_person_s_own_language() {
    let hs = homeserver(r#"{"language": "en", "event_id": "$e"}"#).await;
    let w = world_with(Caps::default(), &hs, |c, a| {
        c.language = Lang::Fr;
        c.language_account_data = Some("me.acme.preferences".into());
        c.private_space = Some(stroma_channels::PrivateSpace {
            parent_kind: None,
            parent_name: Default::default(),
            agent_role: "agent".into(),
            agent_permission: "contribute".into(),
            backfill: true,
        });
        a.private_kind = Some("home".into());
    });
    let anna = ExtUser {
        id: "u-anna".into(),
        name: "Anna".into(),
        avatar: None,
    };
    // Not linked: the language of the command.
    connector::inbound(&w.ch, "fake", msg(None, "m1", &anna, "lier"))
        .await
        .unwrap();
    assert!(texts(&w.fake.ops(0), "direct")[0].contains("Ouvrez ce lien"));
    // Linked: her own language (English), whatever the command's; the welcome too.
    bind(&w, "u-anna").await;
    let dm = texts(&w.fake.ops(0), "direct");
    assert!(
        dm.last()
            .unwrap()
            .starts_with("Done, your Fake account is linked"),
        "{dm:?}"
    );
    assert_eq!(own(&w).await.0, 1, "made at the top, its parent none");
    let since = w.fake.ops(0).len();
    connector::inbound(&w.ch, "fake", msg(None, "m2", &anna, "!lier"))
        .await
        .unwrap();
    let dm = texts(&w.fake.ops(0)[since..], "direct");
    assert!(dm.len() == 1 && dm[0].contains("already linked"), "{dm:?}");
}

fn presence_caps() -> Caps {
    Caps {
        typing: true,
        read_receipts: true,
        ..Caps::default()
    }
}

fn bob_outside() -> ExtUser {
    ExtUser {
        id: "u-bob".into(),
        name: "Bob".into(),
        avatar: None,
    }
}

/// Bob linked, his own space of the channel made (its agent present) and given a room; Matrix answers.
async fn presence_world() -> (World, NodeKey, String) {
    use stroma_graph::ports::store::GraphStore;
    let hs = homeserver(r#"{"event_id": "$e"}"#).await;
    let w = own_space_world_with(&hs, presence_caps());
    w.rooms.1.store(true, std::sync::atomic::Ordering::SeqCst);
    bind(&w, "u-bob").await;
    let chat = of_kind(&w.graph, "chat").await.remove(0);
    let room = "!chat:acme.example".to_owned();
    let mut tx = w.graph.begin().await.unwrap();
    let mut n = tx.node(&chat).await.unwrap().unwrap();
    n.hydration = Hydration::Ready {
        room_id: RoomId::parse(&room).unwrap(),
        origin: RoomOrigin::Created,
    };
    tx.update_node(&n).await.unwrap();
    tx.commit().await.unwrap();
    (w, chat, room)
}

fn room_message(room: &str, id: &str, sender: &str, content: Value) -> Value {
    json!({ "type": "m.room.message", "event_id": id, "sender": sender, "room_id": room, "content": content })
}

#[tokio::test]
async fn a_private_message_is_read_then_typing_lasts_until_the_agent_answers() {
    let (w, chat, room) = presence_world().await;
    let since = w.fake.ops(0).len();
    connector::inbound(&w.ch, "fake", msg(None, "m1", &bob_outside(), "bonjour"))
        .await
        .unwrap();
    settle().await;
    let ops = w.fake.ops(0)[since..].to_vec();
    assert!(
        ops.iter().any(|o| o["op"] == "read"
            && o["author"] == "u-bob"
            && o["id"] == "m1"
            && o["place"].is_null()),
        "{ops:?}"
    );
    assert!(
        ops.iter().any(|o| o["op"] == "typing"
            && o["user"] == "u-bob"
            && o["on"] == true
            && o["place"].is_null()),
        "{ops:?}"
    );
    assert!(presence::is_on(&w.ch, &room));
    // The agent answers in her space (and edits it while it works): back in private, then typing stops.
    let agent = format!("@glia-{}:agents.example", chat.as_str());
    connector::from_matrix(
        &w.ch,
        &room_message(
            &room,
            "$a1",
            &agent,
            json!({ "msgtype": "m.text", "body": "Salut Bob" }),
        ),
    )
    .await
    .unwrap();
    assert!(presence::is_on(&w.ch, &room), "on while the answer settles");
    tokio::time::sleep(std::time::Duration::from_secs(7)).await;
    let ops = w.fake.ops(0)[since..].to_vec();
    let answered = ops
        .iter()
        .position(|o| o["op"] == "direct" && o["text"].as_str().unwrap().contains("Salut Bob"))
        .expect("the answer in private");
    let off = ops
        .iter()
        .rposition(|o| o["op"] == "typing" && o["on"] == false)
        .expect("typing stopped");
    assert!(off > answered, "{ops:?}");
    assert!(!presence::is_on(&w.ch, &room));
}

/// An agent's message in her space, marked a passing state (`<EVENT_NS>.progress`) or not, as a new
/// message answering `reply_to` or as an edit of `of`.
fn agent_says(
    room: &str,
    id: &str,
    agent: &str,
    body: &str,
    progress: bool,
    of: Option<&str>,
) -> Value {
    let key = format!("{}.progress", stroma_graph::ns::EVENT_NS);
    let mut inner = json!({ "msgtype": "m.notice", "body": body });
    if progress {
        inner[&key] = json!(true);
    }
    let content = match of {
        None => {
            let mut c = inner.clone();
            c["m.relates_to"] = json!({ "m.in_reply_to": { "event_id": "$e" } });
            c
        }
        Some(of) => {
            json!({ "msgtype": "m.notice", "body": format!("* {body}"), "m.new_content": inner,
                            "m.relates_to": { "rel_type": "m.replace", "event_id": of } })
        }
    };
    room_message(room, id, agent, content)
}

/// With a service that edits private messages: the agent's answer is one message in answer to hers
/// (quoting it), edited while it works (its passing states grouped, never taking the last edit), its
/// end the last edit; once no edit is left, a new message in answer to hers.
#[tokio::test]
async fn an_answer_in_private_is_one_message_edited_in_answer_to_hers() {
    let (w, chat, room) = presence_world().await;
    w.fake.set_caps(Caps {
        edit: true,
        direct_edit: true,
        edit_max: 3,
        ..presence_caps()
    });
    connector::inbound(
        &w.ch,
        "fake",
        msg(None, "m1", &bob_outside(), "fais un site"),
    )
    .await
    .unwrap();
    settle().await;
    let since = w.fake.ops(0).len();
    let agent = format!("@glia-{}:agents.example", chat.as_str());
    let say = |id: &str, body: &str, progress: bool, of: Option<&str>| {
        agent_says(&room, id, &agent, body, progress, of)
    };
    connector::from_matrix(&w.ch, &say("$a1", "⏳ Je m'y mets…", true, None))
        .await
        .unwrap();
    settle().await;
    for ev in [
        say("$a2", "⏳ Je lis le site…", true, Some("$a1")),
        say("$a3", "⏳ J'écris le site…", true, Some("$a1")),
    ] {
        connector::from_matrix(&w.ch, &ev).await.unwrap();
    }
    settle().await;
    let ops = w.fake.ops(0)[since..].to_vec();
    let first: Vec<&Value> = ops.iter().filter(|o| o["op"] == "direct").collect();
    assert_eq!(first.len(), 1, "{ops:?}");
    assert_eq!(
        first[0]["text"], "⏳ Je m'y mets…",
        "no name before it: {ops:?}"
    );
    assert_eq!(first[0]["reply_to"], "m1");
    let id = first[0]["id"].as_str().unwrap().to_owned();
    // The two passing states within the gap: only the last goes, as an edit quoting her message.
    tokio::time::sleep(connector::EDIT_GAP + std::time::Duration::from_millis(500)).await;
    let edits = |since: usize| -> Vec<Value> {
        w.fake.ops(0)[since..]
            .iter()
            .filter(|o| o["op"] == "direct_edit")
            .cloned()
            .collect()
    };
    let e = edits(since);
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!(
        (
            e[0]["text"].as_str(),
            e[0]["id"].as_str(),
            e[0]["reply_to"].as_str()
        ),
        (Some("⏳ J'écris le site…"), Some(id.as_str()), Some("m1"))
    );
    assert!(
        presence::is_on(&w.ch, &room),
        "still writing while it works"
    );
    // One more passing state fits (one edit left after it); the next one would take the last: dropped.
    connector::from_matrix(&w.ch, &say("$a4", "⏳ Je publie…", true, Some("$a1")))
        .await
        .unwrap();
    tokio::time::sleep(connector::EDIT_GAP + std::time::Duration::from_millis(500)).await;
    connector::from_matrix(&w.ch, &say("$a5", "⏳ Je regarde…", true, Some("$a1")))
        .await
        .unwrap();
    tokio::time::sleep(connector::EDIT_GAP + std::time::Duration::from_millis(500)).await;
    let e = edits(since);
    assert_eq!(e.len(), 2, "{e:?}");
    assert_eq!(e[1]["text"], "⏳ Je publie…");
    // The end: the last edit.
    connector::from_matrix(
        &w.ch,
        &say(
            "$a6",
            "✅ C'est fait : https://x.example/s/site/",
            false,
            Some("$a1"),
        ),
    )
    .await
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    let e = edits(since);
    assert_eq!(e.len(), 3, "{e:?}");
    assert_eq!(e[2]["text"], "✅ C'est fait : https://x.example/s/site/");
    assert_eq!(e[2]["reply_to"], "m1");
    assert_eq!(
        texts(&w.fake.ops(0)[since..], "direct").len(),
        1,
        "one message"
    );
    assert!(!presence::is_on(&w.ch, &room), "writing stops at the end");
    // No edit left: a change after the end goes as one new message in answer to hers, once quiet.
    connector::from_matrix(
        &w.ch,
        &say("$a7", "✅ C'est fait, avec un détail.", false, Some("$a1")),
    )
    .await
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(7)).await;
    let ops = w.fake.ops(0)[since..].to_vec();
    let directs: Vec<&Value> = ops.iter().filter(|o| o["op"] == "direct").collect();
    assert_eq!(directs.len(), 2, "{ops:?}");
    assert_eq!(
        (directs[1]["text"].as_str(), directs[1]["reply_to"].as_str()),
        (Some("✅ C'est fait, avec un détail."), Some("m1"))
    );
    assert_eq!(edits(since).len(), 3);
}

#[tokio::test]
async fn what_she_writes_in_her_space_from_the_app_comes_back_in_private_once() {
    let (w, chat, room) = presence_world().await;
    let since = w.fake.ops(0).len();
    let bob_id = bob();
    connector::from_matrix(
        &w.ch,
        &room_message(
            &room,
            "$b1",
            bob_id.as_str(),
            json!({ "msgtype": "m.text", "body": "depuis l'appli" }),
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        texts(&w.fake.ops(0)[since..], "direct"),
        vec!["Vous (appli) : depuis l'appli".to_owned()]
    );
    // What the connector wrote there from her private conversation: never back (no loop).
    let copied = stroma_channels::render::matrix_content(
        "bonjour",
        &[],
        None,
        stroma_channels::render::origin("fake", None, "m9", false),
    );
    connector::from_matrix(&w.ch, &room_message(&room, "$b2", bob_id.as_str(), copied))
        .await
        .unwrap();
    // An edit is not sent again; Stroma's own words neither.
    connector::from_matrix(
        &w.ch,
        &room_message(
            &room,
            "$b3",
            bob_id.as_str(),
            json!({ "msgtype": "m.text", "body": "* x", "m.new_content": { "msgtype": "m.text", "body": "x" },
                    "m.relates_to": { "rel_type": "m.replace", "event_id": "$b1" } }),
        ),
    )
    .await
    .unwrap();
    connector::from_matrix(
        &w.ch,
        &room_message(
            &room,
            "$b4",
            "@stroma:acme.example",
            json!({ "msgtype": "m.notice", "body": "notice" }),
        ),
    )
    .await
    .unwrap();
    settle().await;
    assert_eq!(texts(&w.fake.ops(0)[since..], "direct").len(), 1);
    let _ = chat;
}

#[tokio::test]
async fn without_the_option_nothing_written_in_the_app_goes_back() {
    use stroma_graph::ports::store::GraphStore;
    let hs = homeserver(r#"{"event_id": "$e"}"#).await;
    let w = world_with(presence_caps(), &hs, |c, a| {
        c.private_mirror = false;
        a.private_kind = Some("chat".into());
    });
    let (home, _) = node(&w, "Home", "home", None).await;
    let (_, chat) = node(&w, "Chat", "chat", Some(&home)).await;
    bind(&w, "u-bob").await;
    let mut tx = w.graph.begin().await.unwrap();
    let mut n = tx.node(&chat).await.unwrap().unwrap();
    n.hydration = Hydration::Ready {
        room_id: RoomId::parse("!c2:acme.example").unwrap(),
        origin: RoomOrigin::Created,
    };
    tx.update_node(&n).await.unwrap();
    tx.commit().await.unwrap();
    let since = w.fake.ops(0).len();
    connector::from_matrix(
        &w.ch,
        &room_message(
            "!c2:acme.example",
            "$x",
            bob().as_str(),
            json!({ "msgtype": "m.text", "body": "hello" }),
        ),
    )
    .await
    .unwrap();
    assert!(texts(&w.fake.ops(0)[since..], "direct").is_empty());
}

#[tokio::test]
async fn typing_is_bounded_and_only_where_the_service_and_the_configuration_have_it() {
    let w = world_with(presence_caps(), "http://127.0.0.1:9", |c, _| {
        c.typing_max_secs = 1;
    });
    let acc = w.ch.account("fake").unwrap().clone();
    presence::start(&w.ch, &acc, "!r:acme.example", Some("g1"), "u-anna");
    // A second message while it runs: the same one, never two.
    presence::start(&w.ch, &acc, "!r:acme.example", Some("g1"), "u-anna");
    presence::read(&w.ch, &acc, Some("g1"), "u-anna", "m1").await;
    tokio::time::sleep(std::time::Duration::from_millis(1600)).await;
    let ops = w.fake.ops(0);
    let typing: Vec<&Value> = ops.iter().filter(|o| o["op"] == "typing").collect();
    assert_eq!(typing.len(), 2, "on, then off at the bound: {ops:?}");
    assert!(typing[0]["on"] == true && typing[1]["on"] == false && typing[0]["place"] == "g1");
    assert!(ops.iter().any(|o| o["op"] == "read" && o["id"] == "m1"));
    assert!(!presence::is_on(&w.ch, "!r:acme.example"));
    // A service without them: nothing.
    let none = world(Caps::default());
    let acc = none.ch.account("fake").unwrap().clone();
    presence::start(&none.ch, &acc, "!r:acme.example", None, "u-anna");
    presence::read(&none.ch, &acc, None, "u-anna", "m1").await;
    settle().await;
    assert!(none.fake.ops(0).is_empty());
    assert!(!presence::is_on(&none.ch, "!r:acme.example"));
    // The configuration says no.
    let off = world_with(presence_caps(), "http://127.0.0.1:9", |c, _| {
        c.typing = false;
        c.read_receipts = false;
    });
    let acc = off.ch.account("fake").unwrap().clone();
    presence::start(&off.ch, &acc, "!r:acme.example", None, "u-anna");
    presence::read(&off.ch, &acc, None, "u-anna", "m1").await;
    settle().await;
    assert!(off.fake.ops(0).is_empty());
}

#[tokio::test]
async fn people_linked_before_get_their_own_space_once() {
    let w = own_space_world("http://127.0.0.1:9");
    // Linked before her own space of the channel existed: her identity only.
    let pid = pending(&w, &bob(), "u-bob").await;
    let p = w.store.pending(&pid).await.unwrap().unwrap();
    let i = Identity {
        platform: "fake".into(),
        external_id: "u-bob".into(),
        user: bob(),
        device_id: "DEV1".into(),
        name: "Bob".into(),
        call_id: "c0".into(),
        created_at_ms: 0,
    };
    let s = w.ch.sealer.open(&p.session, &p.id).unwrap();
    let sealed = w.ch.sealer.seal(&s, &i.row()).unwrap();
    w.store
        .bind(
            &i,
            &sealed,
            &pid,
            &JournalEntry {
                call_id: "c0".into(),
                action: "identity.bind".into(),
                actor: Actor::person(bob()),
                input: json!({}),
                status: CallStatus::Done,
                reason: None,
                output: None,
                at_ms: 0,
                parent_call: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(own(&w).await, (0, 0));
    assert_eq!(connector::backfill(&w.ch).await, 1);
    assert_eq!(
        own(&w).await,
        (1, 1),
        "her own node and its space of the channel"
    );
    let dm = texts(&w.fake.ops(0), "direct");
    let last = dm.last().unwrap();
    assert!(
        last.starts_with("Nouveau : ton espace « Fake » est prêt dans ton compte Acme."),
        "{last}"
    );
    // The connector starts again: never a second.
    assert_eq!(connector::backfill(&w.ch).await, 0);
    assert_eq!(own(&w).await, (1, 1));
    assert_eq!(texts(&w.fake.ops(0), "direct").len(), dm.len());
}

// ---------------------------------------------------------------- questions (oz-confirmations)

/// An agent's renaming waits for its person at the level server, its description at the level device.
#[derive(Debug)]
struct AsksGate;

#[async_trait]
impl stroma_actions::Gate for AsksGate {
    async fn check(&self, r: &stroma_actions::GateRequest) -> stroma_actions::GateDecision {
        use stroma_graph::ports::held::{Approver, Level};
        if !r.actor.is_agent() {
            return stroma_actions::GateDecision::Allow;
        }
        let level = match r.action.as_str() {
            "space.rename" => Level::Server,
            "space.describe" => Level::Device,
            _ => return stroma_actions::GateDecision::Allow,
        };
        stroma_actions::GateDecision::Hold(stroma_actions::Hold {
            reason: "waits for its person".into(),
            by: Approver::User(r.actor.user.clone()),
            node: None,
            expires_at_ms: 0,
            flow: "stroma/default/approval".into(),
            level,
        })
    }
}

fn asks_world(hs: &str) -> World {
    world_gated(Caps::default(), hs, Arc::new(AsksGate), |c, a| {
        c.language = Lang::Fr;
        c.app_name = "Acme".into();
        c.agent_name = "glia".into();
        c.asks.approvals_page = Some("https://app.acme.example/#/validate".into());
        a.private_kind = Some("chat".into());
    })
}

/// Bob's agent asks something for him (held for him).
async fn agent_asks(w: &World, action: &str, input: Value) -> String {
    let glia = UserId::parse("@glia:agents.example").unwrap();
    match w
        .p
        .call(CallRequest {
            actor: Actor::agent_for(bob(), glia),
            action: action.into(),
            input,
        })
        .await
    {
        Ok(CallOutcome::Held { call_id, .. }) => call_id,
        other => panic!("held for Bob, got {other:?}"),
    }
}

fn directs_since(w: &World, since: usize) -> Vec<Value> {
    w.fake.ops(0)[since..]
        .iter()
        .filter(|o| o["op"] == "direct")
        .cloned()
        .collect()
}

#[tokio::test]
async fn a_held_call_is_put_in_private_and_her_answer_decides_it_at_the_level_server_only() {
    use stroma_channels::asks;
    use stroma_graph::ports::held::HeldState;
    let hs = homeserver(r#"{"event_id": "$e"}"#).await;
    let w = asks_world(&hs);
    bind(&w, "u-bob").await;
    let (id, key) = node(&w, "Projet", "organization", None).await;
    // Level server: the question, then how to answer; asked once.
    let call = agent_asks(&w, "space.rename", json!({ "node": id, "name": "Nouveau" })).await;
    let since = w.fake.ops(0).len();
    assert_eq!(asks::tick(&w.ch, 0).await, 1);
    assert_eq!(asks::tick(&w.ch, 0).await, 0, "asked once");
    let d = directs_since(&w, since);
    assert_eq!(d.len(), 2, "{d:?}");
    assert_eq!(d[0]["user"], "u-bob");
    let q = d[0]["text"].as_str().unwrap();
    assert!(
        q.contains("attend ton accord") && q.contains("« Projet »") && q.contains("Nouveau"),
        "{q}"
    );
    assert!(
        d[1]["text"]
            .as_str()
            .unwrap()
            .contains("Réponds « oui » ou « non »")
    );
    // « oui »: decided for her, done; the name changed.
    let since = w.fake.ops(0).len();
    connector::inbound(&w.ch, "fake", msg(None, "m2", &bob_outside(), "Oui !"))
        .await
        .unwrap();
    let h = w.p.held_call(&call).await.unwrap().unwrap();
    assert_eq!(h.state, HeldState::Done, "{h:?}");
    assert_eq!(h.decided_by.unwrap().user, bob());
    let n = w.ch.node(&key).await.unwrap();
    assert_eq!(n.name, "Nouveau");
    let d = directs_since(&w, since);
    assert!(
        d.iter()
            .any(|o| o["text"].as_str().unwrap().starts_with("👍 C'est fait")),
        "{d:?}"
    );
    // 👎 in reaction to the question: refused, nothing done.
    let call = agent_asks(&w, "space.rename", json!({ "node": id, "name": "Autre" })).await;
    let since = w.fake.ops(0).len();
    asks::tick(&w.ch, 0).await;
    let qid = directs_since(&w, since)[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    connector::inbound(
        &w.ch,
        "fake",
        Inbound::Reaction {
            place: None,
            id: qid,
            author: bob_outside(),
            key: "👎🏻".into(),
            remove: false,
        },
    )
    .await
    .unwrap();
    let h = w.p.held_call(&call).await.unwrap().unwrap();
    assert_eq!(h.state, HeldState::Rejected);
    assert_eq!(w.ch.node(&key).await.unwrap().name, "Nouveau");
    // 👍 in reaction to the second message (how to answer): agreed.
    let call = agent_asks(
        &w,
        "space.rename",
        json!({ "node": id, "name": "Troisième" }),
    )
    .await;
    let since = w.fake.ops(0).len();
    asks::tick(&w.ch, 0).await;
    let rid = directs_since(&w, since)[1]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    connector::inbound(
        &w.ch,
        "fake",
        Inbound::Reaction {
            place: None,
            id: rid,
            author: bob_outside(),
            key: "👍".into(),
            remove: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        w.p.held_call(&call).await.unwrap().unwrap().state,
        HeldState::Done
    );
    // Level device: the link to the application; her answer here is refused with it, nothing decided.
    let call = agent_asks(
        &w,
        "space.describe",
        json!({ "node": id, "description": "Texte" }),
    )
    .await;
    let since = w.fake.ops(0).len();
    asks::tick(&w.ch, 0).await;
    let d = directs_since(&w, since);
    assert_eq!(d.len(), 1, "no « reply yes or no »: {d:?}");
    assert!(
        d[0]["text"]
            .as_str()
            .unwrap()
            .contains("depuis ton appareil : https://app.acme.example/#/validate")
    );
    let since = w.fake.ops(0).len();
    connector::inbound(&w.ch, "fake", msg(None, "m3", &bob_outside(), "oui"))
        .await
        .unwrap();
    assert_eq!(
        w.p.held_call(&call).await.unwrap().unwrap().state,
        HeldState::Pending
    );
    let d = directs_since(&w, since);
    assert!(
        d.iter()
            .any(|o| o["text"].as_str().unwrap().contains("ne suffit pas")),
        "{d:?}"
    );
    // Someone else's 👍 decides nothing.
    let carla = ExtUser {
        id: "u-carla".into(),
        name: "Carla".into(),
        avatar: None,
    };
    let acc = w.ch.account("fake").unwrap().clone();
    assert!(!asks::answer(&w.ch, &acc, None, &carla, "oui", None).await);
}

#[tokio::test]
async fn the_server_level_needs_no_device_and_the_device_level_still_does() {
    use stroma_graph::ports::held::HeldState;
    let w = asks_world("http://127.0.0.1:9");
    let (id, _) = node(&w, "Projet", "organization", None).await;
    let server = agent_asks(&w, "space.rename", json!({ "node": id, "name": "N" })).await;
    let device = agent_asks(
        &w,
        "space.describe",
        json!({ "node": id, "description": "D" }),
    )
    .await;
    // Bob's session (the server's word) decides the first; never the second; never someone else.
    let r = call(
        &w,
        &bob(),
        "approval.decide",
        json!({ "call": device, "decision": "approve" }),
    )
    .await;
    assert!(r.is_err(), "{r:?}");
    let r = call(
        &w,
        &alice(),
        "approval.decide",
        json!({ "call": server, "decision": "approve" }),
    )
    .await;
    assert!(r.is_err(), "{r:?}");
    call(
        &w,
        &bob(),
        "approval.decide",
        json!({ "call": server, "decision": "approve" }),
    )
    .await
    .unwrap();
    assert_eq!(
        w.p.held_call(&server).await.unwrap().unwrap().state,
        HeldState::Done
    );
    assert_eq!(
        w.p.held_call(&device).await.unwrap().unwrap().state,
        HeldState::Pending
    );
}

#[tokio::test]
async fn a_message_with_three_buttons_becomes_answer_a_b_or_c_and_another_answer_goes_to_the_agent()
{
    use stroma_channels::asks;
    let (w, chat, room) = presence_world().await;
    connector::inbound(&w.ch, "fake", msg(None, "m1", &bob_outside(), "bonjour"))
        .await
        .unwrap();
    let agent = format!("@glia-{}:agents.example", chat.as_str());
    let poll = |id: &str| {
        json!({ "type": "org.matrix.msc3381.poll.start", "event_id": id, "sender": agent, "room_id": room,
                "content": { "org.matrix.msc3381.poll.start": {
                    "question": { "org.matrix.msc1767.text": "Quelle IA ?" },
                    "answers": [ { "id": "a", "org.matrix.msc1767.text": "Alpha" },
                                 { "id": "b", "org.matrix.msc1767.text": "Beta" },
                                 { "id": "c", "org.matrix.msc1767.text": "Gamma" } ] } } })
    };
    let since = w.fake.ops(0).len();
    connector::from_matrix(&w.ch, &poll("$p1")).await.unwrap();
    let d = directs_since(&w, since);
    assert!(
        d.iter()
            .any(|o| o["text"].as_str().unwrap().contains("Quelle IA ?")),
        "{d:?}"
    );
    assert!(
        d.iter()
            .any(|o| o["text"] == "Réponds « Alpha », « Beta » ou « Gamma »."),
        "{d:?}"
    );
    // « beta »: her poll response (written as her), then « noted ».
    let acc = w.ch.account("fake").unwrap().clone();
    let since = w.fake.ops(0).len();
    assert!(asks::answer(&w.ch, &acc, None, &bob_outside(), "beta", None).await);
    assert!(
        directs_since(&w, since)
            .iter()
            .any(|o| o["text"] == "C'est noté : Beta.")
    );
    // Another question, and an answer outside its choices: an ordinary message (for the agent).
    connector::from_matrix(&w.ch, &poll("$p2")).await.unwrap();
    assert!(!asks::answer(&w.ch, &acc, None, &bob_outside(), "plutôt demain", None).await);
    // In a place of several people too, anyone of the place answers.
    assert!(asks::answer(&w.ch, &acc, None, &bob_outside(), "1", None).await);
}
