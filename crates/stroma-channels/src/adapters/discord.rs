// SPDX-License-Identifier: AGPL-3.0-or-later
//! Discord: one bot per configuration (its token sealed in the daemon's configuration, intents Message
//! Content and Server Members). Messages through the gateway (a websocket), posts through the REST API;
//! a webhook per channel posts under the author's name and avatar; slash commands; a channel per node in a
//! category per node of the first level (created on demand, private by default and opened to the linked
//! members, permission Manage Roles); Discord threads are replies (default); no history import.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as WsMessage;

use crate::adapter::{Adapter, AdapterError, AdapterResult, Events};
use crate::caps::{Caps, Commands, Host, Markdown};
use crate::commands::{Command, Lang};
use crate::model::{Created, ExtUser, Inbound, OAuthProof, Outgoing, PlaceSpec};

pub const API: &str = "https://discord.com/api/v10";
/// GUILDS | GUILD_MEMBERS | GUILD_MESSAGES | GUILD_MESSAGE_REACTIONS | DIRECT_MESSAGES | MESSAGE_CONTENT.
pub const INTENTS: u64 = 1 | 2 | 512 | 1024 | 4096 | 32768;
/// The bot's permissions asked at installation: view and manage channels, roles (overwrites of
/// private channels), webhooks, send, read history, reactions, threads (275683331153).
pub const PERMISSIONS: u64 = 275_683_331_153;
const VIEW_CHANNEL: u64 = 1024;
const SEND_MESSAGES: u64 = 2048;
const READ_HISTORY: u64 = 65536;
const MANAGE_WEBHOOKS: u64 = 536_870_912;
/// The name of the connector's own webhook in a channel (another webhook of the application is not its own).
const HOOK_NAME: &str = "Stroma";

/// Where the slash commands are declared (`slash_commands`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SlashScope {
    /// For every server of the bot at once (Discord's global commands).
    #[default]
    Global,
    /// In each server the bot is in, one by one (nothing global).
    Guilds,
    /// Not declared (the commands are still read as words).
    Off,
}

impl SlashScope {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "global" => Some(Self::Global),
            "guilds" => Some(Self::Guilds),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

/// The configuration of a Discord account.
#[derive(Clone)]
pub struct DiscordConfig {
    pub app_id: String,
    pub bot_token: String,
    /// For OAuth (an installation, an identity).
    pub client_secret: Option<String>,
    pub api: String,
    /// A server shared with other uses: every place this account makes, moves or archives stays in this
    /// category, and it hears nothing outside it (no other channel, no private message). `None`: a
    /// category per group, archives in "Archives", every channel heard.
    pub category: Option<String>,
    pub slash: SlashScope,
    /// Testing a server without a second person's account: a message of a webhook whose posting name
    /// starts with this prefix is a person's (the webhook's ID her ID, the rest of the name her name).
    /// Never in production: anyone who may manage webhooks there could speak as a person.
    pub test_person_prefix: Option<String>,
}

impl DiscordConfig {
    /// A configuration with the defaults (`api`: Discord's API).
    pub fn new(app_id: &str, bot_token: &str) -> Self {
        Self {
            app_id: app_id.to_owned(),
            bot_token: bot_token.to_owned(),
            client_secret: None,
            api: API.to_owned(),
            category: None,
            slash: SlashScope::Global,
            test_person_prefix: None,
        }
    }
}

impl std::fmt::Debug for DiscordConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscordConfig")
            .field("app_id", &self.app_id)
            .field("bot_token", &"***")
            .field("category", &self.category)
            .field("slash", &self.slash)
            .field("test_person_prefix", &self.test_person_prefix)
            .finish()
    }
}

#[derive(Debug)]
pub struct DiscordAdapter {
    label: String,
    cfg: DiscordConfig,
    http: reqwest::Client,
    /// The bot's own user ID (from READY).
    me: Mutex<Option<String>>,
    /// A webhook per channel (id, token), made on first use.
    hooks: Mutex<HashMap<String, (String, String)>>,
    /// Which messages were posted by a webhook (edits and deletions go through it too).
    by_hook: Mutex<HashMap<String, String>>,
    /// With `category`: each channel seen and its category, and the IDs of the categories of that name.
    seen: Mutex<HashMap<String, Option<String>>>,
    cats: Mutex<HashSet<String>>,
}

pub fn caps() -> Caps {
    Caps {
        impersonate: true,
        edit: true,
        edit_secs: 0,
        commands: Commands::Slash,
        create_place: true,
        host: Host::Required,
        place_acl: true,
        oauth_identity: true,
        history_import: false,
        join_approval: false,
        max_len: 2000,
        markdown: Markdown::Commonmark,
        rate: 5,
        coalesce_ms: 0,
        typing: true,
        read_receipts: false,
    }
}

fn user_of(u: &Value) -> ExtUser {
    let id = u
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let name = u
        .get("global_name")
        .and_then(Value::as_str)
        .or_else(|| u.get("username").and_then(Value::as_str))
        .unwrap_or_default()
        .to_owned();
    let avatar = u
        .get("avatar")
        .and_then(Value::as_str)
        .map(|h| format!("https://cdn.discordapp.com/avatars/{id}/{h}.png"));
    ExtUser { id, name, avatar }
}

/// The text of a Discord message for Matrix: `<@id>` mentions written as names.
fn text_of(d: &Value) -> String {
    let mut t = d
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    for m in d
        .get("mentions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let u = user_of(m);
        t = t
            .replace(&format!("<@{}>", u.id), &format!("@{}", u.name))
            .replace(&format!("<@!{}>", u.id), &format!("@{}", u.name));
    }
    t
}

/// The place of a message: its channel, `None` in a private conversation (no guild).
fn place_of(d: &Value) -> Option<String> {
    d.get("guild_id").and_then(Value::as_str)?;
    d.get("channel_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// A gateway dispatch turned into the common model (`me`: the bot's user ID).
pub fn inbound_of(kind: &str, d: &Value, me: &str) -> Vec<Inbound> {
    inbound_with(kind, d, me, None)
}

/// The same, with the test's webhook person (`DiscordConfig::test_person_prefix`).
pub fn inbound_with(kind: &str, d: &Value, me: &str, person_prefix: Option<&str>) -> Vec<Inbound> {
    match kind {
        "MESSAGE_CREATE" => {
            let mut author = d.get("author").cloned().unwrap_or(Value::Null);
            let test_person = person_prefix
                .filter(|p| !p.is_empty() && d.get("webhook_id").is_some())
                .and_then(|p| {
                    author
                        .get("username")
                        .and_then(Value::as_str)
                        .and_then(|n| n.strip_prefix(p))
                        .map(|n| n.trim().to_owned())
                })
                .filter(|n| !n.is_empty());
            if let Some(name) = test_person {
                author["username"] = json!(name);
                author["global_name"] = Value::Null;
                author["bot"] = json!(false);
            } else if d.get("webhook_id").is_some()
                || author.get("bot").and_then(Value::as_bool).unwrap_or(false)
                || author.get("id").and_then(Value::as_str) == Some(me)
            {
                return Vec::new();
            }
            let attachments = d
                .get("attachments")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|a| crate::model::Attachment {
                    url: a
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    name: a
                        .get("filename")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    mime: a
                        .get("content_type")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    size: a.get("size").and_then(Value::as_u64).unwrap_or(0),
                })
                .collect();
            vec![Inbound::Message {
                place: place_of(d),
                id: d
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                author: user_of(&author),
                text: text_of(d),
                mentions: d
                    .get("mentions")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_owned))
                    .collect(),
                reply_to: d
                    .pointer("/message_reference/message_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                attachments,
            }]
        }
        "MESSAGE_UPDATE" => {
            let Some(author) = d.get("author") else {
                return Vec::new();
            };
            if d.get("webhook_id").is_some()
                || author.get("bot").and_then(Value::as_bool).unwrap_or(false)
                || d.get("content").is_none()
            {
                return Vec::new();
            }
            vec![Inbound::Edit {
                place: place_of(d),
                id: d
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                author: user_of(author),
                text: text_of(d),
            }]
        }
        "MESSAGE_DELETE" => vec![Inbound::Delete {
            place: place_of(d),
            id: d
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            author: None,
        }],
        "MESSAGE_REACTION_ADD" => {
            let uid = d.get("user_id").and_then(Value::as_str).unwrap_or_default();
            if uid == me {
                return Vec::new();
            }
            let author = d.pointer("/member/user").map(user_of).unwrap_or(ExtUser {
                id: uid.to_owned(),
                ..ExtUser::default()
            });
            vec![Inbound::Reaction {
                place: place_of(d),
                id: d
                    .get("message_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                author,
                key: d
                    .pointer("/emoji/name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                remove: false,
            }]
        }
        "INTERACTION_CREATE" if d.get("type").and_then(Value::as_u64) == Some(2) => {
            let user = d
                .pointer("/member/user")
                .or_else(|| d.get("user"))
                .map(user_of)
                .unwrap_or_default();
            let args = d
                .pointer("/data/options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|o| {
                    o.get("value")
                        .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
                })
                .collect::<Vec<_>>()
                .join(" ");
            vec![Inbound::Command {
                place: place_of(d),
                author: user,
                name: d
                    .pointer("/data/name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                args,
                reply: Some(format!(
                    "{}:{}",
                    d.get("id").and_then(Value::as_str).unwrap_or_default(),
                    d.get("token").and_then(Value::as_str).unwrap_or_default()
                )),
            }]
        }
        _ => Vec::new(),
    }
}

/// The overwrites that make a channel read-only (id, type, allow, deny), keeping who sees it: every one
/// but the bot's without "send", the server's everyone role (`guild`) denied it.
pub fn read_only(channel: &Value, me: &str, guild: &str) -> Vec<(String, u64, u64, u64)> {
    let num = |o: &Value, k: &str| {
        o.get(k)
            .and_then(|v| v.as_str().and_then(|s| s.parse().ok()).or(v.as_u64()))
            .unwrap_or(0u64)
    };
    let mut out = Vec::new();
    let mut everyone = false;
    for o in channel
        .get("permission_overwrites")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(id) = o.get("id").and_then(Value::as_str) else {
            continue;
        };
        if id == me {
            continue;
        }
        everyone |= id == guild;
        let kind = o.get("type").and_then(Value::as_u64).unwrap_or(1);
        out.push((
            id.to_owned(),
            kind,
            num(o, "allow") & !SEND_MESSAGES,
            num(o, "deny") | SEND_MESSAGES,
        ));
    }
    if !everyone {
        out.push((guild.to_owned(), 0, 0, SEND_MESSAGES));
    }
    out
}

/// The slash commands declared to Discord.
pub fn slash_commands() -> Value {
    Value::Array(
        Command::ALL
            .iter()
            .map(|c| {
                let mut v = json!({ "name": c.slash(), "type": 1, "description": c.summary(Lang::En),
                                    "description_localizations": { "fr": c.summary(Lang::Fr) } });
                if *c == Command::Org {
                    v["options"] = json!([{ "type": 3, "name": "name", "description": "The organisation", "required": false }]);
                }
                v
            })
            .collect(),
    )
}

/// What a webhook posts (the author's name and avatar; no mention pings: only the linked accounts named).
pub fn webhook_body(msg: &Outgoing) -> Value {
    let mut content = msg.text.clone();
    for m in &msg.mentions {
        content.push_str(&format!(" <@{m}>"));
    }
    let mut v =
        json!({ "content": content, "allowed_mentions": { "parse": [], "users": msg.mentions } });
    if let Some(u) = &msg.as_user {
        v["username"] = json!(u.name.chars().take(80).collect::<String>());
        if let Some(a) = &u.avatar {
            v["avatar_url"] = json!(a);
        }
    }
    if let Some(r) = &msg.reply_to {
        // A webhook cannot reply: the reply is a link-less quote of the message it answers.
        v["content"] = json!(format!("↪ {}", v["content"].as_str().unwrap_or_default()));
        let _ = r;
    }
    v
}

impl DiscordAdapter {
    pub fn new(label: &str, cfg: DiscordConfig) -> Result<Self, String> {
        crate::matrix::install_tls();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            label: label.to_owned(),
            cfg,
            http,
            me: Mutex::new(None),
            hooks: Mutex::new(HashMap::new()),
            by_hook: Mutex::new(HashMap::new()),
            seen: Mutex::new(HashMap::new()),
            cats: Mutex::new(HashSet::new()),
        })
    }

    /// A channel seen (in a server's list, made, changed): its category, and whether it is the category
    /// of `category`.
    fn learn(&self, c: &Value) {
        let Some(id) = c.get("id").and_then(Value::as_str) else {
            return;
        };
        if let Some(cat) = &self.cfg.category
            && c.get("type").and_then(Value::as_u64) == Some(4)
            && c.get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| n.eq_ignore_ascii_case(cat))
        {
            self.cats
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id.to_owned());
        }
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).insert(
            id.to_owned(),
            c.get("parent_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
        );
    }

    /// Whether a dispatch is heard: with `category`, only what happens in a channel of that category
    /// (nothing in private, nothing elsewhere in the server).
    fn heard(&self, kind: &str, d: &Value) -> bool {
        if self.cfg.category.is_none()
            || !matches!(
                kind,
                "MESSAGE_CREATE"
                    | "MESSAGE_UPDATE"
                    | "MESSAGE_DELETE"
                    | "MESSAGE_REACTION_ADD"
                    | "INTERACTION_CREATE"
            )
        {
            return true;
        }
        if d.get("guild_id").and_then(Value::as_str).is_none() {
            return false;
        }
        let Some(channel) = d.get("channel_id").and_then(Value::as_str) else {
            return false;
        };
        let parent = self
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(channel)
            .cloned()
            .flatten();
        parent.is_some_and(|p| {
            self.cats
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&p)
        })
    }

    async fn rest(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> AdapterResult<Value> {
        let url = format!("{}{}", self.cfg.api, path);
        for attempt in 1..=4 {
            let mut req = self
                .http
                .request(method.clone(), &url)
                .header("Authorization", format!("Bot {}", self.cfg.bot_token));
            if let Some(b) = body {
                req = req.json(b);
            }
            let res = req
                .send()
                .await
                .map_err(|e| AdapterError::Unavailable(e.to_string()))?;
            let status = res.status().as_u16();
            let v: Value = res.json().await.unwrap_or(Value::Null);
            if (200..300).contains(&status) {
                return Ok(v);
            }
            if status == 429 && attempt < 4 {
                let wait = v
                    .get("retry_after")
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0)
                    .clamp(0.1, 10.0);
                tokio::time::sleep(Duration::from_millis((wait * 1000.0) as u64)).await;
                continue;
            }
            return Err(AdapterError::Refused(format!(
                "{status} {}",
                v.get("message").and_then(Value::as_str).unwrap_or_default()
            )));
        }
        Err(AdapterError::Unavailable("rate limited".into()))
    }

    /// The private channel with a person (Discord gives the same one each time).
    async fn dm_channel(&self, user: &str) -> AdapterResult<String> {
        let dm = self
            .rest(
                reqwest::Method::POST,
                "/users/@me/channels",
                Some(&json!({ "recipient_id": user })),
            )
            .await?;
        dm.get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(AdapterError::Refused("no private channel".into()))
    }

    async fn hook(&self, channel: &str) -> AdapterResult<(String, String)> {
        if let Some(h) = self
            .hooks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(channel)
            .cloned()
        {
            return Ok(h);
        }
        let list = self
            .rest(
                reqwest::Method::GET,
                &format!("/channels/{channel}/webhooks"),
                None,
            )
            .await
            .unwrap_or(Value::Null);
        let mine = list.as_array().into_iter().flatten().find(|w| {
            w.get("application_id").and_then(Value::as_str) == Some(self.cfg.app_id.as_str())
                && w.get("name").and_then(Value::as_str) == Some(HOOK_NAME)
                && w.get("token").is_some()
        });
        let w = match mine {
            Some(w) => w.clone(),
            None => {
                self.rest(
                    reqwest::Method::POST,
                    &format!("/channels/{channel}/webhooks"),
                    Some(&json!({ "name": HOOK_NAME })),
                )
                .await?
            }
        };
        let h = (
            w.get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            w.get("token")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        );
        self.hooks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(channel.to_owned(), h.clone());
        Ok(h)
    }

    async fn guild_of(&self, channel: &str) -> AdapterResult<String> {
        let c = self
            .rest(reqwest::Method::GET, &format!("/channels/{channel}"), None)
            .await?;
        c.get("guild_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(AdapterError::Refused("not a channel of a server".into()))
    }

    /// The category named `name` in a server, made when missing.
    async fn category(&self, guild: &str, name: &str) -> AdapterResult<String> {
        let all = self
            .rest(
                reqwest::Method::GET,
                &format!("/guilds/{guild}/channels"),
                None,
            )
            .await?;
        if let Some(c) = all.as_array().into_iter().flatten().find(|c| {
            c.get("type").and_then(Value::as_u64) == Some(4)
                && c.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
        }) {
            return Ok(c
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned());
        }
        let c = self
            .rest(
                reqwest::Method::POST,
                &format!("/guilds/{guild}/channels"),
                Some(&json!({ "name": name, "type": 4 })),
            )
            .await?;
        Ok(c.get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned())
    }

    fn bot_user(&self) -> String {
        self.me
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(|| self.cfg.app_id.clone())
    }

    // ring has no post-quantum key exchange yet (as the rest of Stroma).
    #[allow(deprecated)]
    async fn gateway_once(&self, events: &Events) -> Result<(), String> {
        let g = self
            .rest(reqwest::Method::GET, "/gateway/bot", None)
            .await
            .map_err(|e| e.to_string())?;
        let base = g
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("wss://gateway.discord.gg");
        let url = format!("{base}/?v=10&encoding=json");
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?;
        let tls = rustls_platform_verifier::BuilderVerifierExt::with_platform_verifier(tls)
            .map_err(|e| e.to_string())?
            .with_no_client_auth();
        let (ws, _) = tokio_tungstenite::connect_async_tls_with_config(
            url,
            None,
            false,
            Some(tokio_tungstenite::Connector::Rustls(Arc::new(tls))),
        )
        .await
        .map_err(|e| e.to_string())?;
        let (mut tx, mut rx) = ws.split();
        let mut seq: Option<u64> = None;
        let mut beat = tokio::time::interval(Duration::from_secs(40));
        let mut identified = false;
        loop {
            tokio::select! {
                _ = beat.tick(), if identified => {
                    tx.send(WsMessage::text(json!({ "op": 1, "d": seq }).to_string())).await.map_err(|e| e.to_string())?;
                }
                msg = rx.next() => {
                    let Some(msg) = msg else { return Err("closed".into()) };
                    let msg = msg.map_err(|e| e.to_string())?;
                    let WsMessage::Text(t) = msg else {
                        if matches!(msg, WsMessage::Close(_)) { return Err("closed by Discord".into()); }
                        continue;
                    };
                    let v: Value = serde_json::from_str(t.as_str()).unwrap_or(Value::Null);
                    if let Some(s) = v.get("s").and_then(Value::as_u64) { seq = Some(s); }
                    match v.get("op").and_then(Value::as_u64) {
                        Some(10) => {
                            let every = v.pointer("/d/heartbeat_interval").and_then(Value::as_u64).unwrap_or(41_250);
                            beat = tokio::time::interval(Duration::from_millis(every));
                            beat.tick().await;
                            let identify = json!({ "op": 2, "d": { "token": self.cfg.bot_token, "intents": INTENTS,
                                "properties": { "os": "linux", "browser": "stroma", "device": "stroma" } } });
                            tx.send(WsMessage::text(identify.to_string())).await.map_err(|e| e.to_string())?;
                            identified = true;
                        }
                        Some(1) => { tx.send(WsMessage::text(json!({ "op": 1, "d": seq }).to_string())).await.map_err(|e| e.to_string())?; }
                        Some(7) | Some(9) => return Err("Discord asked to reconnect".into()),
                        Some(0) => {
                            let kind = v.get("t").and_then(Value::as_str).unwrap_or_default();
                            let d = v.get("d").cloned().unwrap_or(Value::Null);
                            if kind == "READY" {
                                *self.me.lock().unwrap_or_else(|e| e.into_inner()) = d.pointer("/user/id").and_then(Value::as_str).map(str::to_owned);
                                let guilds: Vec<String> = d.get("guilds").and_then(Value::as_array).into_iter().flatten()
                                    .filter_map(|g| g.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
                                let paths: Vec<String> = match self.cfg.slash {
                                    SlashScope::Global => vec![format!("/applications/{}/commands", self.cfg.app_id)],
                                    SlashScope::Guilds => guilds.iter().map(|g| format!("/applications/{}/guilds/{g}/commands", self.cfg.app_id)).collect(),
                                    SlashScope::Off => Vec::new(),
                                };
                                for path in paths {
                                    if let Err(e) = self.rest(reqwest::Method::PUT, &path, Some(&slash_commands())).await {
                                        tracing::warn!(error = %e, "Discord: slash commands not declared");
                                    }
                                }
                                tracing::info!(servers = guilds.len(), intents = INTENTS, slash = ?self.cfg.slash, confined = self.cfg.category.is_some(), "Discord gateway ready");
                            }
                            match kind {
                                "GUILD_CREATE" => {
                                    for c in d.get("channels").and_then(Value::as_array).into_iter().flatten() { self.learn(c); }
                                }
                                "CHANNEL_CREATE" | "CHANNEL_UPDATE" => self.learn(&d),
                                "CHANNEL_DELETE" => {
                                    if let Some(id) = d.get("id").and_then(Value::as_str) {
                                        self.seen.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
                                    }
                                }
                                _ => {}
                            }
                            if self.heard(kind, &d) {
                                let me = self.bot_user();
                                for ev in inbound_with(kind, &d, &me, self.cfg.test_person_prefix.as_deref()) {
                                    if events.send(ev).await.is_err() { return Ok(()); }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

#[async_trait]
impl Adapter for DiscordAdapter {
    fn platform(&self) -> &str {
        "discord"
    }
    fn word(&self, what: &str, lang: crate::commands::Lang) -> Option<&'static str> {
        use crate::commands::Lang::*;
        match (what, lang) {
            ("identity", Fr) => Some("compte Discord"),
            ("identity", En) => Some("Discord account"),
            ("place", Fr) => Some("salon"),
            ("place", En) => Some("channel"),
            _ => None,
        }
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn caps(&self) -> Caps {
        caps()
    }

    async fn run(&self, events: Events) {
        let mut wait = 2;
        loop {
            match self.gateway_once(&events).await {
                Ok(()) => return,
                Err(e) => tracing::warn!(error = %e, "Discord gateway: reconnecting"),
            }
            tokio::time::sleep(Duration::from_secs(wait)).await;
            wait = (wait * 2).min(60);
        }
    }

    async fn send(&self, place: &str, msg: &Outgoing) -> AdapterResult<String> {
        if msg.as_user.is_some() {
            let (id, token) = self.hook(place).await?;
            let v = self
                .rest(
                    reqwest::Method::POST,
                    &format!("/webhooks/{id}/{token}?wait=true"),
                    Some(&webhook_body(msg)),
                )
                .await?;
            let mid = v
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            self.by_hook
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(mid.clone(), place.to_owned());
            return Ok(mid);
        }
        let mut body = json!({ "content": msg.text, "allowed_mentions": { "parse": [] } });
        if let Some(r) = &msg.reply_to {
            body["message_reference"] = json!({ "message_id": r, "fail_if_not_exists": false });
        }
        let v = self
            .rest(
                reqwest::Method::POST,
                &format!("/channels/{place}/messages"),
                Some(&body),
            )
            .await?;
        Ok(v.get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned())
    }

    async fn edit(&self, place: &str, id: &str, msg: &Outgoing) -> AdapterResult<()> {
        let hooked = self
            .by_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(id);
        if hooked || msg.as_user.is_some() {
            let (hid, token) = self.hook(place).await?;
            self.rest(
                reqwest::Method::PATCH,
                &format!("/webhooks/{hid}/{token}/messages/{id}"),
                Some(&json!({ "content": msg.text })),
            )
            .await?;
        } else {
            self.rest(
                reqwest::Method::PATCH,
                &format!("/channels/{place}/messages/{id}"),
                Some(&json!({ "content": msg.text })),
            )
            .await?;
        }
        Ok(())
    }

    async fn delete(&self, place: &str, id: &str) -> AdapterResult<()> {
        self.rest(
            reqwest::Method::DELETE,
            &format!("/channels/{place}/messages/{id}"),
            None,
        )
        .await
        .map(|_| ())
    }

    async fn react(&self, place: &str, id: &str, key: &str) -> AdapterResult<()> {
        let emoji = crate::matrix::enc(key);
        self.rest(
            reqwest::Method::PUT,
            &format!("/channels/{place}/messages/{id}/reactions/{emoji}/@me"),
            None,
        )
        .await
        .map(|_| ())
    }

    async fn typing(&self, place: Option<&str>, user: &str, on: bool) -> AdapterResult<()> {
        // Discord's typing lasts about ten seconds and stops with the next message: nothing to stop.
        if !on {
            return Ok(());
        }
        let channel = match place {
            Some(p) => p.to_owned(),
            None => self
                .rest(
                    reqwest::Method::POST,
                    "/users/@me/channels",
                    Some(&json!({ "recipient_id": user })),
                )
                .await?
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        };
        self.rest(
            reqwest::Method::POST,
            &format!("/channels/{channel}/typing"),
            None,
        )
        .await
        .map(|_| ())
    }

    fn direct_edits(&self) -> bool {
        true
    }

    async fn direct_reply(
        &self,
        user: &str,
        text: &str,
        reply_to: Option<&str>,
    ) -> AdapterResult<Option<String>> {
        let c = self.dm_channel(user).await?;
        let mut body = json!({ "content": text, "allowed_mentions": { "parse": [] } });
        if let Some(r) = reply_to {
            body["message_reference"] = json!({ "message_id": r, "fail_if_not_exists": false });
        }
        let v = self
            .rest(
                reqwest::Method::POST,
                &format!("/channels/{c}/messages"),
                Some(&body),
            )
            .await?;
        Ok(v.get("id").and_then(Value::as_str).map(str::to_owned))
    }

    async fn direct_edit(
        &self,
        user: &str,
        id: &str,
        text: &str,
        reply_to: Option<&str>,
    ) -> AdapterResult<()> {
        let _ = reply_to; // Discord keeps the reference of a message through its edits
        let c = self.dm_channel(user).await?;
        self.rest(
            reqwest::Method::PATCH,
            &format!("/channels/{c}/messages/{id}"),
            Some(&json!({ "content": text })),
        )
        .await
        .map(|_| ())
    }

    async fn direct(&self, user: &str, text: &str) -> AdapterResult<()> {
        let dm = self
            .rest(
                reqwest::Method::POST,
                "/users/@me/channels",
                Some(&json!({ "recipient_id": user })),
            )
            .await?;
        let c = dm
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        self.rest(
            reqwest::Method::POST,
            &format!("/channels/{c}/messages"),
            Some(&json!({ "content": text, "allowed_mentions": { "parse": [] } })),
        )
        .await
        .map(|_| ())
    }

    async fn answer(&self, reply: &str, text: &str) -> AdapterResult<()> {
        let (id, token) = reply
            .split_once(':')
            .ok_or(AdapterError::Refused("bad interaction".into()))?;
        self.rest(
            reqwest::Method::POST,
            &format!("/interactions/{id}/{token}/callback"),
            Some(&json!({ "type": 4, "data": { "content": text, "flags": 64 } })),
        )
        .await
        .map(|_| ())
    }

    async fn members(&self, place: &str) -> AdapterResult<Vec<ExtUser>> {
        let g = self.guild_of(place).await?;
        let list = self
            .rest(
                reqwest::Method::GET,
                &format!("/guilds/{g}/members?limit=1000"),
                None,
            )
            .await?;
        Ok(list
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m.get("user"))
            .filter(|u| !u.get("bot").and_then(Value::as_bool).unwrap_or(false))
            .map(user_of)
            .collect())
    }

    async fn is_admin(&self, _place: &str) -> AdapterResult<bool> {
        // Discord has no entries waiting for approval in a channel: nothing to filter.
        Ok(false)
    }

    async fn create_place(&self, spec: &PlaceSpec) -> AdapterResult<Created> {
        let guild = spec.host.clone().ok_or(AdapterError::Refused(
            "a Discord channel lives in a server".into(),
        ))?;
        let parent = match self.cfg.category.as_ref().or(spec.group.as_ref()) {
            Some(g) => Some(self.category(&guild, g).await?),
            None => None,
        };
        if let (Some(p), Some(_)) = (&parent, &self.cfg.category) {
            self.cats
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(p.clone());
        }
        let me = self.bot_user();
        let mut overwrites = vec![
            json!({ "id": me, "type": 1, "allow": (VIEW_CHANNEL | SEND_MESSAGES | READ_HISTORY | MANAGE_WEBHOOKS).to_string() }),
        ];
        if spec.private {
            overwrites.push(json!({ "id": guild, "type": 0, "deny": VIEW_CHANNEL.to_string() }));
        }
        let mut body = json!({ "name": spec.name.to_lowercase().replace(' ', "-"), "type": 0, "permission_overwrites": overwrites });
        if let Some(p) = parent {
            body["parent_id"] = json!(p);
        }
        if let Some(t) = &spec.topic {
            body["topic"] = json!(t.chars().take(1024).collect::<String>());
        }
        let c = self
            .rest(
                reqwest::Method::POST,
                &format!("/guilds/{guild}/channels"),
                Some(&body),
            )
            .await?;
        self.learn(&c);
        let id = c
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let invite = self.invite(&id).await.ok().flatten();
        Ok(Created {
            place: id,
            name: c
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            invite,
        })
    }

    async fn invite(&self, place: &str) -> AdapterResult<Option<String>> {
        // A week's invitation into the server, landing in the channel (who sees it: its overwrites).
        let i = self
            .rest(
                reqwest::Method::POST,
                &format!("/channels/{place}/invites"),
                Some(&json!({ "max_age": 604800, "unique": false })),
            )
            .await?;
        Ok(i.get("code")
            .and_then(Value::as_str)
            .map(|c| format!("https://discord.gg/{c}")))
    }

    async fn describe(&self, place: &str, text: &str) -> AdapterResult<()> {
        self.rest(
            reqwest::Method::PATCH,
            &format!("/channels/{place}"),
            Some(&json!({ "topic": text.chars().take(1024).collect::<String>() })),
        )
        .await
        .map(|_| ())
    }

    async fn set_acl(&self, place: &str, allowed: &[String]) -> AdapterResult<()> {
        let c = self
            .rest(reqwest::Method::GET, &format!("/channels/{place}"), None)
            .await?;
        let me = self.bot_user();
        let have: Vec<String> = c
            .get("permission_overwrites")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|o| o.get("type").and_then(Value::as_u64) == Some(1))
            .filter_map(|o| o.get("id").and_then(Value::as_str).map(str::to_owned))
            .filter(|id| id != &me)
            .collect();
        for id in have.iter().filter(|id| !allowed.contains(id)) {
            self.rest(
                reqwest::Method::DELETE,
                &format!("/channels/{place}/permissions/{id}"),
                None,
            )
            .await?;
        }
        for id in allowed.iter().filter(|id| !have.contains(id)) {
            self.rest(
                reqwest::Method::PUT,
                &format!("/channels/{place}/permissions/{id}"),
                Some(&json!({ "type": 1, "allow": (VIEW_CHANNEL | SEND_MESSAGES | READ_HISTORY).to_string() })),
            )
            .await?;
        }
        Ok(())
    }

    async fn move_place(&self, place: &str, host: &str, group: Option<&str>) -> AdapterResult<()> {
        if self.cfg.category.is_some() {
            // A shared server: its places stay in their category.
            return Ok(());
        }
        let parent = match group {
            Some(g) => Value::String(self.category(host, g).await?),
            None => Value::Null,
        };
        self.rest(
            reqwest::Method::PATCH,
            &format!("/channels/{place}"),
            Some(&json!({ "parent_id": parent })),
        )
        .await
        .map(|_| ())
    }

    async fn archive_place(&self, place: &str, host: Option<&str>) -> AdapterResult<()> {
        let guild = match host {
            Some(h) => h.to_owned(),
            None => self.guild_of(place).await?,
        };
        let target = self.cfg.category.as_deref().unwrap_or("Archives");
        let archives = self.category(&guild, target).await?;
        let c = self
            .rest(
                reqwest::Method::PATCH,
                &format!("/channels/{place}"),
                Some(&json!({ "parent_id": archives })),
            )
            .await?;
        // Read-only, the same people seeing it: every overwrite but the bot's loses "send" (a member's
        // own overwrite would beat the server's role), and the server's everyone role is denied it.
        for (id, kind, allow, deny) in read_only(&c, &self.bot_user(), &guild) {
            self.rest(
                reqwest::Method::PUT,
                &format!("/channels/{place}/permissions/{id}"),
                Some(
                    &json!({ "type": kind, "allow": allow.to_string(), "deny": deny.to_string() }),
                ),
            )
            .await?;
        }
        Ok(())
    }

    async fn rename_place(&self, place: &str, name: &str) -> AdapterResult<()> {
        self.rest(
            reqwest::Method::PATCH,
            &format!("/channels/{place}"),
            Some(&json!({ "name": name.to_lowercase().replace(' ', "-") })),
        )
        .await
        .map(|_| ())
    }

    async fn leave(&self, place: &str) -> AdapterResult<()> {
        // A bot cannot leave one channel of a server: it stops serving it (its webhook removed).
        let hook = self
            .hooks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(place);
        if let Some((id, token)) = hook {
            let _ = self
                .rest(
                    reqwest::Method::DELETE,
                    &format!("/webhooks/{id}/{token}"),
                    None,
                )
                .await;
        }
        Ok(())
    }

    fn oauth_url(&self, state: &str, redirect: &str, install: bool) -> AdapterResult<String> {
        let mut u = reqwest::Url::parse("https://discord.com/oauth2/authorize")
            .map_err(|e| AdapterError::Refused(e.to_string()))?;
        {
            let mut q = u.query_pairs_mut();
            q.append_pair("client_id", &self.cfg.app_id)
                .append_pair("response_type", "code")
                .append_pair("redirect_uri", redirect)
                .append_pair("state", state)
                .append_pair("prompt", "consent");
            if install {
                q.append_pair("scope", "bot applications.commands identify")
                    .append_pair("permissions", &PERMISSIONS.to_string());
            } else {
                q.append_pair("scope", "identify");
            }
        }
        Ok(u.to_string())
    }

    async fn oauth_finish(
        &self,
        code: &str,
        redirect: &str,
        query: &HashMap<String, String>,
    ) -> AdapterResult<OAuthProof> {
        let secret = self
            .cfg
            .client_secret
            .clone()
            .ok_or(AdapterError::Unsupported(
                "sign-in with Discord (no client secret)",
            ))?;
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect),
            ("client_id", self.cfg.app_id.as_str()),
            ("client_secret", secret.as_str()),
        ];
        let res = self
            .http
            .post(format!("{}/oauth2/token", self.cfg.api))
            .form(&form)
            .send()
            .await
            .map_err(|e| AdapterError::Unavailable(e.to_string()))?;
        if !res.status().is_success() {
            return Err(AdapterError::Refused(format!(
                "Discord refused the code ({})",
                res.status()
            )));
        }
        let tok: Value = res
            .json()
            .await
            .map_err(|e| AdapterError::Refused(e.to_string()))?;
        let access = tok
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or(AdapterError::Refused("no token".into()))?;
        let me: Value = self
            .http
            .get(format!("{}/users/@me", self.cfg.api))
            .bearer_auth(access)
            .send()
            .await
            .map_err(|e| AdapterError::Unavailable(e.to_string()))?
            .json()
            .await
            .map_err(|e| AdapterError::Refused(e.to_string()))?;
        let host = tok
            .pointer("/guild/id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| query.get("guild_id").cloned());
        // The user's token is not kept.
        let _ = self
            .http
            .post(format!("{}/oauth2/token/revoke", self.cfg.api))
            .form(&[
                ("token", access),
                ("client_id", self.cfg.app_id.as_str()),
                ("client_secret", secret.as_str()),
            ])
            .send()
            .await;
        Ok(OAuthProof {
            user: user_of(&me),
            host,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_of_discord_read_in_the_common_model() {
        let d = json!({ "id": "m1", "channel_id": "c1", "guild_id": "g1", "content": "hi <@42> @agent",
            "author": { "id": "7", "username": "ann", "global_name": "Ann", "avatar": "abc" },
            "mentions": [{ "id": "42", "username": "bob" }], "message_reference": { "message_id": "m0" } });
        let ev = inbound_of("MESSAGE_CREATE", &d, "99");
        let Inbound::Message {
            place,
            author,
            text,
            mentions,
            reply_to,
            ..
        } = &ev[0]
        else {
            panic!()
        };
        assert_eq!(place.as_deref(), Some("c1"));
        assert_eq!((author.id.as_str(), author.name.as_str()), ("7", "Ann"));
        assert_eq!(
            author.avatar.as_deref(),
            Some("https://cdn.discordapp.com/avatars/7/abc.png")
        );
        assert_eq!(text, "hi @bob @agent");
        assert_eq!(mentions, &vec!["42".to_owned()]);
        assert_eq!(reply_to.as_deref(), Some("m0"));
        // A private message has no guild: no place.
        let dm = json!({ "id": "m2", "channel_id": "d1", "content": "lier", "author": { "id": "7", "username": "ann" } });
        assert!(matches!(
            &inbound_of("MESSAGE_CREATE", &dm, "99")[0],
            Inbound::Message { place: None, .. }
        ));
    }

    #[test]
    fn a_test_webhook_person_speaks_only_with_the_prefix() {
        let hook = |name: &str| {
            json!({ "id": "m", "channel_id": "c", "guild_id": "g", "content": "hi", "webhook_id": "77",
                                        "author": { "id": "77", "username": name, "bot": true } })
        };
        // Without the option, or without the prefix: a webhook is never a person (no loop).
        assert!(inbound_with("MESSAGE_CREATE", &hook("[test] Gina"), "99", None).is_empty());
        assert!(inbound_with("MESSAGE_CREATE", &hook("Alice"), "99", Some("[test]")).is_empty());
        let ev = inbound_with("MESSAGE_CREATE", &hook("[test] Gina"), "99", Some("[test]"));
        assert!(
            matches!(&ev[0], Inbound::Message { author, place: Some(p), .. } if author.id == "77" && author.name == "Gina" && p == "c")
        );
    }

    #[test]
    fn read_only_keeps_who_sees_and_takes_send_from_everyone_but_the_bot() {
        let c = json!({ "permission_overwrites": [
            { "id": "g", "type": 0, "allow": "0", "deny": VIEW_CHANNEL.to_string() },
            { "id": "bot", "type": 1, "allow": (VIEW_CHANNEL | SEND_MESSAGES).to_string(), "deny": "0" },
            { "id": "u1", "type": 1, "allow": (VIEW_CHANNEL | SEND_MESSAGES | READ_HISTORY).to_string(), "deny": "0" } ] });
        let ro = read_only(&c, "bot", "g");
        assert_eq!(ro.len(), 2);
        let g = ro.iter().find(|o| o.0 == "g").unwrap();
        assert_eq!(
            g.3,
            VIEW_CHANNEL | SEND_MESSAGES,
            "still hidden from everyone, and read-only"
        );
        let u = ro.iter().find(|o| o.0 == "u1").unwrap();
        assert_eq!((u.2, u.3), (VIEW_CHANNEL | READ_HISTORY, SEND_MESSAGES));
        // A public channel: the everyone role gets its denial.
        assert_eq!(
            read_only(&json!({}), "bot", "g"),
            vec![("g".to_owned(), 0, 0, SEND_MESSAGES)]
        );
    }

    #[test]
    fn a_confined_account_hears_only_its_category() {
        let mut cfg = DiscordConfig::new("1", "t");
        cfg.category = Some("stroma-test".into());
        let a = DiscordAdapter::new("Discord", cfg).unwrap();
        a.learn(&json!({ "id": "cat", "type": 4, "name": "Stroma-Test" }));
        a.learn(&json!({ "id": "in", "type": 0, "parent_id": "cat" }));
        a.learn(&json!({ "id": "admin", "type": 0, "parent_id": "other" }));
        let m = |c: &str, g: bool| {
            let mut v = json!({ "channel_id": c, "content": "x" });
            if g {
                v["guild_id"] = json!("G");
            }
            v
        };
        assert!(a.heard("MESSAGE_CREATE", &m("in", true)));
        assert!(!a.heard("MESSAGE_CREATE", &m("admin", true)));
        assert!(!a.heard("MESSAGE_CREATE", &m("unknown", true)));
        assert!(
            !a.heard("MESSAGE_CREATE", &m("dm", false)),
            "nothing in private"
        );
        assert!(!a.heard("INTERACTION_CREATE", &m("admin", true)));
        let free = DiscordAdapter::new("Discord", DiscordConfig::new("1", "t")).unwrap();
        assert!(free.heard("MESSAGE_CREATE", &m("admin", true)));
        assert_eq!(SlashScope::parse("guilds"), Some(SlashScope::Guilds));
        assert_eq!(SlashScope::parse("x"), None);
    }

    #[test]
    fn its_own_messages_and_webhooks_never_come_back() {
        let own = json!({ "id": "m", "channel_id": "c", "guild_id": "g", "content": "x", "author": { "id": "99" } });
        assert!(inbound_of("MESSAGE_CREATE", &own, "99").is_empty());
        let hook = json!({ "id": "m", "channel_id": "c", "guild_id": "g", "content": "x", "webhook_id": "w", "author": { "id": "5", "bot": true } });
        assert!(inbound_of("MESSAGE_CREATE", &hook, "99").is_empty());
        assert!(
            inbound_of(
                "MESSAGE_REACTION_ADD",
                &json!({ "user_id": "99", "message_id": "m", "emoji": { "name": "👍" } }),
                "99"
            )
            .is_empty()
        );
    }

    #[test]
    fn edits_deletions_reactions_and_commands() {
        let up = json!({ "id": "m", "channel_id": "c", "guild_id": "g", "content": "new", "author": { "id": "7" } });
        assert!(
            matches!(&inbound_of("MESSAGE_UPDATE", &up, "99")[0], Inbound::Edit { text, .. } if text == "new")
        );
        assert!(matches!(
            &inbound_of(
                "MESSAGE_DELETE",
                &json!({ "id": "m", "channel_id": "c", "guild_id": "g" }),
                "99"
            )[0],
            Inbound::Delete { .. }
        ));
        let r = json!({ "user_id": "7", "message_id": "m", "channel_id": "c", "guild_id": "g", "emoji": { "name": "👍" } });
        assert!(
            matches!(&inbound_of("MESSAGE_REACTION_ADD", &r, "99")[0], Inbound::Reaction { key, .. } if key == "👍")
        );
        let i = json!({ "type": 2, "id": "i1", "token": "t1", "channel_id": "c", "guild_id": "g", "member": { "user": { "id": "7" } },
            "data": { "name": "org", "options": [{ "name": "name", "value": "Acme" }] } });
        let Inbound::Command {
            name, args, reply, ..
        } = &inbound_of("INTERACTION_CREATE", &i, "99")[0]
        else {
            panic!()
        };
        assert_eq!(
            (name.as_str(), args.as_str(), reply.as_deref()),
            ("org", "Acme", Some("i1:t1"))
        );
    }

    #[test]
    fn a_webhook_posts_under_the_authors_name_without_pinging_anyone() {
        let m = Outgoing {
            text: "hello".into(),
            as_user: Some(ExtUser {
                id: "@a:x".into(),
                name: "Alice".into(),
                avatar: None,
            }),
            mentions: vec!["42".into()],
            ..Outgoing::default()
        };
        let b = webhook_body(&m);
        assert_eq!(b["username"], "Alice");
        assert_eq!(b["content"], "hello <@42>");
        assert_eq!(b["allowed_mentions"]["parse"], json!([]));
        assert_eq!(b["allowed_mentions"]["users"], json!(["42"]));
        let cmds = slash_commands();
        assert_eq!(cmds.as_array().unwrap().len(), Command::ALL.len());
        assert!(caps().impersonate && caps().place_acl && caps().host == Host::Required);
        assert_eq!(PERMISSIONS, 275_683_331_153);
        let a = DiscordAdapter::new("Discord", DiscordConfig::new("1", "secret_bot")).unwrap();
        assert!(!format!("{a:?}").contains("secret_bot"));
        let u = a.oauth_url("s", "https://stroma.example/cb", true).unwrap();
        assert!(u.contains("permissions=275683331153") && u.contains("applications.commands"));
    }
}
