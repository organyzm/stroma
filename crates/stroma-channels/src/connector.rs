// SPDX-License-Identifier: AGPL-3.0-or-later
//! The connector: what happens outside comes into Matrix (in the person's name when she is linked, as a
//! guest of the place otherwise), what is written in a linked node's room goes outside, the commands,
//! the call of the node's agent, private places opened to the linked members, and what the graph does
//! to linked nodes (archived, moved, renamed).

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use stroma_actions::{CallOutcome, CallRequest};
use stroma_graph::ports::store::{ChangeFeed, FeedStart};
use stroma_graph::{Actor, ChangeEvent, NodeKey, RoomId, UserId};
use tokio::sync::mpsc;

use crate::commands::{self, Command, Lang, Say, fill, say};
use crate::matrix::{As, hash};
use crate::model::{Attachment, ExtUser, Inbound, Outgoing};
use crate::presence;
use crate::render::{self, FromMatrix};
use crate::seal::Session;
use crate::store::{Identity, Link, Mapped};
use crate::{
    Account, CHANNEL_ADMIT, CHANNEL_UNLINK, Channels, IDENTITY_UNBIND, TOKEN_TTL_MS, Unlinked,
};

/// A message from Matrix waiting for its edits (a service without edits: only its last state goes).
#[derive(Debug, Clone)]
pub struct Waiting {
    pub body: String,
}

/// An answer of the agent in a person's own space, waiting until it stops changing before it goes back
/// to her private conversation (a direct message is never edited).
#[derive(Debug, Clone)]
pub struct Quiet {
    pub body: String,
    pub at: std::time::Instant,
}

/// How long an answer must stay unchanged before it goes back in private, and how long it is followed.
const PRIVATE_QUIET: Duration = Duration::from_secs(5);
const PRIVATE_FOLLOW: Duration = Duration::from_secs(300);

/// An answer of the agent in a person's private conversation with a service that edits private
/// messages (`Caps::direct_edit`): one message, in answer to hers, edited while the agent works and
/// into its end. Its edits are grouped (`EDIT_GAP` apart at least) and counted (`Caps::edit_max`):
/// a passing state (`<EVENT_NS>.progress`) never takes the last edit, kept for the end.
#[derive(Debug, Clone)]
pub struct Live {
    pub channel: String,
    /// The person's outside account.
    pub to: String,
    /// Her message it answers (its outside ID), quoted again at each edit.
    pub quote: Option<String>,
    /// Its outside ID once sent, when, how many edits it had, the last one.
    pub external_id: Option<String>,
    pub sent_at_ms: i64,
    pub edits: u32,
    pub last: Option<std::time::Instant>,
    /// The state waiting to go: its text, and whether it is a passing one.
    pub pending: Option<(String, bool)>,
    pub changed: std::time::Instant,
    pub flushing: bool,
    pub room: String,
    pub sender: String,
    pub born: std::time::Instant,
}

/// The least time between two edits of an answer in private (they are grouped meanwhile).
pub const EDIT_GAP: Duration = Duration::from_secs(3);
/// How many answers in private are followed in memory (the oldest forgotten; their edits are found
/// again in the store).
const LIVE_KEPT: usize = 512;

/// Is this message (or this edit) a passing state of a work, which will change again
/// (`<EVENT_NS>.progress: true`)?
pub fn passing(content: &Value) -> bool {
    let key = format!("{}.progress", stroma_graph::ns::EVENT_NS);
    content.get(&key).and_then(Value::as_bool) == Some(true)
        || content
            .get("m.new_content")
            .and_then(|n| n.get(&key))
            .and_then(Value::as_bool)
            == Some(true)
}

/// Where an answer in private is kept in the store (`channel_messages.place`): `@<her account>|<the
/// message it answers>`, never empty (the empty place is her own messages).
fn live_place(to: &str, quote: Option<&str>) -> String {
    format!("@{to}|{}", quote.unwrap_or_default())
}

fn live_of_place(place: &str) -> Option<(String, Option<String>)> {
    let rest = place.strip_prefix('@')?;
    let (to, quote) = rest.split_once('|').unwrap_or((rest, ""));
    Some((to.to_owned(), (!quote.is_empty()).then(|| quote.to_owned())))
}

/// How many events the connector remembers having written.
const OWN_KEPT: usize = 2048;
/// How long a message waits for its writer's invitation into the room (seconds).
const JOIN_WAIT_SECS: u64 = 40;

/// How long after the start people linked before their own space of a channel existed get it.
const BACKFILL_AFTER: Duration = Duration::from_secs(20);

/// Who writes a message from outside into Matrix.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)] // short-lived, one per message
pub(crate) enum Writer {
    Person(Identity, Session),
    Guest(UserId),
}

impl Writer {
    fn user(&self) -> &UserId {
        match self {
            Self::Person(i, _) => &i.user,
            Self::Guest(u) => u,
        }
    }
}

/// Runs the connector: every account's transport, the events of Matrix, the changes of the graph.
pub async fn run(
    ch: Arc<Channels>,
    mut matrix_events: mpsc::Receiver<Value>,
    feed: Arc<dyn ChangeFeed>,
) {
    for acc in ch.accounts.values() {
        let (tx, mut rx) = mpsc::channel::<Inbound>(256);
        let adapter = acc.adapter.clone();
        tokio::spawn(async move { adapter.run(tx).await });
        let c = ch.clone();
        let id = acc.id.clone();
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                let what = format!("{:?}", std::mem::discriminant(&ev));
                if let Err(e) = inbound(&c, &id, ev).await {
                    tracing::warn!(channel = %id, error = %e, event = %what, "channel event failed");
                }
            }
        });
        tracing::info!(channel = %acc.id, platform = acc.adapter.platform(), "channel account running");
    }
    let c = ch.clone();
    tokio::spawn(async move { changes(c, feed).await });
    // Held calls put to the linked people they wait for (oz-confirmations).
    let c = ch.clone();
    tokio::spawn(async move {
        tokio::time::sleep(BACKFILL_AFTER).await;
        crate::asks::watch(c).await;
    });
    let c = ch.clone();
    tokio::spawn(async move {
        // Once the write path and Matrix are up.
        tokio::time::sleep(BACKFILL_AFTER).await;
        backfill(&c).await;
    });
    while let Some(ev) = matrix_events.recv().await {
        if let Err(e) = from_matrix(&ch, &ev).await {
            tracing::warn!(error = %e, "matrix event for channels failed");
        }
    }
}

/// The graph's changes: a linked node archived, moved or renamed.
async fn changes(ch: Arc<Channels>, feed: Arc<dyn ChangeFeed>) {
    const SUB: &str = "channels";
    loop {
        if feed.subscribe(SUB, FeedStart::Now).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    loop {
        match feed.poll(SUB, 100).await {
            Ok(items) if !items.is_empty() => {
                for it in items {
                    on_change(
                        &ch,
                        &it.change.event,
                        it.change.actor.as_ref().map(|a| a.user.clone()),
                    )
                    .await;
                    let _ = feed.ack(SUB, it.seq).await;
                }
            }
            Ok(_) => tokio::time::sleep(Duration::from_secs(2)).await,
            Err(e) => {
                tracing::warn!(error = %e, "channels: change feed");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
}

async fn on_change(ch: &Arc<Channels>, ev: &ChangeEvent, by: Option<UserId>) {
    let Ok(links) = ch.store.live_links().await else {
        return;
    };
    let by = by.unwrap_or_else(|| ch.cfg.stroma.clone());
    match ev {
        ChangeEvent::NodeArchived { key, subtree } => {
            for l in links
                .into_iter()
                .filter(|l| &l.node == key || subtree.contains(&l.node))
            {
                if ch
                    .store
                    .link_end(&l.id, &by, Channels::now_ms(), None)
                    .await
                    .is_ok()
                {
                    after_unlink(ch.clone(), l, by.clone(), true).await;
                }
            }
        }
        ChangeEvent::NodeMoved { key, .. } => {
            for l in links
                .into_iter()
                .filter(|l| &l.node == key && l.created_place)
            {
                if let (Some(acc), Some(host)) = (ch.account(&l.channel), l.host.clone()) {
                    let group = group_of(ch, &l).await;
                    if let Err(e) = acc
                        .adapter
                        .move_place(&l.place, &host, group.as_deref())
                        .await
                    {
                        tracing::warn!(link = %l.id, error = %e, "a created place could not move with its node");
                    }
                }
            }
        }
        ChangeEvent::NodeRenamed { key, name, .. } => {
            for l in links
                .into_iter()
                .filter(|l| &l.node == key && l.created_place)
            {
                if let Some(acc) = ch.account(&l.channel) {
                    let _ = acc.adapter.rename_place(&l.place, name).await;
                }
            }
        }
        _ => {}
    }
}

/// The group of a created place: the node of the first level under its host's node.
async fn group_of(ch: &Channels, l: &Link) -> Option<String> {
    let host = ch
        .store
        .hosts(&l.channel)
        .await
        .ok()?
        .into_iter()
        .find(|h| Some(&h.host) == l.host.as_ref())?;
    let mut n = ch.node(&l.node).await?;
    if n.key == host.node {
        return None;
    }
    for _ in 0..64 {
        if n.parents.first() == Some(&host.node) {
            return Some(n.name);
        }
        let p = n.parents.first().cloned()?;
        n = ch.node(&p).await?;
    }
    None
}

/// Remembers the language of a person's last command (until her own is known).
fn said_in(ch: &Channels, platform: &str, external_id: &str, lang: Lang) {
    let mut m = ch.langs.lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > 10_000 {
        m.clear();
    }
    m.insert((platform.to_owned(), external_id.to_owned()), lang);
}

fn said_last(ch: &Channels, platform: &str, external_id: &str) -> Option<Lang> {
    ch.langs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(platform.to_owned(), external_id.to_owned()))
        .copied()
}

/// A linked person's own language, as her application keeps it (`[channels] language_account_data`).
async fn own_lang(ch: &Channels, i: &Identity) -> Option<Lang> {
    let kind = ch.cfg.language_account_data.as_deref()?;
    let s = session(ch, i).await?;
    let v = ch.hs.account_data(&s.access_token, &i.user, kind).await?;
    v.get(&ch.cfg.language_key)
        .and_then(Value::as_str)
        .and_then(Lang::named)
}

/// The language of an answer: once the person is linked, her own; else that of the command she wrote;
/// else that of her last command; else `[channels] language`.
pub(crate) async fn lang_for(
    ch: &Channels,
    platform: &str,
    external_id: &str,
    identity: Option<&Identity>,
    said: Option<Lang>,
) -> Lang {
    if let Some(l) = said {
        said_in(ch, platform, external_id, l);
    }
    if let Some(i) = identity
        && let Some(l) = own_lang(ch, i).await
    {
        return l;
    }
    said.or_else(|| said_last(ch, platform, external_id))
        .unwrap_or(ch.cfg.language)
}

/// The words of the commands, as this service writes them.
fn words(ch: &Channels, acc: &Account, lang: Lang) -> Vec<(&'static str, String)> {
    let slash = acc.adapter.caps().commands == crate::caps::Commands::Slash;
    let w = |c: Command, private: bool| -> String {
        let word = match (c, lang) {
            (Command::Link, Lang::Fr) => "lier",
            (Command::Unlink, Lang::Fr) => "délier",
            (Command::Connect, Lang::Fr) => "relier",
            (Command::Disconnect, Lang::Fr) => "délier le salon",
            (Command::Help, Lang::Fr) => "aide",
            (c, _) => c.slash(),
        };
        if slash {
            format!("/{}", c.slash())
        } else if private {
            format!("`{word}`")
        } else {
            format!("`{}{word}`", ch.cfg.prefix)
        }
    };
    let word = |what: &str, fr: String, en: String| -> String {
        acc.words
            .get(&format!("{what}.{}", lang.as_str()))
            .cloned()
            .or_else(|| acc.adapter.word(what, lang).map(str::to_owned))
            .unwrap_or(match lang {
                Lang::Fr => fr,
                Lang::En => en,
            })
    };
    let label = acc.adapter.label().to_owned();
    let mut agent = ch.cfg.agent_name.clone();
    if let Some(first) = agent.get(..1) {
        agent = format!("{}{}", first.to_uppercase(), &agent[1..]);
    }
    vec![
        // Written as a command of a place: understood in private too (with or without the prefix).
        ("link", w(Command::Link, false)),
        ("unlink", w(Command::Unlink, true)),
        ("connect", w(Command::Connect, false)),
        ("disconnect", w(Command::Disconnect, false)),
        ("org", w(Command::Org, true)),
        ("agent", ch.cfg.agent_name.clone()),
        ("agent_label", agent),
        ("name", label.clone()),
        ("stroma", ch.cfg.public_url.clone()),
        ("app", ch.cfg.app_name.clone()),
        (
            "identity",
            word(
                "identity",
                format!("compte {label}"),
                format!("{label} account"),
            ),
        ),
        ("place", word("place", "salon".into(), "place".into())),
    ]
}

/// A sentence of the connector, its holes filled.
pub(crate) fn text(
    ch: &Channels,
    acc: &Account,
    what: Say,
    lang: Lang,
    extra: &[(&str, &str)],
) -> String {
    let base = words(ch, acc, lang);
    let mut all: Vec<(&str, &str)> = base.iter().map(|(k, v)| (*k, v.as_str())).collect();
    all.extend_from_slice(extra);
    match ch
        .cfg
        .texts
        .get(&format!("{}.{}", what.key(), lang.as_str()))
    {
        Some(own) => fill(own, &all),
        None => fill(say(what, lang), &all),
    }
}

async fn post(acc: &Account, place: &str, t: &str) {
    for part in render::split(t, acc.adapter.caps().max_len.max(16)) {
        if let Err(e) = acc
            .adapter
            .send(
                place,
                &Outgoing {
                    text: part,
                    ..Outgoing::default()
                },
            )
            .await
        {
            tracing::warn!(channel = %acc.id, error = %e, "a message of the connector could not be posted");
        }
    }
}

pub(crate) async fn direct(acc: &Account, user: &str, t: &str) {
    if let Err(e) = acc.adapter.direct(user, t).await {
        tracing::warn!(channel = %acc.id, error = %e, "a private message of the connector could not be sent");
    }
}

/// One event of a service.
pub async fn inbound(ch: &Arc<Channels>, account: &str, ev: Inbound) -> Result<(), String> {
    let acc = ch.account(account).ok_or("unknown channel")?.clone();
    match ev {
        Inbound::Message {
            place: None,
            id,
            author,
            text: t,
            reply_to,
            ..
        } => {
            // An answer to an open question (a held call, a choice): taken, never sent on to the agent.
            if commands::parse(&t, &ch.cfg.prefix, true).is_none()
                && crate::asks::answer(ch, &acc, None, &author, &t, reply_to.as_deref()).await
            {
                presence::read(ch, &acc, None, &author.id, &id).await;
                return Ok(());
            }
            private_message(ch, &acc, &id, &author, &t).await
        }
        Inbound::Message {
            place: Some(place),
            id,
            author,
            text: t,
            mentions,
            reply_to,
            attachments,
        } => {
            if let Some(p) = commands::parse(&t, &ch.cfg.prefix, false) {
                return command(ch, &acc, Some(&place), &author, &p, None).await;
            }
            // Linking is private only: the word alone, without the prefix, is understood here too.
            if ch.cfg.link_private_only
                && let Some(p) = commands::parse(&t, "", true)
                && p.command == Command::Link
                && p.args.is_empty()
            {
                return command(ch, &acc, Some(&place), &author, &p, None).await;
            }
            if crate::asks::answer(ch, &acc, Some(&place), &author, &t, reply_to.as_deref()).await {
                return Ok(());
            }
            place_message(
                ch,
                &acc,
                &place,
                &id,
                &author,
                &t,
                &mentions,
                reply_to.as_deref(),
                &attachments,
            )
            .await
        }
        Inbound::Command {
            place,
            author,
            name,
            args,
            reply,
        } => {
            let Some(p) = commands::parse(&format!("{name} {args}"), "", true) else {
                return Ok(());
            };
            command(ch, &acc, place.as_deref(), &author, &p, reply.as_deref()).await
        }
        Inbound::Edit {
            place,
            id,
            author,
            text: t,
        } => {
            let place_s = place.clone().unwrap_or_default();
            let Some(m) = ch
                .store
                .map_by_external(&acc.id, &place_s, &id)
                .await
                .map_err(|e| e.to_string())?
            else {
                return Ok(());
            };
            let Some(w) = writer_of(ch, &acc, &author, &m.sender).await else {
                return Ok(());
            };
            let body = if matches!(w, Writer::Guest(_)) {
                render::neutralize(&t, &ch.cfg.agent_name)
            } else {
                t
            };
            let content = render::matrix_edit(
                &m.event_id,
                &body,
                render::origin(
                    &acc.id,
                    place.as_deref(),
                    &id,
                    matches!(w, Writer::Guest(_)),
                ),
            );
            write(
                ch,
                &w,
                &m.room_id,
                "m.room.message",
                &content,
                &format!("edit-{}", hash(&format!("{}{}{}", acc.id, id, body))),
            )
            .await
            .map(|_| ())
        }
        Inbound::Delete { place, id, author } => {
            let place_s = place.unwrap_or_default();
            let Some(m) = ch
                .store
                .map_by_external(&acc.id, &place_s, &id)
                .await
                .map_err(|e| e.to_string())?
            else {
                return Ok(());
            };
            let author = author.unwrap_or_default();
            let w = match writer_of(ch, &acc, &author, &m.sender).await {
                Some(w) => w,
                None => match UserId::parse(&m.sender) {
                    Ok(u) if ch.is_guest(u.as_str()) => Writer::Guest(u),
                    _ => return Ok(()),
                },
            };
            let txn = format!("del-{}", hash(&format!("{}{}", acc.id, id)));
            redact(ch, &w, &m.room_id, &m.event_id, &txn).await
        }
        Inbound::Reaction {
            place,
            id,
            author,
            key,
            remove,
        } => {
            if remove {
                return Ok(());
            }
            // 👍 / 👎 on a question about a held call: the answer.
            if crate::asks::react(ch, &acc, place.as_deref(), &author, &id, &key).await {
                return Ok(());
            }
            let place_s = place.clone().unwrap_or_default();
            let Some(m) = ch
                .store
                .map_by_external(&acc.id, &place_s, &id)
                .await
                .map_err(|e| e.to_string())?
            else {
                return Ok(());
            };
            let Some(link) = (match &place {
                Some(p) => ch
                    .store
                    .live_link_at(&acc.id, p)
                    .await
                    .map_err(|e| e.to_string())?,
                None => None,
            }) else {
                return Ok(());
            };
            let Some(w) = writer(ch, &acc, &link, &author).await? else {
                return Ok(());
            };
            let mut content = json!({ "m.relates_to": { "rel_type": "m.annotation", "event_id": m.event_id, "key": key } });
            content[render::origin_key()] =
                render::origin(&acc.id, place.as_deref(), &format!("{id}:{key}"), false);
            write(
                ch,
                &w,
                &m.room_id,
                "m.reaction",
                &content,
                &format!(
                    "react-{}",
                    hash(&format!("{}{}{}{}", acc.id, id, author.id, key))
                ),
            )
            .await
            .map(|_| ())
        }
        Inbound::Added { place, .. } => {
            let lang = ch.cfg.language;
            if ch
                .store
                .live_link_at(&acc.id, &place)
                .await
                .map_err(|e| e.to_string())?
                .is_none()
            {
                post(&acc, &place, &text(ch, &acc, Say::Hello, lang, &[])).await;
            }
            Ok(())
        }
        Inbound::JoinRequest { place, user } => entry(ch, &acc, &place, &user, true).await,
        Inbound::Joined { place, user } => entry(ch, &acc, &place, &user, false).await,
        Inbound::Left { .. } => Ok(()), // no role is taken away (default)
    }
}

/// Someone enters a linked place: declared (`channel.admit`), filtered when the account administers it.
async fn entry(
    ch: &Arc<Channels>,
    acc: &Account,
    place: &str,
    user: &ExtUser,
    request: bool,
) -> Result<(), String> {
    let Some(link) = ch
        .store
        .live_link_at(&acc.id, place)
        .await
        .map_err(|e| e.to_string())?
    else {
        if request {
            // Not a linked place: not ours to decide.
            return Ok(());
        }
        return Ok(());
    };
    let admin = request && acc.adapter.is_admin(place).await.unwrap_or(false);
    let decision = admit(ch, acc, &link, user, admin).await?;
    if admin {
        let accept = decision != "refused";
        acc.adapter
            .approve_join(place, &user.id, accept)
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// `channel.admit` for the person who linked the place; then what it decided: a guest account with its
/// role, or a request for access. Returns the decision.
async fn admit(
    ch: &Arc<Channels>,
    acc: &Account,
    link: &Link,
    user: &ExtUser,
    admin: bool,
) -> Result<String, String> {
    let pipeline = ch.pipeline().ok_or("not started")?;
    let input =
        json!({ "link": link.id, "external_id": user.id, "name": user.name, "admin": admin });
    let out = pipeline
        .call(CallRequest {
            actor: Actor::person(link.created_by.clone()),
            action: CHANNEL_ADMIT.into(),
            input,
        })
        .await
        .map_err(|f| f.error.to_string())?;
    let CallOutcome::Done { output, .. } = out else {
        return Ok("request".into());
    };
    let decision = output
        .get("decision")
        .and_then(Value::as_str)
        .unwrap_or("refused")
        .to_owned();
    let target = output
        .get("user")
        .and_then(Value::as_str)
        .and_then(|u| UserId::parse(u).ok());
    ch.admitted
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(format!("{}|{}", link.id, user.id));
    match (decision.as_str(), target) {
        ("guest", Some(g)) => guest_in(ch, acc, link, user, &g).await?,
        ("request", Some(person)) => {
            // Bound but not a member: the people who give roles there decide (access.request).
            let r = pipeline
                .call(CallRequest {
                    actor: Actor::person(person),
                    action: "access.request".into(),
                    input: json!({ "node": link.node.as_str(), "permission": "view",
                                   "reason": format!("takes part in {} ({})", link.place_name, acc.adapter.label()) }),
                })
                .await;
            if let Err(f) = r {
                tracing::info!(link = %link.id, error = %f.error, "access request of a linked non-member not made");
            }
        }
        _ => {}
    }
    Ok(decision)
}

/// The guest account of an outside person: registered, named "<Name> (<Channel>)", role guest on the node
/// (given by who linked the place, as she accepted when linking it).
async fn guest_in(
    ch: &Arc<Channels>,
    acc: &Account,
    link: &Link,
    user: &ExtUser,
    guest: &UserId,
) -> Result<(), String> {
    ch.hs
        .register(guest.localpart())
        .await
        .map_err(|e| e.to_string())?;
    let shown = if user.name.is_empty() {
        user.id.clone()
    } else {
        user.name.clone()
    };
    let _ = ch
        .hs
        .set_display_name(guest, &format!("{shown} ({})", acc.adapter.label()))
        .await;
    let audience = ch
        .access
        .audience(&link.node)
        .await
        .map_err(|e| e.to_string())?;
    if audience.members.contains(guest) {
        return Ok(());
    }
    let pipeline = ch.pipeline().ok_or("not started")?;
    let r = pipeline
        .call(CallRequest {
            actor: Actor::person(link.created_by.clone()),
            action: "role.grant".into(),
            input: json!({ "node": link.node.as_str(), "user": guest.as_str(), "role": ch.cfg.guest_role }),
        })
        .await
        .map_err(|f| f.error.to_string())?;
    if let CallOutcome::Held { reason, .. } = r {
        tracing::info!(link = %link.id, %reason, "a guest's role waits");
    }
    Ok(())
}

/// Who writes for this outside person in this linked place: herself when linked and a member, else her
/// guest account (admitted once), or nobody.
pub(crate) async fn writer(
    ch: &Arc<Channels>,
    acc: &Account,
    link: &Link,
    author: &ExtUser,
) -> Result<Option<Writer>, String> {
    let platform = acc.adapter.platform();
    if let Some((i, _)) = ch
        .store
        .identity(platform, &author.id)
        .await
        .map_err(|e| e.to_string())?
    {
        let audience = ch
            .access
            .audience(&link.node)
            .await
            .map_err(|e| e.to_string())?;
        if (audience.members.contains(&i.user) || audience.to_invite().contains(&i.user))
            && let Some(s) = session(ch, &i).await
        {
            return Ok(Some(Writer::Person(i, s)));
        }
    }
    let key = format!("{}|{}", link.id, author.id);
    let known = ch
        .admitted
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&key);
    let decision = if known {
        let guest = ch.guest_of(platform, &author.id);
        let audience = ch
            .access
            .audience(&link.node)
            .await
            .map_err(|e| e.to_string())?;
        if audience.members.contains(&guest) || audience.to_invite().contains(&guest) {
            "guest".to_owned()
        } else if ch.cfg.unlinked == Unlinked::Refuse {
            "refused".to_owned()
        } else {
            admit(ch, acc, link, author, false).await?
        }
    } else {
        admit(ch, acc, link, author, false).await?
    };
    Ok(match decision.as_str() {
        "refused" => None,
        _ => Some(Writer::Guest(ch.guest_of(platform, &author.id))),
    })
}

/// The writer of an edit or a deletion: the one who wrote the message.
async fn writer_of(
    ch: &Arc<Channels>,
    acc: &Account,
    author: &ExtUser,
    sender: &str,
) -> Option<Writer> {
    if ch.is_guest(sender) {
        return UserId::parse(sender).ok().map(Writer::Guest);
    }
    let (i, _) = ch
        .store
        .identity(acc.adapter.platform(), &author.id)
        .await
        .ok()??;
    if i.user.as_str() != sender {
        return None;
    }
    let s = session(ch, &i).await?;
    Some(Writer::Person(i, s))
}

/// The person's session, refreshed when it is about to expire.
pub(crate) async fn session(ch: &Channels, i: &Identity) -> Option<Session> {
    let (_, sealed) = ch
        .store
        .identity(&i.platform, &i.external_id)
        .await
        .ok()??;
    let s = ch.sealer.open(&sealed, &i.row()).ok()?;
    let now = Channels::now_ms();
    if s.expires_at_ms != 0 && now > s.expires_at_ms - 60_000 {
        return refresh(ch, i, &s).await;
    }
    Some(s)
}

async fn refresh(ch: &Channels, i: &Identity, s: &Session) -> Option<Session> {
    let mas = ch.mas.as_ref()?;
    match mas.refresh(s, Channels::now_ms()).await {
        Ok(new) => {
            if let Ok(sealed) = ch.sealer.seal(&new, &i.row()) {
                let _ = ch
                    .store
                    .session_update(&i.platform, &i.external_id, &sealed)
                    .await;
            }
            Some(new)
        }
        Err(e) => {
            tracing::warn!(user = %i.user, error = %e, "a linked person's session could not be refreshed");
            None
        }
    }
}

fn remember(ch: &Channels, event_id: &str) {
    if event_id.is_empty() {
        return;
    }
    let mut own = ch.own.lock().unwrap_or_else(|e| e.into_inner());
    own.push_back(event_id.to_owned());
    while own.len() > OWN_KEPT {
        own.pop_front();
    }
}

fn is_own(ch: &Channels, event_id: &str) -> bool {
    ch.own
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|e| e == event_id)
}

/// Writes into a room as the writer: joins first when needed (invited by the projection once it has its
/// role), waits for that invitation a while.
pub(crate) async fn write(
    ch: &Channels,
    w: &Writer,
    room: &str,
    kind: &str,
    content: &Value,
    txn: &str,
) -> Result<String, String> {
    let mut w = w.clone();
    let mut refreshed = false;
    for attempt in 0..JOIN_WAIT_SECS {
        let who = match &w {
            Writer::Person(_, s) => As::Person(&s.access_token),
            Writer::Guest(u) => As::Service(u),
        };
        match ch.hs.send(who, room, kind, content, txn).await {
            Ok(id) => {
                remember(ch, &id);
                return Ok(id);
            }
            Err(e) if e.is_unknown_token() && !refreshed => {
                refreshed = true;
                let Writer::Person(i, s) = &w else {
                    return Err(e.to_string());
                };
                match refresh(ch, i, s).await {
                    Some(new) => w = Writer::Person(i.clone(), new),
                    None => {
                        lost(ch, i).await;
                        return Err("the person's session ended".into());
                    }
                }
            }
            Err(e) if e.is_forbidden() => {
                // Not in the room yet: join (once invited).
                if ch.hs.join(who, room).await.is_err() {
                    if attempt == 0 {
                        tracing::info!(user = %w.user(), room, "waiting for the invitation into the room");
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(format!("{} is not let into the room", w.user()))
}

async fn redact(
    ch: &Channels,
    w: &Writer,
    room: &str,
    event_id: &str,
    txn: &str,
) -> Result<(), String> {
    let who = match w {
        Writer::Person(_, s) => As::Person(&s.access_token),
        Writer::Guest(u) => As::Service(u),
    };
    ch.hs
        .redact(who, room, event_id, txn)
        .await
        .map_err(|e| e.to_string())
}

/// The person signed the connector's device out (or the session ended): she is no longer linked.
async fn lost(ch: &Channels, i: &Identity) {
    tracing::warn!(user = %i.user, platform = %i.platform, "a linked session ended outside Stroma: the account is unlinked");
    let _ = ch.store.unbind(&i.platform, &i.external_id, None).await;
    if let Some(acc) = ch
        .accounts
        .values()
        .find(|a| a.adapter.platform() == i.platform)
    {
        let lang = said_last(ch, &i.platform, &i.external_id).unwrap_or(ch.cfg.language);
        direct(
            acc,
            &i.external_id,
            &text(ch, acc, Say::LinkFirst, lang, &[]),
        )
        .await;
    }
}

pub(crate) async fn room_of(ch: &Channels, node: &NodeKey) -> Option<String> {
    ch.node(node)
        .await
        .and_then(|n| n.hydration.room_id().map(|r| r.as_str().to_owned()))
}

#[allow(clippy::too_many_arguments)]
async fn place_message(
    ch: &Arc<Channels>,
    acc: &Account,
    place: &str,
    id: &str,
    author: &ExtUser,
    body: &str,
    _mentions: &[String],
    reply_to: Option<&str>,
    attachments: &[Attachment],
) -> Result<(), String> {
    // A place nobody linked: the connector copies nothing.
    let Some(link) = ch
        .store
        .live_link_at(&acc.id, place)
        .await
        .map_err(|e| e.to_string())?
    else {
        return Ok(());
    };
    if ch
        .store
        .map_by_external(&acc.id, place, id)
        .await
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Ok(());
    }
    let Some(room) = room_of(ch, &link.node).await else {
        tracing::info!(link = %link.id, "the linked node has no room yet: message not copied");
        return Ok(());
    };
    let Some(w) = writer(ch, acc, &link, author).await? else {
        return Ok(());
    };
    let called = render::calls_agent(body, &ch.cfg.agent_name, &ch.cfg.agent_commands);
    let (text_in, mentions) = match (&w, called) {
        (Writer::Person(..), true) => (
            body.to_owned(),
            ch.agent_of(&link.node)
                .map(|a| vec![a.as_str().to_owned()])
                .unwrap_or_default(),
        ),
        (Writer::Guest(_), true) => {
            // A guest calling the agent: the agent is not disturbed, the connector answers.
            direct(
                acc,
                &author.id,
                &text(ch, acc, Say::AgentNeedsLink, ch.cfg.language, &[]),
            )
            .await;
            (render::neutralize(body, &ch.cfg.agent_name), Vec::new())
        }
        (Writer::Guest(_), false) => (render::neutralize(body, &ch.cfg.agent_name), Vec::new()),
        (Writer::Person(..), false) => (body.to_owned(), Vec::new()),
    };
    let mut text_in = text_in;
    for a in attachments {
        text_in.push_str(&format!(
            "\n📎 {}: {}",
            if a.name.is_empty() { "file" } else { &a.name },
            a.url
        ));
    }
    let reply = match reply_to {
        Some(r) => ch
            .store
            .map_by_external(&acc.id, place, r)
            .await
            .ok()
            .flatten()
            .map(|m| m.event_id),
        None => None,
    };
    let content = render::matrix_content(
        &text_in,
        &mentions,
        reply.as_deref(),
        render::origin(&acc.id, Some(place), id, matches!(w, Writer::Guest(_))),
    );
    let txn = format!("ch-{}", hash(&format!("{}|{}|{}", acc.id, place, id)));
    let event_id = write(ch, &w, &room, "m.room.message", &content, &txn).await?;
    let agent_called = matches!(w, Writer::Person(..)) && !mentions.is_empty();
    ch.store
        .map_put(&Mapped {
            channel: acc.id.clone(),
            place: place.to_owned(),
            external_id: id.to_owned(),
            event_id,
            room_id: room.clone(),
            sender: w.user().as_str().to_owned(),
            at_ms: Channels::now_ms(),
        })
        .await
        .map_err(|e| e.to_string())?;
    // Taken in: read, and "writing…" while the agent answers.
    presence::read(ch, acc, Some(place), &author.id, id).await;
    if agent_called {
        presence::start(ch, acc, &room, Some(place), &author.id);
    }
    Ok(())
}

/// The person's own space where her private conversation with this channel goes (in the organisation
/// she chose, else the only one).
pub(crate) async fn private_node(
    ch: &Channels,
    acc: &Account,
    i: &Identity,
) -> Result<NodeKey, (Say, String)> {
    let Some(kind) = ch.private_kind_of(acc) else {
        return Err((Say::NoSpace, String::new()));
    };
    let mut mine = ch
        .queries
        .owned_of_kind(&i.user, kind)
        .await
        .unwrap_or_default();
    // Linked before her account had a kind of its own: her space of `[channels] private_kind` meanwhile.
    if mine.is_empty()
        && let Some(general) = ch.cfg.private_kind.as_deref()
        && general != kind
    {
        mine = ch
            .queries
            .owned_of_kind(&i.user, general)
            .await
            .unwrap_or_default();
    }
    let mut candidates = Vec::new();
    for k in mine {
        if !ch.archived(&k).await {
            candidates.push(k);
        }
    }
    if candidates.is_empty() {
        return Err((Say::NoSpace, String::new()));
    }
    if let Ok(Some(org)) = ch.store.org(&i.platform, &i.external_id).await {
        for k in &candidates {
            if ch.ancestors(k).await.contains(&org) || k == &org {
                return Ok(k.clone());
            }
        }
    }
    if candidates.len() == 1 {
        return Ok(candidates.remove(0));
    }
    let names = orgs_of(ch, &candidates)
        .await
        .into_iter()
        .map(|(_, n)| n)
        .collect::<Vec<_>>()
        .join(", ");
    Err((Say::OrgChoose, names))
}

/// The organisations (roots) above some nodes, with their names.
async fn orgs_of(ch: &Channels, nodes: &[NodeKey]) -> Vec<(NodeKey, String)> {
    let mut out: Vec<(NodeKey, String)> = Vec::new();
    for k in nodes {
        let mut n = match ch.node(k).await {
            Some(n) => n,
            None => continue,
        };
        for _ in 0..64 {
            let Some(p) = n.parents.first().cloned() else {
                break;
            };
            match ch.node(&p).await {
                Some(pn) => n = pn,
                None => break,
            }
        }
        if !out.iter().any(|(x, _)| x == &n.key) {
            out.push((n.key.clone(), n.name.clone()));
        }
    }
    out
}

async fn private_message(
    ch: &Arc<Channels>,
    acc: &Account,
    id: &str,
    author: &ExtUser,
    body: &str,
) -> Result<(), String> {
    if let Some(p) = commands::parse(body, &ch.cfg.prefix, true) {
        return command(ch, acc, None, author, &p, None).await;
    }
    let platform = acc.adapter.platform();
    let Some((i, _)) = ch
        .store
        .identity(platform, &author.id)
        .await
        .map_err(|e| e.to_string())?
    else {
        let lang = lang_for(ch, platform, &author.id, None, None).await;
        direct(acc, &author.id, &text(ch, acc, Say::LinkFirst, lang, &[])).await;
        return Ok(());
    };
    if ch
        .store
        .map_by_external(&acc.id, "", id)
        .await
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Ok(());
    }
    let node = match private_node(ch, acc, &i).await {
        Ok(n) => n,
        Err((what, list)) => {
            let lang = lang_for(ch, platform, &author.id, Some(&i), None).await;
            direct(
                acc,
                &author.id,
                &text(ch, acc, what, lang, &[("list", &list)]),
            )
            .await;
            return Ok(());
        }
    };
    let Some(room) = room_of(ch, &node).await else {
        return Ok(());
    };
    let Some(s) = session(ch, &i).await else {
        lost(ch, &i).await;
        return Ok(());
    };
    // A private conversation with the connector is a conversation with the agent: always called.
    let mentions: Vec<String> = ch
        .agent_of(&node)
        .map(|a| vec![a.as_str().to_owned()])
        .unwrap_or_default();
    let content = render::matrix_content(
        body,
        &mentions,
        None,
        render::origin(&acc.id, None, id, false),
    );
    let w = Writer::Person(i.clone(), s);
    ch.private_last
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(room.clone(), (acc.id.clone(), author.id.clone()));
    let event_id = write(
        ch,
        &w,
        &room,
        "m.room.message",
        &content,
        &format!("ch-{}", hash(&format!("{}||{}", acc.id, id))),
    )
    .await?;
    ch.store
        .map_put(&Mapped {
            channel: acc.id.clone(),
            place: String::new(),
            external_id: id.to_owned(),
            event_id,
            room_id: room.clone(),
            sender: i.user.as_str().to_owned(),
            at_ms: Channels::now_ms(),
        })
        .await
        .map_err(|e| e.to_string())?;
    // Taken in: read, and "writing…" while the agent answers.
    presence::read(ch, acc, None, &author.id, id).await;
    if !mentions.is_empty() {
        presence::start(ch, acc, &room, None, &author.id);
    }
    Ok(())
}

async fn command(
    ch: &Arc<Channels>,
    acc: &Account,
    place: Option<&str>,
    author: &ExtUser,
    p: &commands::Parsed,
    reply: Option<&str>,
) -> Result<(), String> {
    let platform = acc.adapter.platform().to_owned();
    let identity = ch
        .store
        .identity(&platform, &author.id)
        .await
        .map_err(|e| e.to_string())?
        .map(|(i, _)| i);
    let lang = lang_for(ch, &platform, &author.id, identity.as_ref(), Some(p.lang)).await;
    // Where to answer: the command's own answer (slash), else the place, else privately.
    let answer = |t: String| async move {
        match (reply, place) {
            (Some(r), _) => {
                if acc.adapter.answer(r, &t).await.is_err() {
                    direct(acc, &author.id, &t).await;
                }
            }
            (None, Some(pl)) => post(acc, pl, &t).await,
            (None, None) => direct(acc, &author.id, &t).await,
        }
    };
    match p.command {
        Command::Help => answer(text(ch, acc, Say::Help, lang, &[])).await,
        Command::Link => {
            // In a place of several people: never a link there; the person writes in private.
            if place.is_some() && ch.cfg.link_private_only {
                answer(text(ch, acc, Say::PrivateOnly, lang, &[])).await;
                return Ok(());
            }
            if let Some(i) = &identity {
                // Linked before her own space of the channel existed: made now, and welcomed there.
                if ch.cfg.private_space.is_some()
                    && let Some(kind) = ch.private_kind_of(acc)
                    && ch
                        .queries
                        .owned_of_kind(&i.user, kind)
                        .await
                        .unwrap_or_default()
                        .is_empty()
                    && let Some((space, agent)) =
                        own_space(ch, acc, i, &Actor::person(i.user.clone()), lang).await
                {
                    let what = if agent {
                        Say::Welcome
                    } else {
                        Say::WelcomeNoAgent
                    };
                    direct(
                        acc,
                        &author.id,
                        &text(
                            ch,
                            acc,
                            what,
                            lang,
                            &[("user", i.user.as_str()), ("space", &space)],
                        ),
                    )
                    .await;
                    return Ok(());
                }
                direct(
                    acc,
                    &author.id,
                    &text(
                        ch,
                        acc,
                        Say::AlreadyLinked,
                        lang,
                        &[("user", i.user.as_str())],
                    ),
                )
                .await;
                return Ok(());
            }
            let token = ch
                .token(
                    "link",
                    &acc.id,
                    json!({ "external_id": author.id, "name": author.name, "lang": lang }),
                    TOKEN_TTL_MS,
                )
                .await?;
            let url = ch.page("/_stroma/channels/link", ch.cfg.link_page.as_ref(), &token);
            direct(
                acc,
                &author.id,
                &text(ch, acc, Say::LinkHere, lang, &[("url", &url)]),
            )
            .await;
            if reply.is_some() {
                answer(text(ch, acc, Say::LinkHere, lang, &[("url", &url)])).await;
            }
        }
        Command::Unlink => {
            let Some(i) = identity else {
                answer(text(ch, acc, Say::NotLinked, lang, &[])).await;
                return Ok(());
            };
            let pipeline = ch.pipeline().ok_or("not started")?;
            let r = pipeline
                .call(CallRequest {
                    actor: Actor::person(i.user.clone()),
                    action: IDENTITY_UNBIND.into(),
                    input: json!({ "channel": acc.id, "external_id": i.external_id }),
                })
                .await;
            if let Err(f) = r {
                answer(text(
                    ch,
                    acc,
                    Say::Failed,
                    lang,
                    &[("why", &f.error.to_string())],
                ))
                .await;
            }
        }
        Command::Connect => {
            let Some(pl) = place else {
                answer(text(ch, acc, Say::Help, lang, &[])).await;
                return Ok(());
            };
            let Some(i) = identity else {
                answer(text(ch, acc, Say::LinkFirst, lang, &[])).await;
                return Ok(());
            };
            if let Some(l) = ch
                .store
                .live_link_at(&acc.id, pl)
                .await
                .map_err(|e| e.to_string())?
            {
                let name = ch.node(&l.node).await.map(|n| n.name).unwrap_or_default();
                answer(text(
                    ch,
                    acc,
                    Say::Connected,
                    lang,
                    &[("node", &name), ("user", l.created_by.as_str())],
                ))
                .await;
                return Ok(());
            }
            let token = ch
                .token(
                    "connect",
                    &acc.id,
                    json!({ "place": pl, "external_id": author.id, "user": i.user.as_str(), "lang": lang }),
                    TOKEN_TTL_MS,
                )
                .await?;
            let url = ch.page(
                "/_stroma/channels/connect",
                ch.cfg.connect_page.as_ref(),
                &token,
            );
            direct(
                acc,
                &author.id,
                &text(ch, acc, Say::ChooseHere, lang, &[("url", &url)]),
            )
            .await;
            answer(text(ch, acc, Say::ConnectSent, lang, &[])).await;
        }
        Command::Disconnect => {
            let Some(pl) = place else {
                answer(text(ch, acc, Say::Help, lang, &[])).await;
                return Ok(());
            };
            let Some(link) = ch
                .store
                .live_link_at(&acc.id, pl)
                .await
                .map_err(|e| e.to_string())?
            else {
                answer(text(ch, acc, Say::NotConnected, lang, &[])).await;
                return Ok(());
            };
            let Some(i) = identity else {
                answer(text(ch, acc, Say::LinkFirst, lang, &[])).await;
                return Ok(());
            };
            let pipeline = ch.pipeline().ok_or("not started")?;
            let r = pipeline
                .call(CallRequest {
                    actor: Actor::person(i.user.clone()),
                    action: CHANNEL_UNLINK.into(),
                    input: json!({ "node": link.node.as_str(), "channel": acc.id, "place": pl }),
                })
                .await;
            match r {
                Ok(CallOutcome::Done { .. }) => {}
                Ok(CallOutcome::Held { reason, .. }) => {
                    answer(text(ch, acc, Say::Failed, lang, &[("why", &reason)])).await
                }
                Err(f) => {
                    answer(text(
                        ch,
                        acc,
                        Say::Failed,
                        lang,
                        &[("why", &f.error.to_string())],
                    ))
                    .await
                }
            }
        }
        Command::Org => {
            let Some(i) = identity else {
                answer(text(ch, acc, Say::LinkFirst, lang, &[])).await;
                return Ok(());
            };
            let mine = match ch.private_kind_of(acc) {
                Some(k) => ch
                    .queries
                    .owned_of_kind(&i.user, k)
                    .await
                    .unwrap_or_default(),
                None => Vec::new(),
            };
            let orgs = orgs_of(ch, &mine).await;
            let list = orgs
                .iter()
                .map(|(_, n)| n.clone())
                .collect::<Vec<_>>()
                .join(", ");
            if p.args.is_empty() {
                answer(text(ch, acc, Say::OrgChoose, lang, &[("list", &list)])).await;
                return Ok(());
            }
            match orgs
                .iter()
                .find(|(k, n)| n.to_lowercase() == p.args || k.as_str() == p.args)
            {
                Some((k, n)) => {
                    ch.store
                        .org_set(&platform, &author.id, k)
                        .await
                        .map_err(|e| e.to_string())?;
                    answer(text(ch, acc, Say::OrgSet, lang, &[("node", n)])).await;
                }
                None => answer(text(ch, acc, Say::OrgUnknown, lang, &[("list", &list)])).await,
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- Matrix -> outside

/// An event of Stroma's inbox: a message, an edit, a reaction, a redaction or a membership change in the
/// room of a linked node.
pub async fn from_matrix(ch: &Arc<Channels>, ev: &Value) -> Result<(), String> {
    let kind = ev.get("type").and_then(Value::as_str).unwrap_or_default();
    if !matches!(
        kind,
        "m.room.message" | "m.reaction" | "m.room.redaction" | "m.room.member"
    ) && !crate::asks::POLL_STARTS.contains(&kind)
    {
        return Ok(());
    }
    let event_id = ev
        .get("event_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let sender = ev.get("sender").and_then(Value::as_str).unwrap_or_default();
    let Ok(room) = RoomId::parse(
        ev.get("room_id")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    ) else {
        return Ok(());
    };
    let node = {
        let mut tx = ch.graph.begin().await.map_err(|e| e.to_string())?;
        let n = tx.node_by_room(&room).await.map_err(|e| e.to_string())?;
        let _ = tx.rollback().await;
        n
    };
    let Some(node) = node else { return Ok(()) };
    let links: Vec<Link> = ch
        .store
        .live_links()
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|l| l.node == node.key)
        .collect();
    if links.is_empty() {
        return private_answer(ch, &node, &room, ev).await;
    }
    if kind == "m.room.member" {
        // Who sees a private place follows who is in the room (roles given or taken away).
        for l in &links {
            sync_acl(ch, l).await;
        }
        return Ok(());
    }
    // Never back where it came from: what the connector wrote, and Stroma's own words.
    let content = ev.get("content").cloned().unwrap_or(Value::Null);
    if is_own(ch, event_id)
        || sender == ch.cfg.stroma.as_str()
        || ch.is_guest(sender) && render::came_from(&content).is_some()
    {
        return Ok(());
    }
    let from = render::came_from(&content);
    let what = render::from_matrix(ev);
    // A message with buttons: its question and « answer A, B or C » (oz-confirmations).
    let choices = crate::asks::choices_of(ev);
    for l in links {
        if from.as_deref() == Some(l.channel.as_str()) {
            continue;
        }
        let Some(acc) = ch.account(&l.channel).cloned() else {
            continue;
        };
        if let Some((question, options)) = &choices {
            let author = author_of(ch, sender).await;
            crate::asks::put_choices(
                ch,
                &acc,
                Some(&l.place),
                None,
                &room,
                event_id,
                Some(author.name.as_str()),
                question,
                options.clone(),
            )
            .await;
            continue;
        }
        if let Err(e) = out_one(ch, &acc, &l, sender, event_id, room.as_str(), &what).await {
            tracing::warn!(link = %l.id, error = %e, "a message could not go outside");
        }
    }
    // The agent answered: "writing…" stops.
    if kind == "m.room.message" && ch.agent_of(&node.key).is_some_and(|a| a.as_str() == sender) {
        presence::stop(ch, room.as_str()).await;
    }
    Ok(())
}

/// The agent's answers in a person's own space (`private_kind`) go back to her private conversation with
/// the channel she last wrote from there: its last state once it stays unchanged a few seconds (Glia
/// edits its answer while it works; a direct message cannot be edited), prefixed with the agent's name.
async fn private_answer(
    ch: &Arc<Channels>,
    node: &stroma_graph::Node,
    room: &RoomId,
    ev: &Value,
) -> Result<(), String> {
    if !ch.is_private_kind(node.kind.as_str()) {
        return Ok(());
    }
    let sender = ev.get("sender").and_then(Value::as_str).unwrap_or_default();
    let event_id = ev
        .get("event_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    // A message with buttons from someone else than her (the agent, an application): the question and
    // « answer A, B or C » in her private conversation (oz-confirmations).
    if let Some((question, options)) = crate::asks::choices_of(ev)
        && !is_own(ch, &event_id)
        && let Some((acc, i)) = private_target(ch, room.as_str()).await
        && i.user.as_str() != sender
    {
        let author = author_of(ch, sender).await;
        crate::asks::put_choices(
            ch,
            &acc,
            None,
            Some(&i),
            room,
            &event_id,
            Some(author.name.as_str()),
            &question,
            options,
        )
        .await;
        presence::stop(ch, room.as_str()).await;
        return Ok(());
    }
    if ev.get("type").and_then(Value::as_str) != Some("m.room.message") {
        return Ok(());
    }
    if ch.agent_of(&node.key).map(|a| a.as_str().to_owned()) != Some(sender.to_owned()) {
        return mirror(ch, node, sender, &event_id, ev).await;
    }
    // The agent says it waits for her agreement: its question goes to her private conversation
    // instead (oz-confirmations); the message stays in the space, the trace.
    let content = ev.get("content").cloned().unwrap_or(Value::Null);
    if crate::asks::names_held_call(ch, &content) {
        if let FromMatrix::Edit { of, .. } = render::from_matrix(ev) {
            ch.quiet
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&of);
        }
        presence::stop(ch, room.as_str()).await;
        return Ok(());
    }
    let progress = passing(&content);
    match render::from_matrix(ev) {
        FromMatrix::Edit { of, body } => {
            if live_edit(ch, &of, body, progress).await {
                return Ok(());
            }
        }
        FromMatrix::Message { body, reply_to, .. } => {
            if let Some((acc, i)) = private_target(ch, room.as_str()).await
                && acc.adapter.caps().edit
                && acc.adapter.caps().direct_edit
            {
                let quote = quote_of(ch, &acc, reply_to.as_deref(), room.as_str()).await;
                live_start(
                    ch,
                    Live {
                        channel: acc.id.clone(),
                        to: i.external_id.clone(),
                        quote,
                        external_id: None,
                        sent_at_ms: 0,
                        edits: 0,
                        last: None,
                        pending: Some((body, progress)),
                        changed: std::time::Instant::now(),
                        flushing: true,
                        room: room.as_str().to_owned(),
                        sender: sender.to_owned(),
                        born: std::time::Instant::now(),
                    },
                    event_id,
                );
                return Ok(());
            }
        }
        _ => {}
    }
    let (key, body) = match render::from_matrix(ev) {
        FromMatrix::Message { body, .. } => (event_id, body),
        FromMatrix::Edit { of, body } => {
            if let Some(q) = ch
                .quiet
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&of)
            {
                q.body = body;
                q.at = std::time::Instant::now();
            }
            return Ok(());
        }
        _ => return Ok(()),
    };
    let author = author_of(ch, sender).await;
    ch.quiet.lock().unwrap_or_else(|e| e.into_inner()).insert(
        key.clone(),
        Quiet {
            body,
            at: std::time::Instant::now(),
        },
    );
    let (c, room) = (ch.clone(), room.as_str().to_owned());
    tokio::spawn(async move {
        let start = std::time::Instant::now();
        let q = loop {
            tokio::time::sleep(PRIVATE_QUIET).await;
            let mut m = c.quiet.lock().unwrap_or_else(|e| e.into_inner());
            match m.get(&key) {
                Some(q) if q.at.elapsed() >= PRIVATE_QUIET || start.elapsed() >= PRIVATE_FOLLOW => {
                    if let Some(q) = m.remove(&key) {
                        break q;
                    }
                    return;
                }
                Some(_) => {}
                None => return,
            }
        };
        // Where it goes, read once it is quiet (the person's own message is mapped by then).
        if let Err(e) = private_send(&c, &room, &author, &q.body).await {
            tracing::warn!(room, error = %e, "an answer could not go back in private");
        }
        presence::stop(&c, &room).await;
    });
    Ok(())
}

/// The outside ID of her message an answer quotes: the event it answers when it is one of her private
/// messages, else her last private message in that room.
async fn quote_of(
    ch: &Channels,
    acc: &Account,
    reply_to: Option<&str>,
    room: &str,
) -> Option<String> {
    if let Some(r) = reply_to
        && let Ok(Some(m)) = ch.store.map_by_event(&acc.id, r).await
        && m.place.is_empty()
    {
        return Some(m.external_id);
    }
    ch.store
        .map_last_private(room)
        .await
        .ok()
        .flatten()
        .filter(|m| m.channel == acc.id)
        .map(|m| m.external_id)
}

/// A new answer in private followed (its first state sent at once).
fn live_start(ch: &Arc<Channels>, live: Live, key: String) {
    {
        let mut m = ch.live.lock().unwrap_or_else(|e| e.into_inner());
        while m.len() >= LIVE_KEPT {
            let Some(old) = m.iter().min_by_key(|(_, l)| l.born).map(|(k, _)| k.clone()) else {
                break;
            };
            m.remove(&old);
        }
        m.insert(key.clone(), live);
    }
    tokio::spawn(flush(ch.clone(), key));
}

/// An edit of an answer in private: its new state waits for its turn (true), or the answer is not one
/// (false). After a restart the answer is found again in the store.
async fn live_edit(ch: &Arc<Channels>, of: &str, body: String, progress: bool) -> bool {
    let spawn = {
        let mut m = ch.live.lock().unwrap_or_else(|e| e.into_inner());
        m.get_mut(of).map(|l| {
            l.pending = Some((body.clone(), progress));
            l.changed = std::time::Instant::now();
            !std::mem::replace(&mut l.flushing, true)
        })
    };
    match spawn {
        Some(true) => {
            tokio::spawn(flush(ch.clone(), of.to_owned()));
            return true;
        }
        Some(false) => return true,
        None => {}
    }
    for acc in ch.accounts.values() {
        let caps = acc.adapter.caps();
        if !(caps.edit && caps.direct_edit) {
            continue;
        }
        let Ok(Some(m)) = ch.store.map_by_event(&acc.id, of).await else {
            continue;
        };
        let Some((to, quote)) = live_of_place(&m.place) else {
            continue;
        };
        live_start(
            ch,
            Live {
                channel: acc.id.clone(),
                to,
                quote,
                external_id: Some(m.external_id),
                sent_at_ms: m.at_ms,
                // How many edits it had is not kept: half of them taken, to stay within the bound.
                edits: caps.edit_max / 2,
                last: None,
                pending: Some((body, progress)),
                changed: std::time::Instant::now(),
                flushing: true,
                room: m.room_id,
                sender: m.sender,
                born: std::time::Instant::now(),
            },
            of.to_owned(),
        );
        return true;
    }
    false
}

/// Sends the states of an answer in private as they come: the first one as a new message answering
/// hers, then edits, `EDIT_GAP` apart at least (the states between grouped: only the last goes). A
/// passing state never takes the last edit allowed; the end does. When no edit is left, the edit is
/// refused or too late, the end goes as a new message answering hers, once it stops changing.
async fn flush(ch: Arc<Channels>, key: String) {
    loop {
        let wait = {
            let m = ch.live.lock().unwrap_or_else(|e| e.into_inner());
            let Some(l) = m.get(&key) else { return };
            l.last
                .map(|t| EDIT_GAP.saturating_sub(t.elapsed()))
                .unwrap_or_default()
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        let (l, body, progress) = {
            let mut m = ch.live.lock().unwrap_or_else(|e| e.into_inner());
            let Some(l) = m.get_mut(&key) else { return };
            match l.pending.take() {
                Some((b, p)) => (l.clone(), b, p),
                None => {
                    l.flushing = false;
                    return;
                }
            }
        };
        let Some(acc) = ch.account(&l.channel).cloned() else {
            return;
        };
        let caps = acc.adapter.caps();
        // Her private conversation is with the agent: its answers go without its name before them.
        let parts = render::outgoing_text(&caps, None, &body);
        let msg = Outgoing {
            text: parts.first().cloned().unwrap_or_default(),
            reply_to: l.quote.clone(),
            ..Outgoing::default()
        };
        let mut new_message = l.external_id.is_none();
        if let Some(id) = &l.external_id {
            let left = |n: u32| caps.edit_max == 0 || l.edits + n <= caps.edit_max;
            if progress && !left(2) {
                continue; // a passing state: the last edit is kept for the end
            }
            if !left(1) || !caps.can_edit(Channels::now_ms() - l.sent_at_ms) {
                // No edit left: the end goes as a new message once it stops changing.
                let quiet = l.changed.elapsed();
                if quiet < PRIVATE_QUIET {
                    {
                        let mut m = ch.live.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(x) = m.get_mut(&key)
                            && x.pending.is_none()
                        {
                            x.pending = Some((body, progress));
                        }
                    }
                    tokio::time::sleep(PRIVATE_QUIET - quiet).await;
                    continue;
                }
                new_message = true;
            } else if let Err(e) = acc.adapter.direct_edit(&l.to, id, &msg).await {
                tracing::warn!(channel = %acc.id, error = %e, "an answer in private could not be edited: sent again");
                new_message = true;
            }
        }
        let mut sent = None;
        if new_message {
            match acc.adapter.direct_reply(&l.to, &msg).await {
                Ok(id) => sent = Some(id),
                Err(e) => {
                    tracing::warn!(channel = %acc.id, error = %e, "an answer could not go back in private");
                }
            }
        }
        if !progress {
            // A long end: what does not fit goes after it.
            for part in parts.iter().skip(1) {
                direct(&acc, &l.to, part).await;
            }
            presence::stop(&ch, &l.room).await;
        }
        let now = Channels::now_ms();
        if let Some(Some(id)) = &sent {
            let _ = ch
                .store
                .map_put(&Mapped {
                    channel: acc.id.clone(),
                    place: live_place(&l.to, l.quote.as_deref()),
                    external_id: id.clone(),
                    event_id: key.clone(),
                    room_id: l.room.clone(),
                    sender: l.sender.clone(),
                    at_ms: now,
                })
                .await;
        }
        let mut m = ch.live.lock().unwrap_or_else(|e| e.into_inner());
        let Some(x) = m.get_mut(&key) else { return };
        x.last = Some(std::time::Instant::now());
        match sent {
            Some(id) => {
                x.external_id = id;
                x.sent_at_ms = now;
                x.edits = 0;
            }
            None if !new_message => x.edits += 1,
            None => {}
        }
    }
}

/// What a person writes from an application in her own space of a channel (an account's own
/// `private_kind`) goes back to her private conversation with that channel, prefixed (`from_app`):
/// never what the connector wrote there itself (no loop), never an edit.
async fn mirror(
    ch: &Arc<Channels>,
    node: &stroma_graph::Node,
    sender: &str,
    event_id: &str,
    ev: &Value,
) -> Result<(), String> {
    if !ch.cfg.private_mirror
        || is_own(ch, event_id)
        || sender == ch.cfg.stroma.as_str()
        || ch.is_guest(sender)
    {
        return Ok(());
    }
    let content = ev.get("content").cloned().unwrap_or(Value::Null);
    if render::came_from(&content).is_some() {
        return Ok(());
    }
    let FromMatrix::Message { body, .. } = render::from_matrix(ev) else {
        return Ok(());
    };
    if body.trim().is_empty() {
        return Ok(());
    }
    let Ok(person) = UserId::parse(sender) else {
        return Ok(());
    };
    let kind = node.kind.as_str();
    let accounts: Vec<Account> = ch
        .accounts
        .values()
        .filter(|a| a.private_kind.as_deref() == Some(kind))
        .cloned()
        .collect();
    if accounts.is_empty() {
        return Ok(());
    }
    // Her own space only (a space of that kind someone else owns is not her conversation).
    if !ch
        .queries
        .owned_of_kind(&person, kind)
        .await
        .unwrap_or_default()
        .contains(&node.key)
    {
        return Ok(());
    }
    let identities = ch.store.identities_of(&person).await.unwrap_or_default();
    let mut done: Vec<String> = Vec::new();
    for acc in accounts {
        let platform = acc.adapter.platform().to_owned();
        let Some(i) = identities.iter().find(|i| i.platform == platform) else {
            continue;
        };
        // One copy per outside account, whatever the number of accounts of the service.
        if done.contains(&i.external_id) {
            continue;
        }
        done.push(i.external_id.clone());
        let lang = lang_for(ch, &platform, &i.external_id, Some(i), None).await;
        let t = text(ch, &acc, Say::FromApp, lang, &[]).replace("{body}", &body);
        for part in render::split(&t, acc.adapter.caps().max_len.max(16)) {
            direct(&acc, &i.external_id, &part).await;
        }
    }
    Ok(())
}

/// The account and the person whose private conversation last wrote into this room.
async fn private_target(ch: &Channels, room: &str) -> Option<(Account, Identity)> {
    let known = ch
        .private_last
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(room)
        .cloned();
    let (channel, to) = match known {
        Some(k) => k,
        None => {
            let last = ch.store.map_last_private(room).await.ok()??;
            let acc = ch.account(&last.channel)?;
            let person = UserId::parse(&last.sender).ok()?;
            let i = ch
                .store
                .identities_of(&person)
                .await
                .unwrap_or_default()
                .into_iter()
                .find(|i| i.platform == acc.adapter.platform())?;
            (last.channel.clone(), i.external_id)
        }
    };
    let acc = ch.account(&channel).cloned()?;
    let (i, _) = ch
        .store
        .identity(acc.adapter.platform(), &to)
        .await
        .ok()??;
    Some((acc, i))
}

/// Sends an answer to the person whose private conversation last wrote into this room.
async fn private_send(
    ch: &Channels,
    room: &str,
    author: &ExtUser,
    body: &str,
) -> Result<(), String> {
    let known = ch
        .private_last
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(room)
        .cloned();
    if let Some((channel, to)) = known
        && let Some(acc) = ch.account(&channel).cloned()
    {
        let caps = acc.adapter.caps();
        for t in render::outgoing_text(&caps, Some(author.name.as_str()), body) {
            direct(&acc, &to, &t).await;
        }
        return Ok(());
    }
    // After a restart: the last private message mapped there, and the person's account on that service.
    let Some(last) = ch
        .store
        .map_last_private(room)
        .await
        .map_err(|e| e.to_string())?
    else {
        return Ok(());
    };
    let Some(acc) = ch.account(&last.channel).cloned() else {
        return Ok(());
    };
    let person = UserId::parse(&last.sender).map_err(|e| e.to_string())?;
    let Some(to) = ch
        .store
        .identities_of(&person)
        .await
        .unwrap_or_default()
        .into_iter()
        .find(|i| i.platform == acc.adapter.platform())
        .map(|i| i.external_id)
    else {
        return Ok(());
    };
    let caps = acc.adapter.caps();
    for t in render::outgoing_text(&caps, Some(author.name.as_str()), body) {
        direct(&acc, &to, &t).await;
    }
    Ok(())
}

async fn author_of(ch: &Channels, sender: &str) -> ExtUser {
    let name = match UserId::parse(sender) {
        Ok(u) => ch
            .hs
            .display_name(&u, &ch.cfg.stroma)
            .await
            .unwrap_or_else(|| u.localpart().to_owned()),
        Err(_) => sender.to_owned(),
    };
    ExtUser {
        id: sender.to_owned(),
        name,
        avatar: None,
    }
}

async fn out_one(
    ch: &Arc<Channels>,
    acc: &Account,
    l: &Link,
    sender: &str,
    event_id: &str,
    room: &str,
    what: &FromMatrix,
) -> Result<(), String> {
    let caps = acc.adapter.caps();
    match what {
        FromMatrix::Message {
            body,
            reply_to,
            mentions,
        } => {
            let author = author_of(ch, sender).await;
            let mut ext_mentions = Vec::new();
            for m in mentions {
                if let Ok(u) = UserId::parse(m) {
                    for i in ch.store.identities_of(&u).await.unwrap_or_default() {
                        if i.platform == acc.adapter.platform() {
                            ext_mentions.push(i.external_id);
                        }
                    }
                }
            }
            let reply = match reply_to {
                Some(r) => ch
                    .store
                    .map_by_event(&acc.id, r)
                    .await
                    .ok()
                    .flatten()
                    .map(|m| m.external_id),
                None => None,
            };
            if caps.edit {
                send_out(
                    ch,
                    acc,
                    l,
                    &author,
                    body,
                    ext_mentions,
                    reply,
                    event_id,
                    room,
                    sender,
                )
                .await
            } else {
                // Without edits: wait for the message's edits, send its last state once.
                ch.waiting.lock().unwrap_or_else(|e| e.into_inner()).insert(
                    format!("{}|{}", acc.id, event_id),
                    Waiting { body: body.clone() },
                );
                let (c, a, link, ev, rm, snd) = (
                    ch.clone(),
                    acc.clone(),
                    l.clone(),
                    event_id.to_owned(),
                    room.to_owned(),
                    sender.to_owned(),
                );
                let wait = Duration::from_millis(caps.coalesce_ms);
                tokio::spawn(async move {
                    tokio::time::sleep(wait).await;
                    let last = c
                        .waiting
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&format!("{}|{}", a.id, ev));
                    if let Some(w) = last
                        && let Err(e) = send_out(
                            &c,
                            &a,
                            &link,
                            &author,
                            &w.body,
                            ext_mentions,
                            reply,
                            &ev,
                            &rm,
                            &snd,
                        )
                        .await
                    {
                        tracing::warn!(link = %link.id, error = %e, "a message could not go outside");
                    }
                });
                Ok(())
            }
        }
        FromMatrix::Edit { of, body } => {
            if let Some(w) = ch
                .waiting
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&format!("{}|{}", acc.id, of))
            {
                w.body = body.clone();
                return Ok(());
            }
            let Some(m) = ch
                .store
                .map_by_event(&acc.id, of)
                .await
                .map_err(|e| e.to_string())?
            else {
                return Ok(());
            };
            let author = author_of(ch, sender).await;
            let texts = render::outgoing_text(
                &caps,
                (!caps.impersonate).then_some(author.name.as_str()),
                body,
            );
            if caps.can_edit(Channels::now_ms() - m.at_ms) {
                let msg = Outgoing {
                    text: texts.first().cloned().unwrap_or_default(),
                    as_user: caps.impersonate.then(|| author.clone()),
                    ..Outgoing::default()
                };
                acc.adapter
                    .edit(&l.place, &m.external_id, &msg)
                    .await
                    .map_err(|e| e.to_string())
            } else {
                let msg = Outgoing {
                    text: format!("* {}", texts.first().cloned().unwrap_or_default()),
                    as_user: caps.impersonate.then_some(author),
                    ..Outgoing::default()
                };
                acc.adapter
                    .send(&l.place, &msg)
                    .await
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            }
        }
        FromMatrix::Reaction { of, key } => {
            let Some(m) = ch
                .store
                .map_by_event(&acc.id, of)
                .await
                .map_err(|e| e.to_string())?
            else {
                return Ok(());
            };
            acc.adapter
                .react(&l.place, &m.external_id, key)
                .await
                .map_err(|e| e.to_string())
        }
        FromMatrix::Redaction { of } => {
            ch.waiting
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&format!("{}|{}", acc.id, of));
            let Some(m) = ch
                .store
                .map_by_event(&acc.id, of)
                .await
                .map_err(|e| e.to_string())?
            else {
                return Ok(());
            };
            acc.adapter
                .delete(&l.place, &m.external_id)
                .await
                .map_err(|e| e.to_string())
        }
        FromMatrix::Other => Ok(()),
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_out(
    ch: &Channels,
    acc: &Account,
    l: &Link,
    author: &ExtUser,
    body: &str,
    mentions: Vec<String>,
    reply: Option<String>,
    event_id: &str,
    room: &str,
    sender: &str,
) -> Result<(), String> {
    let caps = acc.adapter.caps();
    let texts = render::outgoing_text(
        &caps,
        (!caps.impersonate).then_some(author.name.as_str()),
        body,
    );
    let mut first: Option<String> = None;
    for (n, t) in texts.into_iter().enumerate() {
        let msg = Outgoing {
            text: t,
            as_user: caps.impersonate.then(|| author.clone()),
            mentions: if n == 0 { mentions.clone() } else { Vec::new() },
            reply_to: if n == 0 { reply.clone() } else { None },
            attachments: Vec::new(),
        };
        let id = acc
            .adapter
            .send(&l.place, &msg)
            .await
            .map_err(|e| e.to_string())?;
        first.get_or_insert(id);
    }
    if let Some(ext) = first {
        ch.store
            .map_put(&Mapped {
                channel: acc.id.clone(),
                place: l.place.clone(),
                external_id: ext,
                event_id: event_id.to_owned(),
                room_id: room.to_owned(),
                sender: sender.to_owned(),
                at_ms: Channels::now_ms(),
            })
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

// ---------------------------------------------------------------- after the actions

/// Who may see a private place created by the connector: the outside accounts linked to the people of
/// the node's room (members and invited), recomputed on every change of roles or links.
pub async fn sync_acl(ch: &Channels, l: &Link) {
    let Some(acc) = ch.account(&l.channel) else {
        return;
    };
    let caps = acc.adapter.caps();
    if !(l.created_place && caps.place_acl) {
        return;
    }
    if ch
        .queries
        .visibility(&l.node)
        .await
        .ok()
        .flatten()
        .as_deref()
        == Some("public")
    {
        return;
    }
    let Ok(audience) = ch.access.audience(&l.node).await else {
        return;
    };
    let mut people: Vec<UserId> = audience.members.iter().cloned().collect();
    people.extend(audience.to_invite().iter().cloned());
    let on = ch
        .store
        .identities_on(acc.adapter.platform())
        .await
        .unwrap_or_default();
    let mut allowed: Vec<String> = on
        .into_iter()
        .filter(|i| people.contains(&i.user))
        .map(|i| i.external_id)
        .collect();
    allowed.sort();
    allowed.dedup();
    if let Err(e) = acc.adapter.set_acl(&l.place, &allowed).await {
        tracing::warn!(link = %l.id, error = %e, "who sees the private place could not be set");
    }
}

pub(crate) async fn notice(ch: &Channels, node: &NodeKey, body: &str) {
    if let Some(room) = room_of(ch, node).await {
        let mut content = json!({ "msgtype": "m.notice", "body": body });
        content[render::origin_key()] = json!({ "channel": "", "id": "stroma" });
        let txn = format!(
            "chn-{}",
            hash(&format!("{room}{body}{}", Channels::now_ms()))
        );
        match ch
            .hs
            .send(
                As::Service(&ch.cfg.stroma),
                &room,
                "m.room.message",
                &content,
                &txn,
            )
            .await
        {
            Ok(id) => remember(ch, &id),
            Err(e) => {
                tracing::warn!(error = %e, "a notice of channels could not be written in the room")
            }
        }
    }
}

pub async fn after_link(ch: Arc<Channels>, l: Link, by: UserId) {
    let Some(acc) = ch.account(&l.channel).cloned() else {
        return;
    };
    let node = ch
        .node(&l.node)
        .await
        .map(|n| n.name)
        .unwrap_or_else(|| l.node.as_str().to_owned());
    let by_name = ch
        .hs
        .display_name(&by, &ch.cfg.stroma)
        .await
        .unwrap_or_else(|| by.as_str().to_owned());
    let lang = ch.cfg.language;
    post(
        &acc,
        &l.place,
        &text(
            &ch,
            &acc,
            Say::Connected,
            lang,
            &[("node", &node), ("user", &by_name)],
        ),
    )
    .await;
    let _ = acc
        .adapter
        .describe(&l.place, &format!("{node} — {}", ch.cfg.public_url))
        .await;
    let place = if l.place_name.is_empty() {
        l.place.clone()
    } else {
        l.place_name.clone()
    };
    notice(
        &ch,
        &l.node,
        &match ch.cfg.language {
            crate::commands::Lang::Fr => format!(
                "Cet espace est maintenant relié à {place} sur {}, par {by_name}.",
                acc.adapter.label()
            ),
            crate::commands::Lang::En => format!(
                "This space is now connected to {place} on {}, by {by_name}.",
                acc.adapter.label()
            ),
        },
    )
    .await;
    sync_acl(&ch, &l).await;
}

pub async fn after_unlink(ch: Arc<Channels>, l: Link, by: UserId, archived: bool) {
    let Some(acc) = ch.account(&l.channel).cloned() else {
        return;
    };
    let node = ch
        .node(&l.node)
        .await
        .map(|n| n.name)
        .unwrap_or_else(|| l.node.as_str().to_owned());
    let lang = ch.cfg.language;
    let what = if archived {
        Say::Archived
    } else {
        Say::Disconnected
    };
    post(
        &acc,
        &l.place,
        &text(&ch, &acc, what, lang, &[("node", &node)]),
    )
    .await;
    let place = if l.place_name.is_empty() {
        l.place.clone()
    } else {
        l.place_name.clone()
    };
    if !archived {
        let by_name = ch
            .hs
            .display_name(&by, &ch.cfg.stroma)
            .await
            .unwrap_or_else(|| by.as_str().to_owned());
        notice(
            &ch,
            &l.node,
            &match lang {
                crate::commands::Lang::Fr => format!(
                    "Cet espace n'est plus relié à {place} sur {} ({by_name}).",
                    acc.adapter.label()
                ),
                crate::commands::Lang::En => format!(
                    "This space is no longer connected to {place} on {} ({by_name}).",
                    acc.adapter.label()
                ),
            },
        )
        .await;
    }
    // A place the connector made is kept read-only in the archives; another one is left.
    let r = if l.created_place && archived {
        match acc.adapter.archive_place(&l.place, l.host.as_deref()).await {
            Ok(()) => Ok(()),
            Err(_) => acc.adapter.leave(&l.place).await,
        }
    } else {
        acc.adapter.leave(&l.place).await
    };
    if let Err(e) = r {
        tracing::warn!(link = %l.id, error = %e, "the connector could not leave the place");
    }
}

/// After a linking: the person's own space of the channel (`[channels.private_space]`), then the
/// welcome in private, in her language. `by`: who linked, as the linking was checked (her device): the
/// space is made by her, and the agent let in as her application would.
pub async fn after_bind(ch: Arc<Channels>, account: String, i: Identity, by: Actor) {
    let Some(acc) = ch.account(&account).cloned() else {
        return;
    };
    let lang = lang_for(&ch, &i.platform, &i.external_id, Some(&i), None).await;
    let made = if ch.cfg.private_space.is_some() {
        own_space(&ch, &acc, &i, &by, lang).await
    } else {
        None
    };
    let t = match &made {
        Some((space, agent)) => text(
            &ch,
            &acc,
            if *agent {
                Say::Welcome
            } else {
                Say::WelcomeNoAgent
            },
            lang,
            &[("user", i.user.as_str()), ("space", space)],
        ),
        None => text(&ch, &acc, Say::Linked, lang, &[("user", i.user.as_str())]),
    };
    direct(&acc, &i.external_id, &t).await;
    resync_platform(&ch, acc.adapter.platform()).await;
}

/// Is the node's own agent present there (`[channels.private_space] agent_permission`)?
async fn agent_present(ch: &Channels, node: &NodeKey, permission: &str) -> bool {
    let Some(agent) = ch.agent_of(node) else {
        return false;
    };
    ch.access
        .explain(&agent, permission, node)
        .await
        .is_ok_and(|e| e.allowed)
}

/// A call of the write path as who linked; the key of the node it made.
async fn call_as(ch: &Channels, by: &Actor, action: &str, input: Value) -> Option<NodeKey> {
    let p = ch.pipeline()?;
    match p
        .call(CallRequest {
            actor: by.clone(),
            action: action.into(),
            input,
        })
        .await
    {
        Ok(CallOutcome::Done { node, .. }) => node.map(|n| n.key),
        Ok(CallOutcome::Held { reason, .. }) => {
            tracing::info!(action, reason, "a call of the linking waits");
            None
        }
        Err(f) => {
            tracing::warn!(action, error = %f.error, "a call of the linking was not done");
            None
        }
    }
}

/// Lets the node's own agent in (its role), as an application does for every space it makes.
async fn let_agent_in(ch: &Channels, by: &Actor, node: &NodeKey, role: &str) {
    let Some(agent) = ch.agent_of(node) else {
        return;
    };
    let Some(p) = ch.pipeline() else {
        return;
    };
    let r = p
        .call(CallRequest {
            actor: by.clone(),
            action: "role.grant".into(),
            input: json!({ "node": node.as_str(), "user": agent.as_str(), "role": role }),
        })
        .await;
    match r {
        Ok(CallOutcome::Done { .. }) => {
            tracing::info!(node = %node, agent = %agent, "the agent of the person's own space let in")
        }
        Ok(CallOutcome::Held { reason, .. }) => {
            tracing::info!(node = %node, reason, "the agent of the person's own space waits")
        }
        Err(f) => {
            tracing::warn!(node = %node, error = %f.error, "the agent of the person's own space not let in")
        }
    }
}

/// The first of these nodes that is not archived.
async fn alive(ch: &Channels, keys: Vec<NodeKey>) -> Option<NodeKey> {
    for k in keys {
        if !ch.archived(&k).await {
            return Some(k);
        }
    }
    None
}

/// The person's own space of this channel: hers if she has one (a linking again never makes a second),
/// else made under her own node of `parent_kind` (made first when she has none). Its name, and whether
/// the agent is present there.
async fn own_space(
    ch: &Channels,
    acc: &Account,
    i: &Identity,
    by: &Actor,
    lang: Lang,
) -> Option<(String, bool)> {
    let ps = ch.cfg.private_space.as_ref()?;
    let kind = ch.private_kind_of(acc)?.to_owned();
    let mine = ch
        .queries
        .owned_of_kind(&i.user, &kind)
        .await
        .unwrap_or_default();
    if let Some(k) = alive(ch, mine).await {
        let name = ch.node(&k).await.map(|n| n.name).unwrap_or_default();
        return Some((name, agent_present(ch, &k, &ps.agent_permission).await));
    }
    let name = acc.adapter.label().to_owned();
    let mut input = json!({ "name": name, "kind": kind });
    // Its agent comes in where the parent's is present (as an application gives it), or at the top.
    let mut agent = true;
    if let Some(pk) = &ps.parent_kind {
        let theirs = ch
            .queries
            .owned_of_kind(&i.user, pk)
            .await
            .unwrap_or_default();
        let parent = match alive(ch, theirs).await {
            Some(p) => {
                agent = agent_present(ch, &p, &ps.agent_permission).await;
                p
            }
            None => {
                let pname = ps
                    .parent_name
                    .get(lang.as_str())
                    .or_else(|| ps.parent_name.values().next())
                    .cloned()
                    .unwrap_or_else(|| pk.clone());
                let p =
                    call_as(ch, by, "space.create", json!({ "name": pname, "kind": pk })).await?;
                tracing::info!(user = %i.user, node = %p, "the person's own node made at her linking");
                let_agent_in(ch, by, &p, &ps.agent_role).await;
                p
            }
        };
        input["parent"] = json!(parent.as_str());
    }
    let k = call_as(ch, by, "space.create", input).await?;
    tracing::info!(user = %i.user, node = %k, channel = %acc.id, "the person's own space of the channel made at her linking");
    if agent {
        let_agent_in(ch, by, &k, &ps.agent_role).await;
    }
    let present = agent_present(ch, &k, &ps.agent_permission).await;
    Some((name, present))
}

/// People linked before their own space of a channel existed (`[channels.private_space] backfill`):
/// each gets it, made as at a linking (by her, under her own node of `parent_kind`), and a word in
/// private. Only who has no space of that kind at all (an archived one counts: never a second); the
/// number made.
pub async fn backfill(ch: &Arc<Channels>) -> usize {
    let Some(ps) = ch.cfg.private_space.as_ref() else {
        return 0;
    };
    if !ps.backfill {
        return 0;
    }
    let mut made = 0;
    let accounts: Vec<Account> = ch.accounts.values().cloned().collect();
    for acc in accounts {
        let Some(kind) = ch.private_kind_of(&acc).map(str::to_owned) else {
            continue;
        };
        let platform = acc.adapter.platform().to_owned();
        let people = match ch.store.identities_on(&platform).await {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(channel = %acc.id, error = %e, "backfill: identities not read");
                continue;
            }
        };
        for i in people {
            let has = ch.queries.ever_owned_of_kind(&i.user, &kind).await;
            match has {
                Ok(true) => continue,
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(user = %i.user, error = %e, "backfill: her spaces not read");
                    continue;
                }
            }
            let lang = lang_for(ch, &platform, &i.external_id, Some(&i), None).await;
            let by = Actor::person(i.user.clone());
            let Some((space, agent)) = own_space(ch, &acc, &i, &by, lang).await else {
                tracing::warn!(user = %i.user, channel = %acc.id, "backfill: her own space of the channel not made");
                continue;
            };
            made += 1;
            tracing::info!(user = %i.user, channel = %acc.id, agent, "backfill: her own space of the channel made");
            let what = if agent {
                Say::SpaceReady
            } else {
                Say::SpaceReadyNoAgent
            };
            direct(
                &acc,
                &i.external_id,
                &text(
                    ch,
                    &acc,
                    what,
                    lang,
                    &[("user", i.user.as_str()), ("space", &space)],
                ),
            )
            .await;
        }
    }
    made
}

pub async fn after_unbind(ch: Arc<Channels>, account: String, i: Identity) {
    let Some(acc) = ch.account(&account).cloned() else {
        return;
    };
    direct(
        &acc,
        &i.external_id,
        &text(&ch, &acc, Say::Unlinked, ch.cfg.language, &[]),
    )
    .await;
    resync_platform(&ch, acc.adapter.platform()).await;
}

async fn resync_platform(ch: &Channels, platform: &str) {
    for l in ch.store.live_links().await.unwrap_or_default() {
        if ch
            .account(&l.channel)
            .is_some_and(|a| a.adapter.platform() == platform)
        {
            sync_acl(ch, &l).await;
        }
    }
}
