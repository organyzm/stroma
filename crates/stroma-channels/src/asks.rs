// SPDX-License-Identifier: AGPL-3.0-or-later
//! Questions in the outside service (oz-confirmations).
//!
//! - **A call held for a linked person** (it waits for her, `by: self`, or for one of a list she is
//!   in) is put to her in her private conversation with the channel: the request in a sentence, then
//!   how to answer. At the level `server` (the model's `confirm: server`) her answer decides it: « oui »
//!   / « non » (« yes », « no », « ok »…), or 👍 / 👎 in reaction to the question; the connector sends
//!   `approval.decide` for her, the core checks it again (her session is enough at that level only).
//!   At the level `device`, the question says where to decide (the application, from her device) and
//!   an answer here is refused with that sentence. What she asked herself from an application is not
//!   repeated (she is there).
//! - **A message with buttons** (a poll, or a message carrying `<EVENT_NS>.choices`) in a linked place
//!   or in her own space of the channel becomes the question, then « Réponds A, B ou C » (the buttons'
//!   labels); an answer that matches a choice within the window is the click (her poll response, or her
//!   reply naming the choice), anything else is an ordinary message (for the agent).
//! - Several questions open: a bare answer goes to the last one; quoting (replying to) a question
//!   answers that one. 👍 / 👎 count on a question about a held call only.
//! - Her own space of the channel keeps the trace: the question asked, and her answer.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use stroma_actions::{CallOutcome, CallRequest};
use stroma_graph::ports::held::{Approver, HeldCall, HeldState, Level};
use stroma_graph::{Actor, NodeKey, RoomId, UserId};

use crate::commands::{Lang, Say};
use crate::connector::{self, Writer};
use crate::matrix::hash;
use crate::model::ExtUser;
use crate::render;
use crate::store::{Ask, Identity};
use crate::{Account, Channels};

/// How often held calls are looked at.
pub const ASK_TICK: Duration = Duration::from_secs(5);
/// Held calls older than this when the connector starts are not put (no flood at a restart).
const ASK_BEFORE_START_MS: i64 = 10 * 60 * 1000;
const SCAN: u32 = 500;

/// The poll types (unstable MSC3381 and stable).
pub const POLL_STARTS: [&str; 2] = ["org.matrix.msc3381.poll.start", "m.poll.start"];
const POLL_RESPONSE: &str = "org.matrix.msc3381.poll.response";

/// The key of a message's choices (`{options: [{label, value}]}`): a reply names the chosen one.
pub fn choices_key() -> String {
    format!("{}.choices", stroma_graph::ns::EVENT_NS)
}

/// Puts the held calls to the linked people they wait for, every [`ASK_TICK`].
pub async fn watch(ch: Arc<Channels>) {
    if !ch.cfg.asks.enabled {
        return;
    }
    let since = Channels::now_ms() - ASK_BEFORE_START_MS;
    loop {
        tick(&ch, since).await;
        tokio::time::sleep(ASK_TICK).await;
    }
}

/// The people a held call waits for, by name.
fn waits_for(h: &HeldCall) -> Vec<UserId> {
    match &h.by {
        Approver::User(u) => vec![u.clone()],
        Approver::Users(l) => l.clone(),
        Approver::Permission(_) => Vec::new(),
    }
}

/// One pass: new questions, and the questions whose call was decided elsewhere closed. How many asked.
pub async fn tick(ch: &Arc<Channels>, since_ms: i64) -> usize {
    let Some(p) = ch.pipeline() else { return 0 };
    // Only the calls of the window (held, so changed, since then): never the oldest 500 of a long history.
    let pending = match p.held_calls(&[HeldState::Pending], since_ms, SCAN).await {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!(error = %e, "channels: held calls not read");
            return 0;
        }
    };
    let mut asked = 0;
    for h in pending.iter().filter(|h| h.held_at_ms >= since_ms) {
        for u in waits_for(h) {
            // Her own call from an application (a device-only action asked with a session): she is there.
            if h.actor.user == u && h.actor.agent.is_none() && !h.actor.is_agent() {
                continue;
            }
            // Her most recent account on each service (one linked again, an older one may stay).
            let mut ids = ch.store.identities_of(&u).await.unwrap_or_default();
            ids.sort_by(|a, b| b.created_at_ms.cmp(&a.created_at_ms));
            let mut platforms: Vec<String> = Vec::new();
            for i in ids {
                if platforms.contains(&i.platform) {
                    continue;
                }
                let Some(acc) = ch
                    .accounts
                    .values()
                    .find(|a| a.adapter.platform() == i.platform)
                    .cloned()
                else {
                    continue;
                };
                platforms.push(i.platform.clone());
                if ask_held(ch, &acc, &i, h).await {
                    asked += 1;
                }
            }
        }
    }
    for a in ch.store.asks_open_calls().await.unwrap_or_default() {
        if a.kind != "confirm" {
            continue;
        }
        let open = pending
            .iter()
            .any(|h| Some(&h.call_id) == a.call_id.as_ref());
        if !open {
            let _ = ch.store.ask_close(&a.id, "closed").await;
        }
    }
    asked
}

/// The action in words, in her language: `[channels.labels]`, else its label.
fn action_words(ch: &Channels, action: &str, lang: Lang) -> String {
    if let Some(w) = ch
        .cfg
        .asks
        .labels
        .get(&format!("{action}.{}", lang.as_str()))
    {
        return w.clone();
    }
    match ch.pipeline() {
        Some(p) => stroma_actions::say::label_of(p.catalog(), action),
        None => action.replace(['.', '_'], " "),
    }
}

/// A short line of the call's input: its plain values (no space, no person's ID, no secret).
fn details(ch: &Channels, h: &HeldCall) -> String {
    let Some(obj) = h.input.as_object() else {
        return String::new();
    };
    let desc = ch.pipeline().and_then(|p| p.catalog().get(&h.action));
    let mut parts = Vec::new();
    for (k, v) in obj {
        let Value::String(s) = v else { continue };
        let s = s.trim();
        if s.is_empty() || s.starts_with('@') || s.starts_with('!') {
            continue;
        }
        if let Some(d) = &desc {
            if d.targets.iter().any(|t| &t.field == k) {
                continue;
            }
            let secret = d
                .input_schema
                .pointer(&format!("/properties/{k}/writeOnly"))
                .and_then(Value::as_bool)
                == Some(true);
            if secret {
                continue;
            }
        }
        if matches!(k.as_str(), "node" | "call" | "id" | "user" | "role") {
            continue;
        }
        let mut one: String = s.chars().take(80).collect();
        if s.chars().count() > 80 {
            one.push('…');
        }
        parts.push(one);
        if parts.len() == 3 {
            break;
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" « {} »", parts.join(" · "))
    }
}

async fn name_of(ch: &Channels, u: &UserId) -> String {
    ch.hs
        .display_name(u, &ch.cfg.stroma)
        .await
        .unwrap_or_else(|| u.localpart().to_owned())
}

/// Who asks: the agent (by its name) for an agent's call, else the person.
async fn who_asks(ch: &Channels, h: &HeldCall) -> String {
    match &h.actor.agent {
        Some(a) => name_of(ch, a).await,
        None => name_of(ch, &h.actor.user).await,
    }
}

async fn where_words(ch: &Channels, node: Option<&NodeKey>, lang: Lang) -> String {
    let Some(k) = node else {
        return String::new();
    };
    let Some(n) = ch.node(k).await else {
        return String::new();
    };
    match lang {
        Lang::Fr => format!(" dans « {} »", n.name),
        Lang::En => format!(" in “{}”", n.name),
    }
}

fn link(ch: &Channels) -> String {
    ch.cfg
        .asks
        .approvals_page
        .clone()
        .unwrap_or_else(|| ch.cfg.public_url.clone())
}

/// Puts one held call to one linked person, once.
async fn ask_held(ch: &Arc<Channels>, acc: &Account, i: &Identity, h: &HeldCall) -> bool {
    let a = Ask {
        id: format!("ask_{}", uuid::Uuid::now_v7().simple()),
        kind: "confirm".into(),
        call_id: Some(h.call_id.clone()),
        platform: i.platform.clone(),
        channel: acc.id.clone(),
        place: String::new(),
        external_id: i.external_id.clone(),
        user: Some(i.user.clone()),
        message_key: None,
        room_id: None,
        event_id: None,
        options: json!([]),
        level: Some(h.level.as_str().to_owned()),
        state: "open".into(),
        at_ms: Channels::now_ms(),
    };
    match ch.store.ask_put(&a).await {
        Ok(true) => {}
        Ok(false) => return false,
        Err(e) => {
            tracing::warn!(error = %e, "channels: a question not recorded");
            return false;
        }
    }
    let lang = connector::lang_for(ch, &i.platform, &i.external_id, Some(i), None).await;
    let who = who_asks(ch, h).await;
    let what = action_words(ch, &h.action, lang);
    let place = where_words(ch, h.node.as_ref(), lang).await;
    let more = details(ch, h);
    let link = link(ch);
    let vals = [
        ("who", who.as_str()),
        ("what", what.as_str()),
        ("where", place.as_str()),
        ("details", more.as_str()),
        ("page", link.as_str()),
    ];
    let mut keys = Vec::new();
    let first = match h.level {
        Level::Server => connector::text(ch, acc, Say::AskServer, lang, &vals),
        Level::Device => connector::text(ch, acc, Say::AskDevice, lang, &vals),
    };
    if let Ok(Some(id)) = acc.adapter.direct_id(&i.external_id, &first).await {
        keys.push(acc.adapter.message_key(&id));
    }
    if h.level == Level::Server {
        let second = connector::text(ch, acc, Say::AskReply, lang, &vals);
        if let Ok(Some(id)) = acc.adapter.direct_id(&i.external_id, &second).await {
            keys.push(acc.adapter.message_key(&id));
        }
    }
    if !keys.is_empty() {
        let _ = ch.store.ask_set_key(&a.id, &keys.join(" ")).await;
    }
    tracing::info!(call = %h.call_id, user = %i.user, channel = %acc.id, level = h.level.as_str(), "a held call put in private");
    trace(
        ch,
        acc,
        i,
        Say::AskTrace,
        lang,
        &[("what", &what), ("where", &place)],
    )
    .await;
    true
}

/// A line in her own space of the channel (the trace of the conversation).
async fn trace(
    ch: &Arc<Channels>,
    acc: &Account,
    i: &Identity,
    what: Say,
    lang: Lang,
    extra: &[(&str, &str)],
) {
    let Ok(node) = connector::private_node(ch, acc, i).await else {
        return;
    };
    let mut vals: Vec<(&str, &str)> = vec![("channel", acc.adapter.label())];
    vals.extend_from_slice(extra);
    let body = connector::text(ch, acc, what, lang, &vals);
    connector::notice(ch, &node, &body).await;
}

/// The words of an agreement and of a refusal.
pub fn yes_no(text: &str) -> Option<bool> {
    let t: String = text
        .trim()
        .trim_end_matches(['.', '!', ' '])
        .to_lowercase()
        .replace('’', "'");
    let t = t.trim();
    const YES: [&str; 16] = [
        "oui",
        "o",
        "yes",
        "y",
        "ok",
        "okay",
        "d'accord",
        "daccord",
        "vas-y",
        "vas y",
        "go",
        "approve",
        "approuver",
        "j'accepte",
        "accepte",
        "accepter",
    ];
    const NO: [&str; 10] = [
        "non",
        "n",
        "no",
        "nope",
        "refuse",
        "refuser",
        "reject",
        "rejeter",
        "je refuse",
        "annuler",
    ];
    if YES.contains(&t) || is_thumb(t, true) || t.starts_with('✅') {
        return Some(true);
    }
    if NO.contains(&t) || is_thumb(t, false) || t.starts_with('❌') || t.starts_with('⛔') {
        return Some(false);
    }
    None
}

/// 👍 or 👎, whatever its skin tone.
pub fn is_thumb(key: &str, up: bool) -> bool {
    key.trim().starts_with(if up { '👍' } else { '👎' })
}

/// A letter or a digit of a word (not an emoji, even a lettered one: 🅰).
fn wordy(c: char) -> bool {
    c.is_alphanumeric() && (c as u32) < 0x2000
}

fn norm(s: &str) -> String {
    s.trim()
        .trim_start_matches(|c: char| !wordy(c))
        .trim_end_matches(|c: char| !wordy(c))
        .to_lowercase()
}

/// The choice a text names: its label (without its emoji, case aside) or its number.
pub fn chosen<'a>(options: &'a [Value], text: &str) -> Option<&'a Value> {
    let t = norm(text);
    if t.is_empty() {
        return None;
    }
    if let Ok(n) = t.parse::<usize>()
        && n >= 1
        && n <= options.len()
    {
        return options.get(n - 1);
    }
    options.iter().find(|o| {
        o.get("label")
            .and_then(Value::as_str)
            .is_some_and(|l| norm(l) == t)
    })
}

/// « A », « B » ou « C ».
pub fn or_words(labels: &[String], lang: Lang) -> String {
    let q: Vec<String> = labels
        .iter()
        .map(|l| match lang {
            Lang::Fr => format!("« {l} »"),
            Lang::En => format!("“{l}”"),
        })
        .collect();
    let or = match lang {
        Lang::Fr => " ou ",
        Lang::En => " or ",
    };
    match q.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{}{or}{last}", rest.join(", ")),
    }
}

/// The question an answer is for: the quoted one, else the last one within the window.
fn target<'a>(
    ch: &Channels,
    acc: &Account,
    asks: &'a [Ask],
    reply_to: Option<&str>,
) -> Option<&'a Ask> {
    if let Some(r) = reply_to {
        let k = acc.adapter.message_key(r);
        if let Some(a) = asks.iter().find(|a| {
            a.message_key
                .as_deref()
                .is_some_and(|m| m.split(' ').any(|x| x == k))
        }) {
            return Some(a);
        }
    }
    let now = Channels::now_ms();
    asks.first()
        .filter(|a| now - a.at_ms <= ch.cfg.asks.window_ms)
}

/// A message of the outside service that answers an open question: taken (`true`), else it goes on as
/// an ordinary message.
pub async fn answer(
    ch: &Arc<Channels>,
    acc: &Account,
    place: Option<&str>,
    author: &ExtUser,
    text: &str,
    reply_to: Option<&str>,
) -> bool {
    if !ch.cfg.asks.enabled {
        return false;
    }
    let asks = ch
        .store
        .asks_open(&acc.id, place.unwrap_or_default(), &author.id)
        .await
        .unwrap_or_default();
    let Some(a) = target(ch, acc, &asks, reply_to) else {
        return false;
    };
    match a.kind.as_str() {
        "confirm" => {
            let Some(yes) = yes_no(text) else {
                return false;
            };
            decide(ch, acc, a, author, yes).await;
            true
        }
        _ => {
            let options = a.options.as_array().cloned().unwrap_or_default();
            let Some(o) = chosen(&options, text) else {
                return false;
            };
            choose(ch, acc, a, author, o).await
        }
    }
}

/// A reaction of the outside service: 👍 / 👎 on a question about a held call decides it (`true`).
pub async fn react(
    ch: &Arc<Channels>,
    acc: &Account,
    place: Option<&str>,
    author: &ExtUser,
    id: &str,
    key: &str,
) -> bool {
    if !ch.cfg.asks.enabled {
        return false;
    }
    let up = is_thumb(key, true);
    if !up && !is_thumb(key, false) {
        return false;
    }
    let asks = ch
        .store
        .asks_open(&acc.id, place.unwrap_or_default(), &author.id)
        .await
        .unwrap_or_default();
    let k = acc.adapter.message_key(id);
    let Some(a) = asks.iter().find(|a| {
        a.kind == "confirm"
            && a.message_key
                .as_deref()
                .is_some_and(|m| m.split(' ').any(|x| x == k))
    }) else {
        return false;
    };
    decide(ch, acc, a, author, up).await;
    true
}

/// Her identity on this service.
async fn identity(ch: &Channels, acc: &Account, author: &ExtUser) -> Option<Identity> {
    ch.store
        .identity(acc.adapter.platform(), &author.id)
        .await
        .ok()
        .flatten()
        .map(|(i, _)| i)
}

/// `approval.decide` for her (her session's word: the core takes it at the level server only).
async fn decide(ch: &Arc<Channels>, acc: &Account, a: &Ask, author: &ExtUser, yes: bool) {
    let Some(i) = identity(ch, acc, author).await else {
        return;
    };
    if a.user.as_ref() != Some(&i.user) {
        return;
    }
    let lang = connector::lang_for(ch, &i.platform, &i.external_id, Some(&i), None).await;
    let link = link(ch);
    if a.level.as_deref() != Some("server") {
        let t = connector::text(ch, acc, Say::AskDeviceOnly, lang, &[("page", &link)]);
        connector::direct(acc, &author.id, &t).await;
        return;
    }
    let (Some(p), Some(call)) = (ch.pipeline(), a.call_id.clone()) else {
        return;
    };
    let held = p.held_call(&call).await.ok().flatten();
    let what = held
        .as_ref()
        .map(|h| action_words(ch, &h.action, lang))
        .unwrap_or_default();
    let r = p
        .call(CallRequest {
            actor: Actor::person(i.user.clone()),
            action: "approval.decide".into(),
            input: json!({ "call": call, "decision": if yes { "approve" } else { "reject" } }),
        })
        .await;
    let reply = match r {
        Ok(CallOutcome::Done { output, .. }) => {
            let _ = ch.store.ask_close(&a.id, "answered").await;
            let state = output.get("state").and_then(Value::as_str).unwrap_or("");
            let answer = if yes { "👍" } else { "👎" };
            trace(
                ch,
                acc,
                &i,
                Say::AskTraceAnswer,
                lang,
                &[("answer", answer), ("what", &what)],
            )
            .await;
            match (yes, state) {
                (false, _) => connector::text(ch, acc, Say::AskRejected, lang, &[]),
                (true, "done") => connector::text(ch, acc, Say::AskDone, lang, &[("what", &what)]),
                (true, "failed") => {
                    let e = output.get("error").and_then(Value::as_str).unwrap_or("?");
                    connector::text(ch, acc, Say::AskFailed, lang, &[("error", e)])
                }
                (true, _) => connector::text(ch, acc, Say::AskApproved, lang, &[("what", &what)]),
            }
        }
        Ok(CallOutcome::Held { reason, .. }) => {
            connector::text(ch, acc, Say::AskRefused, lang, &[("reason", &reason)])
        }
        Err(f) => {
            let reason = f.error.to_string();
            if reason.contains("already") || reason.contains("expired") {
                let _ = ch.store.ask_close(&a.id, "closed").await;
            }
            connector::text(ch, acc, Say::AskRefused, lang, &[("reason", &reason)])
        }
    };
    connector::direct(acc, &author.id, &reply).await;
}

/// The click of a choice: her poll response, or her reply naming the choice, written as her.
async fn choose(ch: &Arc<Channels>, acc: &Account, a: &Ask, author: &ExtUser, o: &Value) -> bool {
    let (Some(room), Some(event)) = (a.room_id.clone(), a.event_id.clone()) else {
        return false;
    };
    let Some(i) = identity(ch, acc, author).await else {
        return false;
    };
    let Some(s) = connector::session(ch, &i).await else {
        return false;
    };
    let label = o.get("label").and_then(Value::as_str).unwrap_or_default();
    let value = o.get("value").and_then(Value::as_str).unwrap_or(label);
    let (kind, mut content) = if o.get("poll").and_then(Value::as_bool) == Some(true) {
        (
            POLL_RESPONSE,
            json!({
                "m.relates_to": { "rel_type": "m.reference", "event_id": event },
                POLL_RESPONSE: { "answers": [value] },
                "m.selections": [value],
            }),
        )
    } else {
        let mut c = json!({
            "msgtype": "m.text", "body": label,
            "m.relates_to": { "m.in_reply_to": { "event_id": event } },
        });
        c[format!("{}.choice", stroma_graph::ns::EVENT_NS)] = json!({ "value": value });
        ("m.room.message", c)
    };
    content[render::origin_key()] = render::origin(
        &acc.id,
        (!a.place.is_empty()).then_some(a.place.as_str()),
        &a.id,
        false,
    );
    let w = Writer::Person(i.clone(), s);
    let txn = format!(
        "choice-{}",
        hash(&format!("{}{}{}", a.id, author.id, value))
    );
    if let Err(e) = connector::write(ch, &w, &room, kind, &content, &txn).await {
        tracing::warn!(error = %e, "channels: a choice not written");
        return false;
    }
    if a.place.is_empty() {
        let _ = ch.store.ask_close(&a.id, "answered").await;
        let lang = connector::lang_for(ch, &i.platform, &i.external_id, Some(&i), None).await;
        let t = connector::text(ch, acc, Say::AskChosen, lang, &[("choice", label)]);
        connector::direct(acc, &author.id, &t).await;
    }
    true
}

/// The question and the choices of a Matrix event with buttons: a poll, or `<EVENT_NS>.choices`.
pub fn choices_of(ev: &Value) -> Option<(String, Vec<Value>)> {
    let kind = ev.get("type").and_then(Value::as_str).unwrap_or_default();
    let content = ev.get("content")?;
    if POLL_STARTS.contains(&kind) {
        let poll = content
            .get("org.matrix.msc3381.poll.start")
            .or_else(|| content.get("m.poll"))?;
        let text = |v: &Value| -> Option<String> {
            v.get("org.matrix.msc1767.text")
                .or_else(|| v.get("body"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    v.get("m.text")
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .and_then(|t| t.get("body"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
        };
        let question = poll.get("question").and_then(text)?;
        let options: Vec<Value> = poll
            .get("answers")
            .and_then(Value::as_array)?
            .iter()
            .filter_map(|a| {
                let id = a
                    .get("id")
                    .or_else(|| a.get("m.id"))
                    .and_then(Value::as_str)?;
                Some(json!({ "label": text(a)?, "value": id, "poll": true }))
            })
            .collect();
        return (!options.is_empty()).then_some((question, options));
    }
    if kind != "m.room.message" {
        return None;
    }
    let list = content
        .get(choices_key())
        .and_then(|c| c.get("options"))
        .and_then(Value::as_array)?;
    let options: Vec<Value> = list
        .iter()
        .filter_map(|o| {
            let label = o.get("label").and_then(Value::as_str)?;
            let value = o.get("value").and_then(Value::as_str).unwrap_or(label);
            Some(json!({ "label": label, "value": value }))
        })
        .collect();
    let body = content
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    (!options.is_empty()).then_some((body, options))
}

/// A message with buttons put outside: the question, then « Réponds A, B ou C »; remembered for its
/// answers. `to`: a person in private (`place` none), else anyone of the place.
#[allow(clippy::too_many_arguments)]
pub async fn put_choices(
    ch: &Arc<Channels>,
    acc: &Account,
    place: Option<&str>,
    to: Option<&Identity>,
    room: &RoomId,
    event_id: &str,
    author: Option<&str>,
    question: &str,
    options: Vec<Value>,
) {
    let lang = match to {
        Some(i) => connector::lang_for(ch, &i.platform, &i.external_id, Some(i), None).await,
        None => ch.cfg.language,
    };
    let labels: Vec<String> = options
        .iter()
        .filter_map(|o| o.get("label").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let a = Ask {
        id: format!("ask_{}", uuid::Uuid::now_v7().simple()),
        kind: "choice".into(),
        call_id: None,
        platform: acc.adapter.platform().to_owned(),
        channel: acc.id.clone(),
        place: place.unwrap_or_default().to_owned(),
        external_id: to.map(|i| i.external_id.clone()).unwrap_or_default(),
        user: to.map(|i| i.user.clone()),
        message_key: None,
        room_id: Some(room.as_str().to_owned()),
        event_id: Some(event_id.to_owned()),
        options: Value::Array(options),
        level: None,
        state: "open".into(),
        at_ms: Channels::now_ms(),
    };
    if !ch.store.ask_put(&a).await.unwrap_or(false) {
        return;
    }
    let caps = acc.adapter.caps();
    let first: Vec<String> = render::outgoing_text(&caps, author, question);
    let second = connector::text(
        ch,
        acc,
        Say::AskChoose,
        lang,
        &[("options", &or_words(&labels, lang))],
    );
    let mut keys = Vec::new();
    for t in first.iter().chain(std::iter::once(&second)) {
        let id = match (place, to) {
            (Some(p), _) => acc
                .adapter
                .send(
                    p,
                    &crate::model::Outgoing {
                        text: t.clone(),
                        ..Default::default()
                    },
                )
                .await
                .ok(),
            (None, Some(i)) => acc
                .adapter
                .direct_id(&i.external_id, t)
                .await
                .ok()
                .flatten(),
            (None, None) => None,
        };
        if let Some(id) = id {
            keys.push(acc.adapter.message_key(&id));
        }
    }
    if !keys.is_empty() {
        let _ = ch.store.ask_set_key(&a.id, &keys.join(" ")).await;
    }
}

/// Whether a message of an agent says it waits for a held call (`[channels] held_pointers`): its
/// question goes to her private conversation, not the message itself.
pub fn names_held_call(ch: &Channels, content: &Value) -> bool {
    ch.cfg.asks.enabled
        && ch.cfg.asks.held_pointers.iter().any(|p| {
            content.pointer(p).and_then(Value::as_str).is_some()
                || content
                    .get("m.new_content")
                    .and_then(|n| n.pointer(p))
                    .and_then(Value::as_str)
                    .is_some()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yes_and_no_in_words_and_thumbs() {
        for y in [
            "oui",
            "Oui !",
            "OK",
            "yes",
            "👍",
            "👍🏽",
            "d’accord",
            "✅ oui",
        ] {
            assert_eq!(yes_no(y), Some(true), "{y}");
        }
        for n in ["non", "Non.", "no", "👎", "👎🏻", "refuser", "❌"] {
            assert_eq!(yes_no(n), Some(false), "{n}");
        }
        for o in ["oui mais demain", "bonjour", "", "peut-être"] {
            assert_eq!(yes_no(o), None, "{o}");
        }
    }

    #[test]
    fn a_choice_by_its_label_or_its_number() {
        let o = vec![
            json!({"label": "🅰 Alpha", "value": "a"}),
            json!({"label": "Beta", "value": "b"}),
            json!({"label": "Gamma", "value": "c"}),
        ];
        assert_eq!(chosen(&o, "alpha").unwrap()["value"], "a");
        assert_eq!(chosen(&o, " BETA. ").unwrap()["value"], "b");
        assert_eq!(chosen(&o, "3").unwrap()["value"], "c");
        assert!(chosen(&o, "4").is_none());
        assert!(chosen(&o, "delta").is_none());
        assert_eq!(
            or_words(&["A".into(), "B".into(), "C".into()], Lang::Fr),
            "« A », « B » ou « C »"
        );
        assert_eq!(or_words(&["A".into(), "B".into()], Lang::En), "“A” or “B”");
    }

    #[test]
    fn polls_and_choices_are_read() {
        let p = json!({"type": "org.matrix.msc3381.poll.start", "content": {"org.matrix.msc3381.poll.start": {
            "question": {"org.matrix.msc1767.text": "Which one?"},
            "answers": [{"id": "x", "org.matrix.msc1767.text": "A"}, {"id": "y", "org.matrix.msc1767.text": "B"}]}}});
        let (q, o) = choices_of(&p).unwrap();
        assert_eq!(q, "Which one?");
        assert_eq!(o.len(), 2);
        assert_eq!(o[1]["value"], "y");
        assert_eq!(o[1]["poll"], true);
        let mut m =
            json!({"type": "m.room.message", "content": {"msgtype": "m.text", "body": "Pick"}});
        m["content"][choices_key()] =
            json!({"options": [{"label": "Yes"}, {"label": "Later", "value": "later"}]});
        let (q, o) = choices_of(&m).unwrap();
        assert_eq!(q, "Pick");
        assert_eq!(o[0]["value"], "Yes");
        assert!(choices_of(&json!({"type": "m.room.message", "content": {"body": "x"}})).is_none());
    }
}
