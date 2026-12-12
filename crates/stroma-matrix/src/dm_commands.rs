// SPDX-License-Identifier: AGPL-3.0-or-later
//! Commands of a person's command center (the encrypted room with Stroma's
//! device, stroma-requests): how they are written and read, and how Stroma
//! answers them.
//!
//! Every command comes from the catalog: each action has a `!command` word
//! (and aliases) in its manifest (`actions/<namespace>/<id>/action.toml`), with
//! the positional words it takes (`args`) and its keywords (`under <node>`):
//! `!create project "Dupont SA" under clients~k3x9z2`, `!move <node> under <node or top>`,
//! `!tree`, `!help`, `!help expert`. The action's full name works too, with
//! `field=value` pairs (`!space.rename node=dupont~k3x9z2 name="Dupont SA"`).
//! Reading is an action as well (`!view`, `!list`, `!tree`, `!help`): every
//! command goes through the write path (`Pipeline::call`) as the person who
//! sent it. `!adopt` walks a room and its children, then calls `space.adopt`
//! for each. A command that misses a required field is not refused: it opens
//! the form ([`Command::Form`], stroma-16: questions in a thread, or the
//! generic widget). Answers are notices with an HTML body; rooms are linked
//! with matrix.to.
//!
//! Commands are read only in the command center, checked from the person's
//! device (rule R3, stroma-requests); the unencrypted direct message with
//! @stroma (D13) is gone (stroma-16): it only points to the command center.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};
use stroma_actions::reads::{ACTION_LIST, SPACE_LIST, SPACE_PEOPLE, SPACE_TREE, SPACE_VIEW};
use stroma_actions::{ActionDescriptor, CallOutcome, CallRequest, Catalog, Pipeline};
use stroma_graph::actions::{SPACE_ADOPT, SPACE_HYDRATE};
use stroma_graph::{Actor, KindName, NodeRef};

use crate::{MatrixCtx, SyncError, adopt, describe_failure};

/// A parsed command.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Call {
        action: String,
        input: Value,
    },
    Adopt {
        room: String,
        kind: String,
        under: Option<String>,
    },
    /// A command that misses required fields: the form asks them (a thread
    /// of questions, or the generic widget). `input` holds what was given.
    Form {
        action: String,
        input: Value,
        missing: Vec<String>,
    },
    /// Not understood: the message explains why.
    Bad(String),
}

/// Words that mean "at the top level" for a field that may be null (`to` of a move).
const TOP: [&str; 4] = ["top", "racine", "-", "null"];

/// Splits on spaces, keeping "quoted strings" together.
pub fn tokenize(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut had = false;
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                had = true;
            }
            c if c.is_whitespace() && !quoted => {
                if had || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                had = false;
            }
            c => cur.push(c),
        }
    }
    if had || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// How a command of `d` is written: `!create <kind> <name…> [under <parent>]`.
pub fn usage(d: &ActionDescriptor) -> String {
    let word = d.command.as_deref().unwrap_or(&d.name);
    let required: Vec<&str> = d
        .input_schema
        .get("required")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut out = format!("!{word}");
    for a in &d.args {
        let (f, rest) = match a.strip_suffix("...") {
            Some(f) => (f, "…"),
            None => (a.as_str(), ""),
        };
        if required.contains(&f) {
            out.push_str(&format!(" <{f}{rest}>"));
        } else {
            out.push_str(&format!(" [{f}{rest}]"));
        }
    }
    // One keyword per field (the first one, in English).
    let mut by_field: BTreeMap<&str, &str> = BTreeMap::new();
    for (k, f) in &d.keywords {
        let e = by_field.entry(f.as_str()).or_insert(k.as_str());
        if ["under", "from"].contains(&k.as_str()) {
            *e = k.as_str();
        }
    }
    for (f, k) in by_field {
        if required.contains(&f) {
            out.push_str(&format!(" {k} <{f}>"));
        } else {
            out.push_str(&format!(" [{k} <{f}>]"));
        }
    }
    out
}

/// A word typed for field `f`, as the schema wants it: `null` for "top" where null is
/// allowed, lowercase for a choice or a role, a number or a boolean where one is expected.
pub fn value_for(d: &ActionDescriptor, f: &str, word: &str) -> Value {
    let schema = d
        .input_schema
        .get("properties")
        .and_then(|p| p.get(f))
        .cloned()
        .unwrap_or(Value::Null);
    let type_of = |s: &Value| -> Vec<String> {
        match s.get("type") {
            Some(Value::String(t)) => vec![t.clone()],
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        }
    };
    let mut types = type_of(&schema);
    for k in ["anyOf", "oneOf"] {
        for alt in schema
            .get(k)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            types.extend(type_of(alt));
        }
    }
    let lower = word.to_lowercase();
    if types.iter().any(|t| t == "null") && TOP.contains(&lower.as_str()) {
        return Value::Null;
    }
    if types.iter().any(|t| t == "boolean") && (lower == "true" || lower == "false") {
        return Value::Bool(lower == "true");
    }
    if types.iter().any(|t| t == "integer")
        && let Ok(n) = word.parse::<i64>()
    {
        return json!(n);
    }
    if schema.get("enum").is_some() || f == "role" {
        return Value::String(lower);
    }
    Value::String(word.to_owned())
}

/// The required fields of `d` that `input` lacks: those of its command's
/// words first (`kind` then `name` for `!create`), then the schema's order.
pub fn missing_fields(d: &ActionDescriptor, input: &Value) -> Vec<String> {
    let required: Vec<&str> = d
        .input_schema
        .get("required")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut out: Vec<String> = d
        .args
        .iter()
        .map(|a| a.trim_end_matches("...").to_owned())
        .filter(|f| required.contains(&f.as_str()))
        .collect();
    for f in required {
        if !out.iter().any(|o| o == f) {
            out.push(f.to_owned());
        }
    }
    out.retain(|f| input.get(f).is_none());
    out
}

/// The input of a command of `d`: `field=value` pairs, or its positional words
/// and keywords; the required fields still missing come with it.
pub fn input_of(d: &ActionDescriptor, args: &[String]) -> Result<(Value, Vec<String>), String> {
    let props = d.input_schema.get("properties").and_then(Value::as_object);
    let named = |a: &String| {
        a.split_once('=')
            .is_some_and(|(k, _)| props.is_some_and(|p| p.contains_key(k)))
    };
    if !args.is_empty() && args.iter().all(|a| a.contains('=')) {
        let input = generic_input(args)?;
        let missing = missing_fields(d, &input);
        return Ok((input, missing));
    }
    let mut m = Map::new();
    let mut positional: Vec<&String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if let Some(f) = d.keywords.get(&a.to_lowercase()) {
            let Some(v) = args.get(i + 1) else {
                return Err(format!("{a} needs a value — usage: {}", usage(d)));
            };
            m.insert(f.clone(), value_for(d, f, v));
            i += 2;
            continue;
        }
        if named(a) {
            let (k, v) = a.split_once('=').unwrap_or_default();
            let v = match serde_json::from_str::<Value>(v) {
                Ok(v @ (Value::Null | Value::Bool(_) | Value::Array(_) | Value::Object(_))) => v,
                _ => value_for(d, k, v),
            };
            m.insert(k.to_owned(), v);
        } else {
            positional.push(a);
        }
        i += 1;
    }
    let mut rest = positional.into_iter();
    for spec in &d.args {
        match spec.strip_suffix("...") {
            Some(f) => {
                let words: Vec<String> = rest.by_ref().cloned().collect();
                if !words.is_empty() {
                    m.insert(f.to_owned(), value_for(d, f, &words.join(" ")));
                }
            }
            None => {
                if let Some(w) = rest.next() {
                    m.insert(spec.clone(), value_for(d, spec, w));
                }
            }
        }
    }
    if let Some(extra) = rest.next() {
        return Err(format!("too many words ({extra}…) — usage: {}", usage(d)));
    }
    let input = Value::Object(m);
    let missing = missing_fields(d, &input);
    Ok((input, missing))
}

/// Parses a message; `None` when it is not a command (does not start with `!`).
pub fn parse(body: &str, catalog: &Catalog) -> Option<Command> {
    let body = body.trim();
    let rest = body.strip_prefix('!')?;
    let tokens = tokenize(rest);
    let (head, args) = tokens.split_first()?;
    let head = head.to_lowercase();
    let Some(name) = catalog.command(&head) else {
        return Some(Command::Bad(format!("unknown command !{head}: try !help")));
    };
    let d = catalog.get(&name)?;
    if d.name == SPACE_ADOPT && !args.iter().all(|a| a.contains('=')) {
        // Adopting walks the room and its children: not one call.
        if args.len() < 2 {
            return Some(Command::Bad(format!("usage: {}", usage(&d))));
        }
        let under = args[2..]
            .iter()
            .position(|a| d.keywords.contains_key(&a.to_lowercase()))
            .and_then(|i| args.get(i + 3))
            .cloned();
        return Some(Command::Adopt {
            room: args[0].clone(),
            kind: args[1].clone(),
            under,
        });
    }
    Some(match input_of(&d, args) {
        // A message stays in the room's history: a secret is asked through a one-time link.
        Ok((input, _)) if catalog.redact(&d.name, &input) != input => Command::Bad(format!(
            "!{head}: secrets are never sent in a message (they would stay in the room): leave the field out, Stroma sends you a one-time link to type it (or use the API, POST /_stroma/v1/actions/{})",
            d.name
        )),
        Ok((input, missing)) if !missing.is_empty() => Command::Form {
            action: d.name.clone(),
            input,
            missing,
        },
        Ok((input, _)) => Command::Call {
            action: d.name.clone(),
            input,
        },
        Err(e) => Command::Bad(format!("!{head}: {e}")),
    })
}

/// `field=value` pairs; `null`, `true`, `false`, a JSON array or object
/// are taken as such, anything else as a string (keys may be all digits).
fn generic_input(args: &[String]) -> Result<Value, String> {
    let mut m = Map::new();
    for a in args {
        let (k, v) = a
            .split_once('=')
            .ok_or_else(|| format!("expected field=value, got {a:?}"))?;
        let value = match serde_json::from_str::<Value>(v) {
            Ok(v @ (Value::Null | Value::Bool(_) | Value::Array(_) | Value::Object(_))) => v,
            _ => Value::String(v.to_owned()),
        };
        m.insert(k.to_owned(), value);
    }
    Ok(Value::Object(m))
}

/// An answer: plain text and HTML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub body: String,
    pub html: String,
}

impl Reply {
    pub fn text(s: impl Into<String>) -> Self {
        let body = s.into();
        Self {
            html: escape(&body),
            body,
        }
    }

    /// The notice. An event must stay under the homeserver's 64 KiB: above
    /// [`REPLY_MAX_BYTES`] in all the HTML is dropped, and a longer text is cut.
    pub fn content(&self) -> Value {
        if self.body.len() + self.html.len() <= REPLY_MAX_BYTES {
            return json!({ "msgtype": "m.notice", "body": self.body,
                    "format": "org.matrix.custom.html", "formatted_body": self.html });
        }
        let half = REPLY_MAX_BYTES / 2;
        if self.body.len() <= half {
            return json!({ "msgtype": "m.notice", "body": self.body });
        }
        let mut cut = half;
        while !self.body.is_char_boundary(cut) {
            cut -= 1;
        }
        json!({ "msgtype": "m.notice", "body": format!(
            "{}\n… (cut: {} bytes in all; ask for a part, e.g. !tree <space>)",
            &self.body[..cut],
            self.body.len()
        ) })
    }
}

/// The most a notice of Stroma carries (text and HTML together): well under the
/// 64 KiB of an event, with room for JSON escaping (found by stroma-08: a
/// `!tree` of everything Alice sees on the bench was refused, 413).
pub const REPLY_MAX_BYTES: usize = 48_000;

/// `!tree` stops adding spaces past these sizes (text, HTML), then says so.
const TREE_BODY_BUDGET: usize = 16_000;
const TREE_HTML_BUDGET: usize = 30_000;

/// Escapes text for HTML.
pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// `!help` from the answer of `action.list`: each action's command, how it is written and its summary.
pub fn render_help(output: &Value) -> Reply {
    let category = output["category"].as_str().unwrap_or("main");
    let mut body = String::from("Stroma: what you can launch here\n");
    let mut html = String::from("<p><b>Stroma: what you can launch here</b></p><ul>");
    for a in output["actions"].as_array().into_iter().flatten() {
        let name = a["name"].as_str().unwrap_or_default();
        let word = a["command"].as_str().unwrap_or(name);
        let args: Vec<String> = a["args"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|s| format!("<{}>", s.replace("...", "…")))
            .collect();
        let summary = a["summary"].as_str().unwrap_or_default();
        let expert = if a["category"] == "expert" {
            " (expert)"
        } else {
            ""
        };
        body.push_str(&format!(
            "!{word} {} — {summary} [{name}]{expert}\n",
            args.join(" ")
        ));
        html.push_str(&format!(
            "<li><code>!{} {}</code> — {}{} <i>{}</i></li>",
            escape(word),
            escape(&args.join(" ")),
            escape(summary),
            escape(expert),
            escape(name)
        ));
    }
    html.push_str("</ul>");
    let more = if category == "main" {
        "More: !help expert. A command alone (!create) asks what it needs, one question at a time in a thread; any action also takes field=value (!space.rename node=… name=…). !adopt <room> <kind> [under <node>] brings an existing room in."
    } else {
        "A command alone asks what it needs, one question at a time in a thread; any action also takes field=value (!space.rename node=… name=…). !adopt <room> <kind> [under <node>] brings an existing room in."
    };
    body.push_str(more);
    html.push_str(&format!("<p>{}</p>", escape(more)));
    Reply { body, html }
}

fn room_link(via: &str, room: Option<&str>, name: &str) -> (String, String) {
    match room {
        Some(r) => (
            format!(" https://matrix.to/#/{r}?via={via}"),
            format!(
                "<a href=\"https://matrix.to/#/{}?via={}\">{}</a>",
                escape(r),
                escape(via),
                escape(name)
            ),
        ),
        None => (String::new(), escape(name)),
    }
}

/// The answer of a read (`space.tree`, `space.list`, `space.view`, `action.list`) as a
/// notice; `None` for any other action.
pub fn render_read(via: &str, action: &str, output: &Value) -> Option<Reply> {
    match action {
        ACTION_LIST => Some(render_help(output)),
        SPACE_TREE | SPACE_LIST => {
            let spaces = output["spaces"].as_array().cloned().unwrap_or_default();
            if spaces.is_empty() {
                return Some(Reply::text(
                    "Nothing to show: the tree is empty, or you have no role in it yet. !create <kind> <name> creates a space.",
                ));
            }
            let mut body = String::new();
            let mut html = String::from("<ul>");
            for s in &spaces {
                if body.len() > TREE_BODY_BUDGET || html.len() > TREE_HTML_BUDGET {
                    body.push_str("… (more: ask for a part, e.g. !tree <space>)\n");
                    html.push_str(
                        "<li>… (more: ask for a part, e.g. <code>!tree &lt;space&gt;</code>)</li>",
                    );
                    break;
                }
                let depth = usize::try_from(s["depth"].as_u64().unwrap_or(0)).unwrap_or(0);
                let name = s["name"].as_str().unwrap_or_default();
                let kind = s["kind"].as_str().unwrap_or_default();
                let id = s["id"].as_str().unwrap_or_default();
                let archived = if s["archived"] == true {
                    " [archived]"
                } else {
                    ""
                };
                let (text_link, html_name) = room_link(via, s["room"].as_str(), name);
                body.push_str(&format!(
                    "{}• {name} ({kind}) {id}{archived}{text_link}\n",
                    "  ".repeat(depth)
                ));
                html.push_str(&format!(
                    "<li>{}{html_name} <i>{}</i> <code>{}</code>{archived}</li>",
                    "&nbsp;&nbsp;".repeat(depth),
                    escape(kind),
                    escape(id)
                ));
            }
            if output["truncated"] == true {
                body.push_str("… (more: ask for a part, e.g. !tree <space>)\n");
                html.push_str(
                    "<li>… (more: ask for a part, e.g. <code>!tree &lt;space&gt;</code>)</li>",
                );
            }
            html.push_str("</ul>");
            Some(Reply { body, html })
        }
        SPACE_PEOPLE => {
            let name = output["name"].as_str().unwrap_or_default();
            let people = output["people"].as_array().cloned().unwrap_or_default();
            if people.is_empty() {
                return Some(Reply::text(format!("Nobody has a role in {name} yet.")));
            }
            let mut body = format!("In {name}:\n");
            let mut html = format!("<p>In <b>{}</b>:</p><ul>", escape(name));
            for p in &people {
                let user = p["user"].as_str().unwrap_or_default();
                let who = p["name"].as_str().filter(|n| !n.is_empty());
                let star = if p["moderator"] == true {
                    " (moderator)"
                } else {
                    ""
                };
                match who {
                    Some(n) => {
                        body.push_str(&format!("• {n} ({user}){star}\n"));
                        html.push_str(&format!(
                            "<li>{} <code>{}</code>{star}</li>",
                            escape(n),
                            escape(user)
                        ));
                    }
                    None => {
                        body.push_str(&format!("• {user}{star}\n"));
                        html.push_str(&format!("<li><code>{}</code>{star}</li>", escape(user)));
                    }
                }
            }
            html.push_str("</ul>");
            Some(Reply { body, html })
        }
        SPACE_VIEW => {
            let name = output["name"].as_str().unwrap_or_default();
            let (text_link, html_name) = room_link(via, output["room"].as_str(), name);
            let mut body = format!(
                "{name} ({}) {}{}{text_link}\n",
                output["kind"].as_str().unwrap_or_default(),
                output["id"].as_str().unwrap_or_default(),
                if output["archived"] == true {
                    " [archived]"
                } else {
                    ""
                }
            );
            let mut html = format!(
                "<p><b>{html_name}</b> <i>{}</i> <code>{}</code></p>",
                escape(output["kind"].as_str().unwrap_or_default()),
                escape(output["id"].as_str().unwrap_or_default())
            );
            if let Some(d) = output["description"].as_str() {
                body.push_str(&format!("{d}\n"));
                html.push_str(&format!("<p>{}</p>", escape(d)));
            }
            let parents: Vec<String> = output["parents"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| {
                    format!(
                        "{} {}",
                        p["name"].as_str().unwrap_or_default(),
                        p["id"].as_str().unwrap_or_default()
                    )
                })
                .collect();
            if !parents.is_empty() {
                body.push_str(&format!("under: {}\n", parents.join(", ")));
                html.push_str(&format!("<p>under: {}</p>", escape(&parents.join(", "))));
            }
            let children = output["children"].as_array().cloned().unwrap_or_default();
            if !children.is_empty() {
                body.push_str("below:\n");
                html.push_str("<ul>");
                for c in &children {
                    let n = c["name"].as_str().unwrap_or_default();
                    body.push_str(&format!(
                        "  • {n} ({}) {}\n",
                        c["kind"].as_str().unwrap_or_default(),
                        c["id"].as_str().unwrap_or_default()
                    ));
                    html.push_str(&format!(
                        "<li>{} <i>{}</i> <code>{}</code></li>",
                        escape(n),
                        escape(c["kind"].as_str().unwrap_or_default()),
                        escape(c["id"].as_str().unwrap_or_default())
                    ));
                }
                html.push_str("</ul>");
            }
            Some(Reply { body, html })
        }
        _ => None,
    }
}

/// Runs a command for `actor` and returns the answer.
pub async fn run(
    ctx: &MatrixCtx,
    pipeline: &Pipeline,
    actor: &Actor,
    cmd: Command,
) -> Result<Reply, SyncError> {
    Ok(match cmd {
        Command::Bad(why) => Reply::text(why),
        Command::Form {
            action, missing, ..
        } => Reply::text(format!(
            "{action} needs {}: send it in your command center, where Stroma asks what is missing",
            missing.join(", ")
        )),
        Command::Call { action, input } => {
            let req = CallRequest {
                actor: actor.clone(),
                action: action.clone(),
                input,
            };
            match pipeline.call(req).await {
                Ok(CallOutcome::Done {
                    node,
                    changes,
                    output,
                    ..
                }) => {
                    if let Some(r) = render_read(ctx.matrix.via(), &action, &output) {
                        return Ok(r);
                    }
                    let _ = (node, changes);
                    let extra = if action == SPACE_HYDRATE {
                        ": its room is being created, you will be invited"
                    } else {
                        ""
                    };
                    Reply::text(format!(
                        "✅ Done: {}{extra}.",
                        stroma_actions::say::label_of(pipeline.catalog(), &action)
                    ))
                }
                Ok(CallOutcome::Held { reason, .. }) => Reply::text(format!(
                    "⏸ {} {reason}. You will be told in Impulse.",
                    stroma_actions::say::label_of(pipeline.catalog(), &action)
                )),
                Err(f) => Reply::text(format!(
                    "⛔ {}: {}",
                    stroma_actions::say::label_of(pipeline.catalog(), &action),
                    describe_failure(&f)
                )),
            }
        }
        Command::Adopt { room, kind, under } => {
            let kind = match KindName::parse(&kind) {
                Ok(k) => k,
                Err(e) => return Ok(Reply::text(e.to_string())),
            };
            let under = match under.as_deref() {
                None => None,
                Some(text) => match ref_of(ctx, text).await? {
                    Ok(r) => Some(r),
                    Err(e) => return Ok(Reply::text(e)),
                },
            };
            match adopt::adopt(ctx, pipeline, actor, &room, &kind, under.as_ref()).await {
                Ok(r) => Reply::text(format!(
                    "✅ adopted {} room(s) under {}{}",
                    r.adopted,
                    r.root,
                    if r.skipped.is_empty() {
                        String::new()
                    } else {
                        format!("; skipped: {}", r.skipped.join("; "))
                    }
                )),
                Err(why) => Reply::text(format!("⛔ adopt: {why}")),
            }
        }
    })
}

/// What a person typed for a node, as a reference: a key or `slug~key` as
/// given, an alias (a former identifier given at import, D46) as the
/// `slug~key` it names.
async fn ref_of(ctx: &MatrixCtx, text: &str) -> Result<Result<NodeRef, String>, SyncError> {
    if let Err(e) = stroma_graph::ids::check_ref_text(text) {
        return Ok(Err(e.to_string()));
    }
    let mut tx = ctx.store.begin().await?;
    let found = stroma_graph::ports::store::resolve_text(tx.as_mut(), text).await?;
    tx.rollback().await?;
    Ok(match (found, NodeRef::parse(text)) {
        (Some(res), _) => Ok(NodeRef::Id(res.canonical)),
        (None, Ok(r)) => Ok(r),
        (None, Err(_)) => Err(format!("no space {text}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Catalog {
        let c = Catalog::builtin().unwrap();
        stroma_actions::reads::register(&c).unwrap();
        for (n, e) in [
            ("role.grant", "authz"),
            ("role.revoke", "authz"),
            ("member.vouch", "requests"),
            ("space.set_visibility", "authz"),
        ] {
            c.register_socle(n, stroma_actions::ExecutorRef(e.into()))
                .unwrap();
        }
        c
    }

    #[test]
    fn a_reply_stays_under_an_events_size() {
        let small = Reply::text("hello");
        assert!(small.content().get("formatted_body").is_some());
        let mid = Reply {
            body: "a".repeat(10_000),
            html: "b".repeat(45_000),
        };
        let c = mid.content();
        assert!(
            c.get("formatted_body").is_none(),
            "the HTML is dropped first"
        );
        assert_eq!(c["body"].as_str().unwrap().len(), 10_000);
        let big = Reply {
            body: "é".repeat(40_000),
            html: String::new(),
        };
        let body = big.content()["body"].as_str().unwrap().to_owned();
        assert!(body.len() < REPLY_MAX_BYTES / 2 + 200);
        assert!(body.contains("cut: 80000 bytes"));
    }

    #[test]
    fn secrets_are_never_taken_from_a_message() {
        let c = catalog();
        c.register(
            json!({"title": "acct.set", "type": "object",
                   "properties": {"node": {"type": "string"}, "key": {"type": "string", "writeOnly": true}},
                   "x-stroma": {"version": 1}}),
            stroma_actions::ExecutorRef("x".into()),
        )
        .unwrap();
        assert!(
            matches!(parse("!acct.set node=k3x9a2 key=abc", &c), Some(Command::Bad(w)) if w.contains("secrets are never sent"))
        );
        assert!(matches!(
            parse("!acct.set node=k3x9a2", &c),
            Some(Command::Call { .. })
        ));
        assert!(
            matches!(parse("!acct.set node=k3x9a2 key=abc", &c), Some(Command::Bad(w)) if w.contains("one-time link"))
        );
    }

    #[test]
    fn commands_come_from_the_catalog() {
        let c = catalog();
        let create = Some(Command::Call {
            action: "space.create".into(),
            input: json!({"kind": "project", "name": "Dupont SA", "parent": "clients~k3x9z2"}),
        });
        assert_eq!(
            parse("!create project Dupont SA under clients~k3x9z2", &c),
            create
        );
        // Former words still work.
        assert_eq!(
            parse("!new project Dupont SA under clients~k3x9z2", &c),
            create
        );
        assert_eq!(
            parse("!créer project Dupont SA sous clients~k3x9z2", &c),
            create
        );
        assert_eq!(
            parse("!move dupont~k3x9z2 sous beta~ab12cd", &c),
            Some(Command::Call {
                action: "space.move".into(),
                input: json!({"node": "dupont~k3x9z2", "to": "beta~ab12cd"})
            })
        );
        assert_eq!(
            parse("!move dupont~k3x9z2 under top from acme~ab12cd", &c),
            Some(Command::Call {
                action: "space.move".into(),
                input: json!({"node": "dupont~k3x9z2", "to": null, "from": "acme~ab12cd"})
            })
        );
        assert_eq!(
            parse("!open k3x9z2", &c),
            Some(Command::Call {
                action: "space.hydrate".into(),
                input: json!({"node": "k3x9z2"})
            })
        );
        assert_eq!(
            parse(r#"!create project Homepage under "Website""#, &c),
            Some(Command::Call {
                action: "space.create".into(),
                input: json!({"kind": "project", "name": "Homepage", "parent": "Website"})
            })
        );
        assert_eq!(
            parse("!vouch acme~ab12cd @carla:other.example b64key", &c),
            Some(Command::Call {
                action: "member.vouch".into(),
                input: json!({"node": "acme~ab12cd", "user": "@carla:other.example", "master_key": "b64key"})
            })
        );
        assert_eq!(
            parse("!grant acme~ab12cd @bob:example.org Member", &c),
            Some(Command::Call {
                action: "role.grant".into(),
                input: json!({"node": "acme~ab12cd", "user": "@bob:example.org", "role": "member"})
            })
        );
        assert_eq!(
            parse("!visibility acme~ab12cd PUBLIC", &c),
            Some(Command::Call {
                action: "space.set_visibility".into(),
                input: json!({"node": "acme~ab12cd", "visibility": "public"})
            })
        );
        assert_eq!(
            parse("!adopt !room:example.org project under acme~ab12cd", &c),
            Some(Command::Adopt {
                room: "!room:example.org".into(),
                kind: "project".into(),
                under: Some("acme~ab12cd".into())
            })
        );
        // !secure is gone: there is one command center.
        assert!(matches!(parse("!secure", &c), Some(Command::Bad(_))));
        assert_eq!(parse("hello", &c), None);
        assert!(matches!(parse("!frobnicate", &c), Some(Command::Bad(_))));
        // A command that misses something opens the form instead of "usage:".
        assert_eq!(
            parse("!create project", &c),
            Some(Command::Form {
                action: "space.create".into(),
                input: json!({"kind": "project"}),
                missing: vec!["name".into()]
            })
        );
        assert!(matches!(
            parse("!create", &c),
            Some(Command::Form { missing, .. }) if missing == vec!["kind".to_owned(), "name".to_owned()]
        ));
        assert_eq!(
            usage(&c.get("space.create").unwrap()),
            "!create <kind> <name…> [under <parent>]"
        );
        assert!(
            matches!(parse("!archive a~k3x9z2 b~k3x9z3", &c), Some(Command::Bad(w)) if w.contains("too many"))
        );
    }

    #[test]
    fn reading_is_an_action() {
        let c = catalog();
        assert_eq!(
            parse("!tree", &c),
            Some(Command::Call {
                action: "space.tree".into(),
                input: json!({})
            })
        );
        assert_eq!(
            parse("!help expert", &c),
            Some(Command::Call {
                action: "action.list".into(),
                input: json!({"category": "expert"})
            })
        );
        assert_eq!(
            parse("!view k3x9z2", &c),
            Some(Command::Call {
                action: "space.view".into(),
                input: json!({"node": "k3x9z2"})
            })
        );
        assert_eq!(
            parse("!list", &c),
            Some(Command::Call {
                action: "space.list".into(),
                input: json!({})
            })
        );
    }

    #[test]
    fn any_catalog_action_is_a_command() {
        let c = catalog();
        assert_eq!(
            parse(
                r#"!space.rename node=k3x9z2 name="Dupont SA" keep_slug=true"#,
                &c
            ),
            Some(Command::Call {
                action: "space.rename".into(),
                input: json!({"node": "k3x9z2", "name": "Dupont SA", "keep_slug": true})
            })
        );
        assert_eq!(
            parse("!rename k3x9z2 Dupont SA keep_slug=true", &c),
            Some(Command::Call {
                action: "space.rename".into(),
                input: json!({"node": "k3x9z2", "name": "Dupont SA", "keep_slug": true})
            })
        );
    }

    #[test]
    fn help_shows_the_main_actions_by_their_command() {
        let out = json!({"category": "main", "actions": [
            {"name": "space.create", "command": "create", "category": "main", "summary": "Create a space.", "args": ["kind", "name..."]}
        ]});
        let h = render_help(&out);
        assert!(
            h.body
                .contains("!create <kind> <name…> — Create a space. [space.create]"),
            "{}",
            h.body
        );
        assert!(h.body.contains("!help expert"));
        let tree = json!({"spaces": [{"id": "acme~ab12cd", "name": "Acme", "kind": "org", "depth": 0, "room": "!r:x"},
                                      {"id": "web~cd34ef", "name": "Web", "kind": "project", "depth": 1, "room": null}]});
        let r = render_read("example.org", "space.tree", &tree).unwrap();
        assert!(
            r.body
                .contains("• Acme (org) acme~ab12cd https://matrix.to/#/!r:x?via=example.org")
        );
        assert!(r.body.contains("  • Web (project) web~cd34ef"));
        assert!(render_read("example.org", "space.create", &json!({})).is_none());
    }

    #[test]
    fn quoted_words_stay_together() {
        assert_eq!(
            tokenize(r#"new task "Fix the header" under x"#),
            vec!["new", "task", "Fix the header", "under", "x"]
        );
        assert_eq!(escape("<b>&"), "&lt;b&gt;&amp;");
    }
}
