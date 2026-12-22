// SPDX-License-Identifier: AGPL-3.0-or-later
//! Signal: through signal-cli running as a daemon with JSON-RPC over TCP (`signal-cli -a <number> daemon
//! --tcp`), in its own container. signal-cli is GPL-3.0: a separate process the daemon talks to over a
//! socket, never linked into it. One number per configuration. Groups v2 (a place is a group), invitation
//! links with an administrator's approval, mentions, edits (24 h), reactions, deletions; no history. A
//! person is known by her ACI (the account's UUID), never by her number.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};

use crate::adapter::{Adapter, AdapterError, AdapterResult, Events};
use crate::caps::{Caps, Commands, Host, Markdown};
use crate::model::{Attachment, Created, ExtUser, Inbound, Outgoing, PlaceSpec};

/// The configuration of a Signal account.
#[derive(Debug, Clone)]
pub struct SignalConfig {
    /// The account's number (signal-cli's `account`): configuration, never in the code.
    pub number: String,
    /// Where signal-cli's JSON-RPC listens (`host:port`).
    pub rpc: String,
}

pub fn caps() -> Caps {
    Caps {
        impersonate: false,
        edit: true,
        edit_secs: 24 * 3600,
        commands: Commands::Text,
        create_place: true,
        host: Host::None,
        place_acl: false,
        oauth_identity: false,
        history_import: false,
        join_approval: true,
        max_len: 2000,
        markdown: Markdown::Plain,
        rate: 1,
        coalesce_ms: 4000,
        typing: true,
        read_receipts: true,
    }
}

/// The members and the requesting members of a group, as last seen.
type Seen = (Vec<String>, Vec<String>);

type Waiters = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

#[derive(Debug)]
pub struct SignalAdapter {
    label: String,
    cfg: SignalConfig,
    next: AtomicU64,
    out: Mutex<Option<mpsc::Sender<String>>>,
    waiters: Waiters,
    /// The members and requesting members of each group, as last seen (entries are their differences).
    seen: Mutex<HashMap<String, Seen>>,
    /// Each edited message of the account: the timestamp of its original -> that of its latest revision. An
    /// edit targets the latest revision: Signal-iOS gives the visible revision the edit's own timestamp and
    /// keeps the original's on a copy of the past revision, so an edit naming the original applies there once
    /// only (Android finds the original either way, Desktop targets the latest too). In memory: after a
    /// restart, the original (the ID the connector knows).
    revisions: Mutex<HashMap<u64, u64>>,
}

/// How many edited messages the adapter remembers (Signal allows edits for 24 hours).
const REVISIONS_KEPT: usize = 1024;

/// The ID of a Signal message: its author and its timestamp (`self` for the account's own).
pub fn message_id(author: &str, ts: u64) -> String {
    format!("{author}:{ts}")
}

fn split_id(id: &str) -> Option<(&str, u64)> {
    let (a, t) = id.rsplit_once(':')?;
    Some((a, t.parse().ok()?))
}

fn user_of(env: &Value) -> ExtUser {
    ExtUser {
        id: env
            .get("sourceUuid")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        name: env
            .get("sourceName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        avatar: None,
    }
}

/// The text with its mentions written as names (Signal puts U+FFFC where a mention is).
fn text_with_mentions(dm: &Value) -> String {
    let text = dm
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut units: Vec<u16> = text.encode_utf16().collect();
    let mut ms: Vec<(usize, usize, String)> = dm
        .get("mentions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|m| {
            (
                m.get("start").and_then(Value::as_u64).unwrap_or(0) as usize,
                m.get("length").and_then(Value::as_u64).unwrap_or(1) as usize,
                format!(
                    "@{}",
                    m.get("name")
                        .and_then(Value::as_str)
                        .filter(|n| !n.is_empty())
                        .or_else(|| m.get("uuid").and_then(Value::as_str))
                        .unwrap_or("someone")
                ),
            )
        })
        .collect();
    ms.sort_by_key(|m| std::cmp::Reverse(m.0));
    for (start, len, name) in ms {
        if start + len <= units.len() {
            units.splice(start..start + len, name.encode_utf16());
        }
    }
    String::from_utf16_lossy(&units)
}

/// A notification `receive` of signal-cli turned into the common model.
pub fn inbound_of(params: &Value) -> Vec<Inbound> {
    let Some(env) = params.get("envelope") else {
        return Vec::new();
    };
    let author = user_of(env);
    if author.id.is_empty() {
        return Vec::new();
    }
    if let Some(edit) = env.get("editMessage") {
        let dm = edit.get("dataMessage").cloned().unwrap_or(Value::Null);
        let target = edit
            .get("targetSentTimestamp")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        return vec![Inbound::Edit {
            place: dm
                .pointer("/groupInfo/groupId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            id: message_id(&author.id, target),
            author,
            text: text_with_mentions(&dm),
        }];
    }
    let Some(dm) = env.get("dataMessage") else {
        return Vec::new();
    };
    let place = dm
        .pointer("/groupInfo/groupId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let Some(r) = dm.get("reaction") {
        let target_author = r
            .get("targetAuthorUuid")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let ts = r
            .get("targetSentTimestamp")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        return vec![Inbound::Reaction {
            place,
            id: message_id(target_author, ts),
            author,
            key: r
                .get("emoji")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            remove: r.get("isRemove").and_then(Value::as_bool).unwrap_or(false),
        }];
    }
    if let Some(d) = dm.get("remoteDelete") {
        let ts = d.get("timestamp").and_then(Value::as_u64).unwrap_or(0);
        return vec![Inbound::Delete {
            place,
            id: message_id(&author.id, ts),
            author: Some(author),
        }];
    }
    if dm.pointer("/groupInfo/type").and_then(Value::as_str) == Some("UPDATE")
        && dm.get("message").is_none()
    {
        return Vec::new();
    }
    let Some(_) = dm.get("message").and_then(Value::as_str) else {
        return Vec::new();
    };
    let ts = dm
        .get("timestamp")
        .and_then(Value::as_u64)
        .or_else(|| env.get("timestamp").and_then(Value::as_u64))
        .unwrap_or(0);
    let reply_to = dm.get("quote").and_then(|q| {
        let a = q.get("authorUuid").and_then(Value::as_str)?;
        Some(message_id(a, q.get("id").and_then(Value::as_u64)?))
    });
    let attachments = dm
        .get("attachments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|a| Attachment {
            url: format!(
                "signal-attachment:{}",
                a.get("id").and_then(Value::as_str).unwrap_or_default()
            ),
            name: a
                .get("filename")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            mime: a
                .get("contentType")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            size: a.get("size").and_then(Value::as_u64).unwrap_or(0),
        })
        .collect();
    vec![Inbound::Message {
        place,
        id: message_id(&author.id, ts),
        mentions: dm
            .get("mentions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| m.get("uuid").and_then(Value::as_str).map(str::to_owned))
            .collect(),
        text: text_with_mentions(dm),
        author,
        reply_to,
        attachments,
    }]
}

/// The text and mentions of a message for signal-cli: each mention a U+FFFC at the end, its position in
/// UTF-16 units (`start:length:uuid`).
pub fn with_mentions(text: &str, mentions: &[String]) -> (String, Vec<String>) {
    let mut t = text.to_owned();
    let mut out = Vec::new();
    for m in mentions {
        t.push(' ');
        let start = t.encode_utf16().count();
        t.push('\u{FFFC}');
        out.push(format!("{start}:1:{m}"));
    }
    (t, out)
}

/// Is the group update's group known with new requesting members or members? (new requests, new members)
fn diff(
    before: &(Vec<String>, Vec<String>),
    members: &[String],
    requesting: &[String],
) -> (Vec<String>, Vec<String>) {
    let joined = members
        .iter()
        .filter(|m| !before.0.contains(m))
        .cloned()
        .collect();
    let asking = requesting
        .iter()
        .filter(|m| !before.1.contains(m))
        .cloned()
        .collect();
    (joined, asking)
}

fn uuids(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("uuid").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

impl SignalAdapter {
    pub fn new(label: &str, cfg: SignalConfig) -> Self {
        Self {
            label: label.to_owned(),
            cfg,
            next: AtomicU64::new(1),
            out: Mutex::new(None),
            waiters: Arc::new(Mutex::new(HashMap::new())),
            seen: Mutex::new(HashMap::new()),
            revisions: Mutex::new(HashMap::new()),
        }
    }

    /// The timestamp an edit of the message `original` targets: its latest revision sent, else itself.
    fn latest_revision(&self, original: u64) -> u64 {
        self.revisions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&original)
            .copied()
            .unwrap_or(original)
    }

    fn revised(&self, original: u64, revision: u64) {
        let mut m = self.revisions.lock().unwrap_or_else(|e| e.into_inner());
        if m.len() >= REVISIONS_KEPT
            && !m.contains_key(&original)
            && let Some(oldest) = m.keys().min().copied()
        {
            m.remove(&oldest);
        }
        m.insert(original, revision);
    }

    /// One JSON-RPC call to signal-cli (the account added to its parameters).
    pub async fn rpc(&self, method: &str, mut params: Value) -> AdapterResult<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        params["account"] = json!(self.cfg.number);
        let line =
            json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string();
        let (tx, rx) = oneshot::channel();
        self.waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, tx);
        let out = self.out.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(out) = out else {
            self.waiters
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            return Err(AdapterError::Unavailable(
                "signal-cli is not connected".into(),
            ));
        };
        if out.send(line).await.is_err() {
            return Err(AdapterError::Unavailable(
                "signal-cli is not connected".into(),
            ));
        }
        match tokio::time::timeout(Duration::from_secs(60), rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(AdapterError::Refused(e)),
            _ => Err(AdapterError::Unavailable(
                "signal-cli did not answer".into(),
            )),
        }
    }

    async fn group(&self, place: &str) -> AdapterResult<Value> {
        let all = self.rpc("listGroups", json!({})).await?;
        all.as_array()
            .into_iter()
            .flatten()
            .find(|g| g.get("id").and_then(Value::as_str) == Some(place))
            .cloned()
            .ok_or(AdapterError::Refused("no such group".into()))
    }

    /// After a group update: who asks to enter, who entered.
    async fn group_changed(&self, place: &str, events: &Events) {
        let Ok(g) = self.group(place).await else {
            return;
        };
        let members = uuids(g.get("members"));
        let requesting = uuids(g.get("requestingMembers"));
        let before = self
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(place)
            .cloned();
        self.seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(place.to_owned(), (members.clone(), requesting.clone()));
        let Some(before) = before else { return };
        let (joined, asking) = diff(&before, &members, &requesting);
        for u in asking {
            let _ = events
                .send(Inbound::JoinRequest {
                    place: place.to_owned(),
                    user: ExtUser {
                        id: u,
                        ..ExtUser::default()
                    },
                })
                .await;
        }
        for u in joined {
            let _ = events
                .send(Inbound::Joined {
                    place: place.to_owned(),
                    user: ExtUser {
                        id: u,
                        ..ExtUser::default()
                    },
                })
                .await;
        }
    }

    async fn connect_once(&self, events: &Events) -> Result<(), String> {
        let stream = TcpStream::connect(&self.cfg.rpc)
            .await
            .map_err(|e| e.to_string())?;
        let (r, mut w) = stream.into_split();
        let (tx, mut rx) = mpsc::channel::<String>(64);
        *self.out.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        let writer = tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                if w.write_all(line.as_bytes()).await.is_err() || w.write_all(b"\n").await.is_err()
                {
                    break;
                }
            }
        });
        let mut lines = BufReader::new(r).lines();
        let result = loop {
            match lines.next_line().await {
                Ok(Some(line)) => {
                    let v: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                    if let Some(id) = v.get("id").and_then(Value::as_u64) {
                        let waiter = self
                            .waiters
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&id);
                        if let Some(wt) = waiter {
                            let r = match v.get("error") {
                                Some(e) => Err(e
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("error")
                                    .to_owned()),
                                None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
                            };
                            let _ = wt.send(r);
                        }
                    } else if v.get("method").and_then(Value::as_str) == Some("receive") {
                        let params = v.get("params").cloned().unwrap_or(Value::Null);
                        if let Some(gid) = params
                            .pointer("/envelope/dataMessage/groupInfo/groupId")
                            .and_then(Value::as_str)
                            && params
                                .pointer("/envelope/dataMessage/groupInfo/type")
                                .and_then(Value::as_str)
                                == Some("UPDATE")
                        {
                            self.group_changed(gid, events).await;
                        }
                        for ev in inbound_of(&params) {
                            if events.send(ev).await.is_err() {
                                break;
                            }
                        }
                    }
                }
                Ok(None) => break Err("signal-cli closed the connection".to_owned()),
                Err(e) => break Err(e.to_string()),
            }
        };
        *self.out.lock().unwrap_or_else(|e| e.into_inner()) = None;
        writer.abort();
        result
    }

    /// An edit of the message `original`, aimed at its latest revision, sent with the quote of the message
    /// it answers (an edit without it would drop the quote in the apps); signal-cli refusing the pair, the
    /// edit alone. The timestamp signal-cli gives the edit becomes the message's latest revision.
    async fn send_edit(
        &self,
        original: u64,
        mut p: Value,
        reply_to: Option<&str>,
    ) -> AdapterResult<()> {
        p["editTimestamp"] = json!(self.latest_revision(original));
        let mut sent = None;
        if let Some(r) = reply_to
            && let Ok((author, ts)) = self.target(r)
        {
            let mut q = p.clone();
            q["quoteTimestamp"] = json!(ts);
            q["quoteAuthor"] = json!(author);
            sent = self.rpc("send", q).await.ok();
        }
        let v = match sent {
            Some(v) => v,
            None => self.rpc("send", p).await?,
        };
        if let Some(ts) = v.get("timestamp").and_then(Value::as_u64) {
            self.revised(original, ts);
        }
        Ok(())
    }

    fn target(&self, id: &str) -> AdapterResult<(String, u64)> {
        let (a, ts) = split_id(id).ok_or(AdapterError::Refused("not a Signal message".into()))?;
        Ok((
            if a == "self" {
                self.cfg.number.clone()
            } else {
                a.to_owned()
            },
            ts,
        ))
    }
}

#[async_trait]
impl Adapter for SignalAdapter {
    fn platform(&self) -> &str {
        "signal"
    }
    fn word(&self, what: &str, lang: crate::commands::Lang) -> Option<&'static str> {
        use crate::commands::Lang::*;
        match (what, lang) {
            ("identity", Fr) => Some("numéro Signal"),
            ("identity", En) => Some("Signal number"),
            ("place", Fr) => Some("groupe"),
            ("place", En) => Some("group"),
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
            match self.connect_once(&events).await {
                Ok(()) => return,
                Err(e) => tracing::warn!(error = %e, "signal-cli: reconnecting"),
            }
            tokio::time::sleep(Duration::from_secs(wait)).await;
            wait = (wait * 2).min(60);
        }
    }

    async fn send(&self, place: &str, msg: &Outgoing) -> AdapterResult<String> {
        let (text, mentions) = with_mentions(&msg.text, &msg.mentions);
        let mut p = json!({ "groupId": place, "message": text });
        if !mentions.is_empty() {
            p["mention"] = json!(mentions);
        }
        if let Some(r) = &msg.reply_to
            && let Ok((author, ts)) = self.target(r)
        {
            p["quoteTimestamp"] = json!(ts);
            p["quoteAuthor"] = json!(author);
        }
        let v = self.rpc("send", p).await?;
        let ts = v
            .get("timestamp")
            .and_then(Value::as_u64)
            .ok_or(AdapterError::Refused("no timestamp".into()))?;
        Ok(message_id("self", ts))
    }

    async fn edit(&self, place: &str, id: &str, msg: &Outgoing) -> AdapterResult<()> {
        let (_, ts) = self.target(id)?;
        let p = json!({ "groupId": place, "message": msg.text });
        self.send_edit(ts, p, msg.reply_to.as_deref()).await
    }

    /// A deletion names the original message (Signal's apps find an edited message by its original
    /// timestamp for a remote delete), never a revision.
    async fn delete(&self, place: &str, id: &str) -> AdapterResult<()> {
        let (_, ts) = self.target(id)?;
        self.rpc(
            "remoteDelete",
            json!({ "groupId": place, "targetTimestamp": ts }),
        )
        .await
        .map(|_| ())
    }

    async fn react(&self, place: &str, id: &str, key: &str) -> AdapterResult<()> {
        let (author, ts) = self.target(id)?;
        self.rpc("sendReaction", json!({ "groupId": place, "emoji": key, "targetAuthor": author, "targetTimestamp": ts })).await.map(|_| ())
    }

    async fn typing(&self, place: Option<&str>, user: &str, on: bool) -> AdapterResult<()> {
        let p = match place {
            Some(g) => json!({ "groupId": g, "stop": !on }),
            None => json!({ "recipient": [user], "stop": !on }),
        };
        self.rpc("sendTyping", p).await.map(|_| ())
    }

    async fn read(&self, _place: Option<&str>, author: &str, id: &str) -> AdapterResult<()> {
        // A receipt goes to the author, in a group as in private.
        let (_, ts) = self.target(id)?;
        self.rpc(
            "sendReceipt",
            json!({ "recipient": author, "targetTimestamp": [ts], "type": "read" }),
        )
        .await
        .map(|_| ())
    }

    async fn direct(&self, user: &str, text: &str) -> AdapterResult<()> {
        self.rpc("send", json!({ "recipient": [user], "message": text }))
            .await
            .map(|_| ())
    }

    async fn direct_id(&self, user: &str, text: &str) -> AdapterResult<Option<String>> {
        self.direct_reply(user, text, None).await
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
        let mut p = json!({ "recipient": [user], "message": text });
        if let Some(r) = reply_to
            && let Ok((author, ts)) = self.target(r)
        {
            p["quoteTimestamp"] = json!(ts);
            p["quoteAuthor"] = json!(author);
        }
        let v = self.rpc("send", p).await?;
        Ok(v.get("timestamp")
            .and_then(Value::as_u64)
            .map(|ts| message_id("self", ts)))
    }

    async fn direct_edit(
        &self,
        user: &str,
        id: &str,
        text: &str,
        reply_to: Option<&str>,
    ) -> AdapterResult<()> {
        let (_, ts) = self.target(id)?;
        let p = json!({ "recipient": [user], "message": text });
        self.send_edit(ts, p, reply_to).await
    }

    /// A message is its timestamp: the account's own is `self:<ts>`, quoted or reacted to it is
    /// `<its ACI>:<ts>`. A revision of an edited message of the account (quoted or reacted to from
    /// Signal-iOS, which shows it under the edit's timestamp) is its original.
    fn message_key(&self, id: &str) -> String {
        split_id(id).map_or_else(
            || id.to_owned(),
            |(_, ts)| {
                self.revisions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .find(|(_, r)| **r == ts)
                    .map_or(ts, |(o, _)| *o)
                    .to_string()
            },
        )
    }

    async fn members(&self, place: &str) -> AdapterResult<Vec<ExtUser>> {
        let g = self.group(place).await?;
        Ok(uuids(g.get("members"))
            .into_iter()
            .map(|id| ExtUser {
                id,
                ..ExtUser::default()
            })
            .collect())
    }

    async fn is_admin(&self, place: &str) -> AdapterResult<bool> {
        let g = self.group(place).await?;
        Ok(g.get("admins")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|a| a.get("number").and_then(Value::as_str) == Some(self.cfg.number.as_str())))
    }

    async fn approve_join(&self, place: &str, user: &str, accept: bool) -> AdapterResult<()> {
        let key = if accept { "member" } else { "removeMember" };
        self.rpc("updateGroup", json!({ "groupId": place, key: [user] }))
            .await
            .map(|_| ())
    }

    async fn create_place(&self, spec: &PlaceSpec) -> AdapterResult<Created> {
        let mut p = json!({ "name": spec.name, "member": [] });
        if let Some(t) = &spec.topic {
            p["description"] = json!(t);
        }
        let v = self.rpc("updateGroup", p).await?;
        let gid = v
            .get("groupId")
            .and_then(Value::as_str)
            .ok_or(AdapterError::Refused("no group".into()))?
            .to_owned();
        // Entering by the group's link waits for an administrator: the connector (channel.admit).
        self.rpc(
            "updateGroup",
            json!({ "groupId": gid, "link": "enabled-with-approval" }),
        )
        .await?;
        let invite = self.invite(&gid).await.ok().flatten();
        Ok(Created {
            place: gid,
            name: spec.name.clone(),
            invite,
        })
    }

    async fn invite(&self, place: &str) -> AdapterResult<Option<String>> {
        Ok(self
            .group(place)
            .await?
            .get("groupInviteLink")
            .and_then(Value::as_str)
            .map(str::to_owned))
    }

    fn contact(&self) -> Option<Value> {
        let n = self.cfg.number.trim();
        (!n.is_empty()).then(|| json!({ "number": n, "url": format!("https://signal.me/#p/{n}") }))
    }

    async fn describe(&self, place: &str, text: &str) -> AdapterResult<()> {
        self.rpc(
            "updateGroup",
            json!({ "groupId": place, "description": text }),
        )
        .await
        .map(|_| ())
    }

    async fn rename_place(&self, place: &str, name: &str) -> AdapterResult<()> {
        self.rpc("updateGroup", json!({ "groupId": place, "name": name }))
            .await
            .map(|_| ())
    }

    async fn leave(&self, place: &str) -> AdapterResult<()> {
        self.rpc("quitGroup", json!({ "groupId": place }))
            .await
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    #[test]
    fn signal_messages_read_by_aci_never_by_number() {
        let p = json!({ "envelope": { "sourceUuid": "aci-1", "sourceNumber": "+33600000000", "sourceName": "Ann", "timestamp": 10,
            "dataMessage": { "timestamp": 10, "message": "hi \u{FFFC} there", "groupInfo": { "groupId": "G1", "type": "DELIVER" },
                "mentions": [{ "uuid": "aci-2", "name": "Bob", "start": 3, "length": 1 }],
                "quote": { "id": 7, "authorUuid": "aci-2" } } } });
        let Inbound::Message {
            place,
            id,
            author,
            text,
            mentions,
            reply_to,
            ..
        } = &inbound_of(&p)[0]
        else {
            panic!()
        };
        assert_eq!(place.as_deref(), Some("G1"));
        assert_eq!(id, "aci-1:10");
        assert_eq!(author.id, "aci-1");
        assert!(!format!("{:?}", inbound_of(&p)).contains("+3360"));
        assert_eq!(text, "hi @Bob there");
        assert_eq!(mentions, &vec!["aci-2".to_owned()]);
        assert_eq!(reply_to.as_deref(), Some("aci-2:7"));
    }

    #[test]
    fn edits_reactions_deletions_and_updates() {
        let e = json!({ "envelope": { "sourceUuid": "a", "editMessage": { "targetSentTimestamp": 5, "dataMessage": { "message": "new", "groupInfo": { "groupId": "G" } } } } });
        assert!(
            matches!(&inbound_of(&e)[0], Inbound::Edit { id, text, .. } if id == "a:5" && text == "new")
        );
        let r = json!({ "envelope": { "sourceUuid": "a", "dataMessage": { "groupInfo": { "groupId": "G" }, "reaction": { "emoji": "👍", "targetAuthorUuid": "b", "targetSentTimestamp": 9, "isRemove": false } } } });
        assert!(
            matches!(&inbound_of(&r)[0], Inbound::Reaction { id, key, .. } if id == "b:9" && key == "👍")
        );
        let d = json!({ "envelope": { "sourceUuid": "a", "dataMessage": { "groupInfo": { "groupId": "G" }, "remoteDelete": { "timestamp": 3 } } } });
        assert!(matches!(&inbound_of(&d)[0], Inbound::Delete { id, .. } if id == "a:3"));
        let u = json!({ "envelope": { "sourceUuid": "a", "dataMessage": { "groupInfo": { "groupId": "G", "type": "UPDATE" } } } });
        assert!(inbound_of(&u).is_empty());
        let (joined, asking) = diff(
            &(vec!["a".into()], vec![]),
            &["a".into(), "b".into()],
            &["c".into()],
        );
        assert_eq!(
            (joined, asking),
            (vec!["b".to_owned()], vec!["c".to_owned()])
        );
    }

    #[test]
    fn mentions_go_out_as_positions() {
        let (t, m) = with_mentions("é ok", &["aci-9".into()]);
        assert!(t.ends_with('\u{FFFC}'));
        assert_eq!(m, vec!["5:1:aci-9".to_owned()]);
        assert!(
            caps().can_edit(3_600_000) && !caps().can_edit(25 * 3_600_000) && !caps().impersonate
        );
    }

    /// "Writing…" and a read receipt, as signal-cli's JSON-RPC names them.
    #[tokio::test]
    async fn typing_and_read_receipts_go_to_signal_cli() {
        use tokio::io::AsyncBufReadExt;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let (r, mut w) = sock.into_split();
            let mut lines = tokio::io::BufReader::new(r).lines();
            let mut seen = Vec::new();
            for _ in 0..4 {
                let line = lines.next_line().await.unwrap().unwrap();
                let req: Value = serde_json::from_str(&line).unwrap();
                let answer = json!({ "jsonrpc": "2.0", "id": req["id"], "result": {} });
                w.write_all(format!("{answer}\n").as_bytes()).await.unwrap();
                seen.push(req);
            }
            seen
        });
        let a = Arc::new(SignalAdapter::new(
            "Signal",
            SignalConfig {
                number: "+1555".into(),
                rpc: addr,
            },
        ));
        let (tx, _rx) = mpsc::channel(8);
        let runner = a.clone();
        tokio::spawn(async move { runner.run(tx).await });
        // Connected once the first call goes through.
        let mut ok = false;
        for _ in 0..50 {
            if a.typing(None, "aci-1", true).await.is_ok() {
                ok = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(ok);
        a.typing(Some("G1"), "aci-1", false).await.unwrap();
        a.read(None, "aci-1", "aci-1:42").await.unwrap();
        a.read(Some("G1"), "aci-2", "aci-2:43").await.unwrap();
        let seen = server.await.unwrap();
        assert_eq!(seen[0]["method"], "sendTyping");
        assert_eq!(seen[0]["params"]["recipient"], json!(["aci-1"]));
        assert_eq!(seen[0]["params"]["stop"], false);
        assert_eq!(seen[1]["params"]["groupId"], "G1");
        assert_eq!(seen[1]["params"]["stop"], true);
        assert_eq!(seen[2]["method"], "sendReceipt");
        assert_eq!(seen[2]["params"]["recipient"], "aci-1");
        assert_eq!(seen[2]["params"]["targetTimestamp"], json!([42]));
        assert_eq!(seen[2]["params"]["type"], "read");
        // In a group too, the receipt goes to the author.
        assert_eq!(seen[3]["params"]["recipient"], "aci-2");
        assert!(caps().typing && caps().read_receipts);
    }

    /// A fake signal-cli that edits like Signal-iOS: each send gets a new timestamp, an edit must name the
    /// latest revision of its message (an edit of an older one is refused). Three edits in a row in private
    /// and two in a group each target the timestamp signal-cli gave the previous one; the quote stays on each;
    /// a deletion names the original; a revision quoted back is its original.
    #[tokio::test]
    async fn each_edit_targets_the_latest_revision() {
        use tokio::io::AsyncBufReadExt;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let (r, mut w) = sock.into_split();
            let mut lines = tokio::io::BufReader::new(r).lines();
            let (mut next, mut latest, mut seen) =
                (1000u64, HashMap::<u64, u64>::new(), Vec::new());
            while let Ok(Some(line)) = lines.next_line().await {
                let req: Value = serde_json::from_str(&line).unwrap();
                let p = &req["params"];
                let answer = match p["editTimestamp"].as_u64() {
                    Some(t) if !latest.values().any(|v| *v == t) => {
                        json!({ "jsonrpc": "2.0", "id": req["id"], "error": { "message": "edit of an old revision" } })
                    }
                    edit => {
                        next += 1;
                        match edit {
                            Some(t) => {
                                let o = *latest.iter().find(|(_, v)| **v == t).unwrap().0;
                                latest.insert(o, next);
                            }
                            None => {
                                latest.insert(next, next);
                            }
                        }
                        json!({ "jsonrpc": "2.0", "id": req["id"], "result": { "timestamp": next } })
                    }
                };
                w.write_all(format!("{answer}\n").as_bytes()).await.unwrap();
                let done = req["method"] == "remoteDelete";
                seen.push(req);
                if done {
                    break;
                }
            }
            seen
        });
        let a = Arc::new(SignalAdapter::new(
            "Signal",
            SignalConfig {
                number: "+1555".into(),
                rpc: addr,
            },
        ));
        let (tx, _rx) = mpsc::channel(8);
        let runner = a.clone();
        tokio::spawn(async move { runner.run(tx).await });
        let mut id = None;
        for _ in 0..50 {
            if let Ok(i) = a
                .direct_reply("aci-1", "⏳ working", Some("aci-1:42"))
                .await
            {
                id = i;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let id = id.unwrap();
        assert_eq!(id, "self:1001");
        for t in ["⏳ step 1", "⏳ step 2", "✅ done"] {
            a.direct_edit("aci-1", &id, t, Some("aci-1:42"))
                .await
                .unwrap();
        }
        let g = a
            .send(
                "G1",
                &Outgoing {
                    text: "first".into(),
                    ..Outgoing::default()
                },
            )
            .await
            .unwrap();
        for t in ["second", "third"] {
            a.edit(
                "G1",
                &g,
                &Outgoing {
                    text: t.into(),
                    ..Outgoing::default()
                },
            )
            .await
            .unwrap();
        }
        // Quoted or reacted to from iOS under its latest revision: still the original message.
        assert_eq!(a.message_key("aci-1:1004"), "1001");
        assert_eq!(a.message_key("aci-1:42"), "42");
        a.delete("G1", &g).await.unwrap();
        let seen = server.await.unwrap();
        let edits: Vec<&Value> = seen
            .iter()
            .filter(|r| r["params"].get("editTimestamp").is_some())
            .collect();
        assert_eq!(
            edits
                .iter()
                .map(|r| r["params"]["editTimestamp"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            vec![1001, 1002, 1003, 1005, 1006]
        );
        assert!(
            edits[..3]
                .iter()
                .all(|r| r["params"]["quoteTimestamp"] == 42
                    && r["params"]["quoteAuthor"] == "aci-1")
        );
        assert_eq!(edits[2]["params"]["message"], "✅ done");
        let del = seen.last().unwrap();
        assert_eq!(del["method"], "remoteDelete");
        assert_eq!(del["params"]["targetTimestamp"], 1005);
    }

    /// A fake signal-cli: answers each call with a timestamp and sends one message notification.
    #[tokio::test]
    async fn talks_json_rpc_with_signal_cli() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let note = json!({ "jsonrpc": "2.0", "method": "receive", "params": { "account": "+1555", "envelope": {
                "sourceUuid": "aci-1", "sourceName": "Ann", "dataMessage": { "timestamp": 42, "message": "!relier", "groupInfo": { "groupId": "G1" } } } } });
            sock.write_all(format!("{note}\n").as_bytes())
                .await
                .unwrap();
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req: Value = serde_json::from_slice(&buf[..n]).unwrap();
            let answer =
                json!({ "jsonrpc": "2.0", "id": req["id"], "result": { "timestamp": 77 } });
            sock.write_all(format!("{answer}\n").as_bytes())
                .await
                .unwrap();
            req
        });
        let a = Arc::new(SignalAdapter::new(
            "Signal",
            SignalConfig {
                number: "+1555".into(),
                rpc: addr,
            },
        ));
        let (tx, mut rx) = mpsc::channel(8);
        let runner = a.clone();
        tokio::spawn(async move { runner.run(tx).await });
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(ev, Inbound::Message { ref id, ref text, .. } if id == "aci-1:42" && text == "!relier")
        );
        let id = a
            .send(
                "G1",
                &Outgoing {
                    text: "**Alice**: hi".into(),
                    mentions: vec!["aci-1".into()],
                    ..Outgoing::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(id, "self:77");
        let req = server.await.unwrap();
        assert_eq!(req["method"], "send");
        assert_eq!(req["params"]["account"], "+1555");
        assert_eq!(req["params"]["groupId"], "G1");
        assert!(
            req["params"]["mention"][0]
                .as_str()
                .unwrap()
                .ends_with(":1:aci-1")
        );
    }
}
