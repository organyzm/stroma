// SPDX-License-Identifier: AGPL-3.0-or-later
//! Channels (stroma-20): a node linked to places of outside chat services, so that people there and
//! people in Matrix talk together and call the node's own agent.
//!
//! One **trunk** (this crate): links (`channel.link`, `channel.unlink`, `channel.create_place`, hosts),
//! identities (`identity.bind` / `unbind`: a person of the outside linked to her Matrix account, the
//! connector then writes **in her name** with a session she gave it, never through a puppet), the common
//! model of messages, the agent's call, the commands, entries (`channel.admit`). And one **adapter** per
//! service ([`adapters`]: Discord, Signal, a fake one for tests), each describing what it can do in its
//! sheet of capabilities ([`caps::Caps`]). The trunk never names a service; Stroma never names an agent
//! other than the node's own (`[agents] node_agent` or `[channels] agent`).
//!
//! The account of a channel (a bot, a number) is configuration (`[[channels.accounts]]`), never an
//! assumption of the code: several can live side by side.

pub mod adapter;
pub mod adapters;
pub mod asks;
pub mod caps;
pub mod commands;
pub mod connector;
pub mod executor;
pub mod matrix;
pub mod model;
pub mod ports;
pub mod presence;
pub mod render;
pub mod seal;
pub mod store;
pub mod web;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use serde_json::Value;
use stroma_actions::{Access, Catalog, CatalogError, ExecutorRef, Pipeline};
use stroma_graph::ports::kinds::KindSource;
use stroma_graph::ports::store::GraphStore;
use stroma_graph::{Node, NodeKey, NodeRef, UserId};

pub use adapter::{Adapter, AdapterError};
pub use caps::Caps;
pub use executor::ChannelExecutor;
pub use store::{ChannelStore, MemChannelStore, PgChannelStore, PgGraphQueries};

use crate::commands::Lang;
use crate::matrix::{Hs, Mas};
use crate::ports::GraphQueries;
use crate::seal::Sealer;

pub const CHANNEL_LINK: &str = "channel.link";
pub const CHANNEL_UNLINK: &str = "channel.unlink";
pub const CHANNEL_ADMIT: &str = "channel.admit";
pub const CHANNEL_CREATE_PLACE: &str = "channel.create_place";
pub const CHANNEL_ATTACH_HOST: &str = "channel.attach_host";
pub const CHANNEL_DETACH_HOST: &str = "channel.detach_host";
pub const IDENTITY_BIND: &str = "identity.bind";
pub const IDENTITY_UNBIND: &str = "identity.unbind";
/// Name of this executor.
pub const EXECUTOR: &str = "channels";

pub const ACTIONS: [&str; 8] = [
    CHANNEL_LINK,
    CHANNEL_UNLINK,
    CHANNEL_ADMIT,
    CHANNEL_CREATE_PLACE,
    CHANNEL_ATTACH_HOST,
    CHANNEL_DETACH_HOST,
    IDENTITY_BIND,
    IDENTITY_UNBIND,
];

/// One-time links live this long (a person's linking, the choice of a node).
pub const TOKEN_TTL_MS: i64 = 10 * 60_000;
/// A session from the sign-in waits this long for `identity.bind` (its confirmation from the device).
pub const PENDING_TTL_MS: i64 = 3_600_000;

/// Adds the actions of channels to a catalog.
pub fn register(catalog: &Catalog) -> Result<(), CatalogError> {
    for name in ACTIONS {
        catalog.register_socle(name, ExecutorRef(EXECUTOR.to_owned()))?;
    }
    Ok(())
}

/// A person who is not linked: a guest, or nobody (`[channels] unlinked`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unlinked {
    /// An account of Stroma's namespace in her name, role guest on the node (decision 4b).
    Guest,
    /// Her messages are not copied (and, where the connector administers the place, her entry refused).
    Refuse,
}

/// The configuration of channels (`[channels]`).
#[derive(Debug, Clone)]
pub struct ChannelsConfig {
    /// Stroma's public URL (pages of linking and choice).
    pub public_url: String,
    /// Stroma's own account (`@stroma`).
    pub stroma: UserId,
    /// The localpart prefix of Stroma's namespace (`stroma_`): guests are `@<guest_prefix><platform>_<id>`.
    pub guest_prefix: String,
    pub server_name: String,
    /// One agent for every node (`[channels] agent`), else the node's own (`[agents] node_agent`, `{key}`).
    pub agent: Option<String>,
    pub node_agent: Option<String>,
    /// The word that calls the agent after an `@`.
    pub agent_name: String,
    /// Commands that call the agent too (`/glia`).
    pub agent_commands: Vec<String>,
    /// Prefix of commands in a place.
    pub prefix: String,
    pub language: Lang,
    /// The kind of a person's own space, where her private conversation with a channel goes.
    pub private_kind: Option<String>,
    /// Pages of an application instead of Stroma's raw ones (`{token}`).
    pub link_page: Option<String>,
    pub connect_page: Option<String>,
    /// The application's page where a sign-in ends (the outcome in its query) instead of Stroma's own.
    pub done_page: Option<String>,
    pub unlinked: Unlinked,
    /// The roles whose holders may manage a node (candidates of the page of choice; the Authorizer decides).
    pub manager_roles: Vec<String>,
    /// The permission that lets one link a place to a node (the model's, `manage`).
    pub manage_permission: String,
    /// The role an unlinked person of a linked place gets (`guest`, decision 4b).
    pub guest_role: String,
    /// A command to link one's account is only answered in a private conversation: written in a place
    /// of several people, the person is asked to write in private and no link is sent.
    pub link_private_only: bool,
    /// The application's name in the connector's sentences (`{app}`: "your … account").
    pub app_name: String,
    /// The account data (Matrix) where an application keeps a person's language (`[channels]
    /// language_account_data`, its field `language_key`): once she is linked, the connector speaks it.
    pub language_account_data: Option<String>,
    pub language_key: String,
    /// The person's own space of a channel made at her linking (`[channels.private_space]`).
    pub private_space: Option<PrivateSpace>,
    /// Sentences of the connector replaced (`<name>.<language>`, the names of [`commands::Say::key`]).
    pub texts: BTreeMap<String, String>,
    /// "Writing…" in the outside service while the node's agent answers a message the connector took
    /// in (`[channels] typing`, where the service has it), for `typing_max_secs` at most.
    pub typing: bool,
    pub typing_max_secs: u64,
    /// A read receipt for each message the connector took in (`[channels] read_receipts`, where the
    /// service has them).
    pub read_receipts: bool,
    /// What a person writes from an application in her own space of a channel (an account's own
    /// `private_kind`) goes back to her private conversation with that channel, prefixed
    /// (`[channels] private_mirror`; sentence `from_app`), so that the conversation stays whole.
    pub private_mirror: bool,
    /// Questions in the outside service (oz-confirmations, `[channels] asks`): a call held for a
    /// linked person is put to her in her private conversation (answered "yes"/"no", 👍/👎, where its
    /// level allows it); a message with buttons (a poll, choices) becomes "answer A, B or C".
    pub asks: Ask,
}

/// `[channels]` settings of the questions (oz-confirmations).
#[derive(Debug, Clone)]
pub struct Ask {
    pub enabled: bool,
    /// The application's page where a person decides from her device (`[channels] approvals_page`):
    /// given for a call that needs it.
    pub approvals_page: Option<String>,
    /// How long a bare answer counts for the last question (a quote counts while it is open).
    pub window_ms: i64,
    /// Words for actions in the questions (`[channels.labels]` `"<action>.<fr|en>" = "…"`); else the
    /// action's label.
    pub labels: BTreeMap<String, String>,
    /// JSON pointers in a message's content that name a held call (an agent's message saying it waits
    /// for her): such a message is not repeated in her private conversation, the question is.
    pub held_pointers: Vec<String>,
}

impl Default for Ask {
    fn default() -> Self {
        Self {
            enabled: true,
            approvals_page: None,
            window_ms: 10 * 60 * 1000,
            labels: BTreeMap::new(),
            held_pointers: vec![format!(
                "/{}.approval.v1/call_id",
                stroma_graph::ns::EVENT_NS
            )],
        }
    }
}

/// `[channels.private_space]`: when a person links her account, her own space of that channel (its
/// `private_kind`) is made if she has none, named after the channel, by her (she owns it), under her own
/// node of `parent_kind` (made too, as a root, when she has none); the node's agent is let in as the
/// application lets it in elsewhere (role `agent_role`), when it is present in the parent.
#[derive(Debug, Clone)]
pub struct PrivateSpace {
    pub parent_kind: Option<String>,
    /// The parent's name by language (`fr`, `en`), when it is made.
    pub parent_name: BTreeMap<String, String>,
    pub agent_role: String,
    /// The permission that says the agent is present in a space.
    pub agent_permission: String,
    /// When the connector starts, people linked before their own space of a channel existed get it
    /// (made as at a linking, never a second one), and a word in private (`[channels.private_space]
    /// backfill`, default true).
    pub backfill: bool,
}

/// One account of a channel.
#[derive(Debug, Clone)]
pub struct Account {
    pub id: String,
    pub adapter: Arc<dyn Adapter>,
    /// The fake adapter's own handle (tests and the bench drive it), with the token of its routes.
    pub fake: Option<(Arc<adapters::fake::FakeAdapter>, String)>,
    /// Hosts where the operator installed the connector himself (`[[channels.accounts]] hosts`): one
    /// of them is attached to a space without an installation's proof (the right to manage still decides).
    pub hosts: Vec<String>,
    /// How people reach the account in private, said by the operator (`[[channels.accounts]] contact`);
    /// else the adapter's own ([`Adapter::contact`]).
    pub contact: Option<serde_json::Value>,
    /// The kind of a person's own space for this account (her private conversation goes there), else
    /// `[channels] private_kind`.
    pub private_kind: Option<String>,
    /// Words of the account's sentences (`identity.fr`, `place.en`…), else the adapter's.
    pub words: BTreeMap<String, String>,
}

/// The trunk: the accounts, the stores, the way into Matrix, and the write path (set once built).
#[derive(Debug)]
pub struct Channels {
    pub cfg: ChannelsConfig,
    pub accounts: BTreeMap<String, Account>,
    pub store: Arc<dyn ChannelStore>,
    pub graph: Arc<dyn GraphStore>,
    pub kinds: Arc<dyn KindSource>,
    pub access: Arc<dyn Access>,
    pub queries: Arc<dyn GraphQueries>,
    pub hs: Hs,
    pub mas: Option<Mas>,
    pub sealer: Arc<Sealer>,
    pipeline: OnceLock<Weak<Pipeline>>,
    /// Sign-ins in progress (MAS and the services' own), by state: kept in memory (a restart drops them).
    pub(crate) flows: Mutex<BTreeMap<String, web::Flow>>,
    /// Messages from Matrix waiting for their edits (services without edits).
    pub(crate) waiting: Mutex<BTreeMap<String, connector::Waiting>>,
    /// The agent's answers in a person's own space, waiting to go back to her in private.
    pub(crate) quiet: Mutex<BTreeMap<String, connector::Quiet>>,
    /// The agent's answers already sent in a private conversation, edited in place as they change.
    pub(crate) private_sent: Mutex<BTreeMap<String, connector::Sent>>,
    /// The outside message each of the agent's messages in a place answers (its edits keep the quote).
    pub(crate) replies: Mutex<BTreeMap<String, String>>,
    /// Who last wrote into a room from a private conversation (room: channel and outside account): her
    /// answers go back to that account (a person may have linked several of one service).
    pub(crate) private_last: Mutex<BTreeMap<String, (String, String)>>,
    /// Entries already declared (link, outside account): `channel.admit` once per person and place.
    pub(crate) admitted: Mutex<std::collections::HashSet<String>>,
    /// Events the connector wrote itself (never sent back outside), the most recent ones.
    pub(crate) own: Mutex<std::collections::VecDeque<String>>,
    /// The language of the last command of each outside account (platform, id): the connector answers
    /// in it until it knows the person's own.
    pub(crate) langs: Mutex<BTreeMap<(String, String), Lang>>,
    /// "Writing…" shown outside while the agent answers, by room.
    pub(crate) typing: Mutex<BTreeMap<String, presence::Typing>>,
    /// Numbers the tasks that keep "writing…" alive.
    pub(crate) typing_tasks: std::sync::atomic::AtomicU64,
}

impl Channels {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cfg: ChannelsConfig,
        accounts: Vec<Account>,
        store: Arc<dyn ChannelStore>,
        graph: Arc<dyn GraphStore>,
        kinds: Arc<dyn KindSource>,
        access: Arc<dyn Access>,
        queries: Arc<dyn GraphQueries>,
        hs: Hs,
        mas: Option<Mas>,
        sealer: Arc<Sealer>,
    ) -> Self {
        Self {
            cfg,
            accounts: accounts.into_iter().map(|a| (a.id.clone(), a)).collect(),
            store,
            graph,
            kinds,
            access,
            queries,
            hs,
            mas,
            sealer,
            pipeline: OnceLock::new(),
            flows: Mutex::new(BTreeMap::new()),
            waiting: Mutex::new(BTreeMap::new()),
            quiet: Mutex::new(BTreeMap::new()),
            private_sent: Mutex::new(BTreeMap::new()),
            replies: Mutex::new(BTreeMap::new()),
            private_last: Mutex::new(BTreeMap::new()),
            admitted: Mutex::new(std::collections::HashSet::new()),
            own: Mutex::new(std::collections::VecDeque::new()),
            langs: Mutex::new(BTreeMap::new()),
            typing: Mutex::new(BTreeMap::new()),
            typing_tasks: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// The kind of a person's own space for an account (`[[channels.accounts]] private_kind`, else
    /// `[channels] private_kind`).
    pub fn private_kind_of<'a>(&'a self, acc: &'a Account) -> Option<&'a str> {
        acc.private_kind
            .as_deref()
            .or(self.cfg.private_kind.as_deref())
    }

    /// Is this kind a person's own space for some account?
    pub fn is_private_kind(&self, kind: &str) -> bool {
        self.cfg.private_kind.as_deref() == Some(kind)
            || self
                .accounts
                .values()
                .any(|a| a.private_kind.as_deref() == Some(kind))
    }

    /// The write path, once built (the executor is part of it: set afterwards).
    pub fn set_pipeline(&self, p: &Arc<Pipeline>) {
        let _ = self.pipeline.set(Arc::downgrade(p));
    }

    pub fn pipeline(&self) -> Option<Arc<Pipeline>> {
        self.pipeline.get().and_then(Weak::upgrade)
    }

    pub fn account(&self, id: &str) -> Option<&Account> {
        self.accounts.get(id)
    }

    pub fn now_ms() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    pub async fn node(&self, key: &NodeKey) -> Option<Node> {
        let mut tx = self.graph.begin().await.ok()?;
        let n = tx.node(key).await.ok().flatten();
        let _ = tx.rollback().await;
        n
    }

    pub async fn resolve(&self, raw: &str) -> Option<NodeKey> {
        let r = NodeRef::parse(raw.trim()).ok()?;
        let mut tx = self.graph.begin().await.ok()?;
        let found = tx.resolve(&r).await.ok().flatten();
        let _ = tx.rollback().await;
        found.map(|r| r.key)
    }

    /// Ancestors of a node (not itself).
    pub async fn ancestors(&self, key: &NodeKey) -> Vec<NodeKey> {
        let Ok(mut tx) = self.graph.begin().await else {
            return Vec::new();
        };
        let a = tx.ancestors(key).await.unwrap_or_default();
        let _ = tx.rollback().await;
        a.into_iter().collect()
    }

    /// The node is archived, by itself or an ancestor.
    pub async fn archived(&self, key: &NodeKey) -> bool {
        let Ok(mut tx) = self.graph.begin().await else {
            return false;
        };
        let own = tx
            .node(key)
            .await
            .ok()
            .flatten()
            .is_some_and(|n| n.archived);
        let above = tx.has_archived_ancestor(key).await.unwrap_or(false);
        let _ = tx.rollback().await;
        own || above
    }

    /// Is the node's kind encrypted (no link: the connector would have to read its messages)?
    pub fn encrypted(&self, node: &Node) -> bool {
        self.kinds
            .kind_set()
            .get(&node.kind)
            .is_some_and(|k| k.encrypted())
    }

    /// The agent of a node: `[channels] agent`, else the node's own (`[agents] node_agent`).
    pub fn agent_of(&self, key: &NodeKey) -> Option<UserId> {
        if let Some(a) = &self.cfg.agent {
            return UserId::parse(a).ok();
        }
        let t = self.cfg.node_agent.as_ref()?;
        UserId::parse(&t.replace("{key}", key.as_str())).ok()
    }

    /// The guest account of an outside person (Stroma's namespace).
    pub fn guest_of(&self, platform: &str, external_id: &str) -> UserId {
        let clean: String = external_id
            .chars()
            .map(|c| c.to_ascii_lowercase())
            .map(|c| {
                if c.is_ascii_alphanumeric() || "._=-".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let local = format!(
            "{}ch_{}_{}",
            self.cfg.guest_prefix,
            platform.to_ascii_lowercase(),
            clean
        );
        UserId::parse(&format!("@{local}:{}", self.cfg.server_name))
            .unwrap_or_else(|_| self.cfg.stroma.clone())
    }

    /// Is this Matrix account one of the connector's guests?
    pub fn is_guest(&self, user: &str) -> bool {
        user.strip_prefix('@')
            .is_some_and(|l| l.starts_with(&format!("{}ch_", self.cfg.guest_prefix)))
            && user.ends_with(&format!(":{}", self.cfg.server_name))
    }

    /// A page of Stroma (or the application's).
    pub fn page(&self, own: &str, custom: Option<&String>, token: &str) -> String {
        match custom {
            Some(t) => t.replace("{token}", token),
            None => format!("{}{own}/{token}", self.cfg.public_url.trim_end_matches('/')),
        }
    }

    /// A one-time link: the token (only its hash is kept).
    pub async fn token(
        &self,
        kind: &str,
        channel: &str,
        data: Value,
        ttl_ms: i64,
    ) -> Result<String, String> {
        let t = matrix::random_token("cht_");
        self.store
            .token_put(
                &matrix::hash(&t),
                &store::Token {
                    kind: kind.to_owned(),
                    channel: channel.to_owned(),
                    data,
                    expires_at_ms: Self::now_ms() + ttl_ms,
                    used: false,
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        Ok(t)
    }
}

#[cfg(test)]
pub(crate) mod testing;
