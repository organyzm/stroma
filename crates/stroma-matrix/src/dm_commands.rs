// SPDX-License-Identifier: AGPL-3.0-or-later
//! Commands sent to @stroma in a direct message (the person's command room).
//!
//! Generated from the catalog: `!<action> field=value …` runs any action of
//! the catalog (`!space.rename node=dupont~k3x9z2 name="Dupont SA"`), and
//! short aliases cover the usual ones. Every command goes through the write
//! path (`Pipeline::call`) as the person who sent it; `!tree` and `!help`
//! only read. Answers are notices with an HTML body; rooms are linked with
//! matrix.to.
//!
//! | alias | action |
//! |---|---|
//! | `!new <kind> <name…> [under <node>]` | space.create |
//! | `!move <node> under <node or top> [from <node>]` | space.move |
//! | `!open <node>` | space.hydrate |
//! | `!archive <node>`, `!restore <node>` | space.archive, space.restore |
//! | `!kind <node> <kind>` | space.set_kind |
//! | `!rename <node> <name…>` | space.rename |
//! | `!adopt <room> <kind> [under <node>]` | space.adopt (room and its children) |
//! | `!grant <node> <@user:server> <role>`, `!revoke <node> <@user:server>` | role.grant, role.revoke (stroma-authz) |
//! | `!visibility <node> private\|internal\|public` | space.set_visibility (stroma-authz) |
//! | `!vouch <node> <@user:server> <master key>` | member.vouch (stroma-requests) |
//! | `!tree [node]`, `!help` | read only |
//! | `!secure` | opens the person's encrypted command room with Stroma's device |
//!
//! French keywords are accepted too (`sous`, `racine`, `depuis`); `!create` is `!new`.
//!
//! Where a command comes from decides how far it is trusted: here (an
//! unencrypted direct message with @stroma, D13) the homeserver vouches for the
//! sender ([`Proof::Server`](stroma_graph::Proof)); the same commands sent in
//! the encrypted command room (stroma-requests) are checked from the person's
//! device (rule R3). Actions listed in the model's `device:` need the latter.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};
use stroma_actions::{CallOutcome, CallRequest, Catalog, Pipeline};
use stroma_graph::actions::{
    SPACE_ARCHIVE, SPACE_CREATE, SPACE_HYDRATE, SPACE_MOVE, SPACE_RENAME, SPACE_RESTORE,
    SPACE_SET_KIND,
};
use stroma_graph::{Actor, KindName, Node, NodeKey, NodeRef, UserId};

use crate::{MatrixCtx, SyncError, adopt, describe_failure};

/// Aliases and the action each one runs.
pub const ALIASES: [(&str, &str); 11] = [
    ("new", SPACE_CREATE),
    ("move", SPACE_MOVE),
    ("open", SPACE_HYDRATE),
    ("archive", SPACE_ARCHIVE),
    ("restore", SPACE_RESTORE),
    ("kind", SPACE_SET_KIND),
    ("rename", SPACE_RENAME),
    // Actions of stroma-authz (registered in the catalog by the daemon).
    ("grant", "role.grant"),
    ("revoke", "role.revoke"),
    ("visibility", "space.set_visibility"),
    // Action of stroma-requests.
    ("vouch", "member.vouch"),
];

/// A parsed command.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Help,
    Tree(Option<String>),
    Call {
        action: String,
        input: Value,
    },
    Adopt {
        room: String,
        kind: String,
        under: Option<String>,
    },
    /// Open (again) the encrypted command room with Stroma's device.
    Secure,
    /// Not understood: the message explains why.
    Bad(String),
}

const UNDER: [&str; 5] = ["under", "sous", "to", "vers", "in"];
const NEW_UNDER: [&str; 3] = ["under", "sous", "dans"];
const FROM: [&str; 2] = ["from", "depuis"];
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

fn split_at_keyword<'a>(
    args: &'a [String],
    words: &[&str],
) -> (&'a [String], Option<&'a [String]>) {
    match args
        .iter()
        .position(|a| words.contains(&a.to_lowercase().as_str()))
    {
        Some(i) => (&args[..i], Some(&args[i + 1..])),
        None => (args, None),
    }
}

/// Parses a message; `None` when it is not a command (does not start with `!`).
pub fn parse(body: &str, catalog: &Catalog) -> Option<Command> {
    let body = body.trim();
    let rest = body.strip_prefix('!')?;
    let tokens = tokenize(rest);
    let (head, args) = tokens.split_first()?;
    let head = head.to_lowercase();
    let need = |n: usize, usage: &str| -> Result<(), Command> {
        if args.len() < n {
            Err(Command::Bad(format!("usage: {usage}")))
        } else {
            Ok(())
        }
    };
    let cmd = match head.as_str() {
        "help" | "aide" => Command::Help,
        "tree" | "arbre" => Command::Tree(args.first().cloned()),
        "secure" | "securise" | "sécurisé" => Command::Secure,
        "new" | "nouveau" | "create" | "creer" | "créer" => {
            if let Err(e) = need(2, "!new <kind> <name> [under <node>]") {
                return Some(e);
            }
            let (name, under) = split_at_keyword(&args[1..], &NEW_UNDER);
            let mut input = json!({ "kind": args[0], "name": name.join(" ") });
            if let Some(p) = under.and_then(|u| u.first()) {
                input["parent"] = json!(p);
            }
            Command::Call {
                action: SPACE_CREATE.into(),
                input,
            }
        }
        "move" | "deplacer" | "déplacer" => {
            if let Err(e) = need(3, "!move <node> under <node or top> [from <node>]") {
                return Some(e);
            }
            let (before_from, from) = split_at_keyword(args, &FROM);
            let (node, to) = split_at_keyword(before_from, &UNDER);
            let (Some(node), Some(to)) = (node.first(), to.and_then(|t| t.first())) else {
                return Some(Command::Bad(
                    "usage: !move <node> under <node or top> [from <node>]".into(),
                ));
            };
            let mut input = json!({ "node": node });
            input["to"] = if TOP.contains(&to.to_lowercase().as_str()) {
                Value::Null
            } else {
                json!(to)
            };
            if let Some(f) = from.and_then(|f| f.first()) {
                input["from"] = json!(f);
            }
            Command::Call {
                action: SPACE_MOVE.into(),
                input,
            }
        }
        "open" | "ouvrir" | "archive" | "archiver" | "restore" | "restaurer" => {
            if let Err(e) = need(1, &format!("!{head} <node>")) {
                return Some(e);
            }
            let action = match head.as_str() {
                "open" | "ouvrir" => SPACE_HYDRATE,
                "archive" | "archiver" => SPACE_ARCHIVE,
                _ => SPACE_RESTORE,
            };
            Command::Call {
                action: action.into(),
                input: json!({ "node": args[0] }),
            }
        }
        "kind" | "genre" => {
            if let Err(e) = need(2, "!kind <node> <kind>") {
                return Some(e);
            }
            Command::Call {
                action: SPACE_SET_KIND.into(),
                input: json!({ "node": args[0], "kind": args[1] }),
            }
        }
        "rename" | "renommer" => {
            if let Err(e) = need(2, "!rename <node> <name>") {
                return Some(e);
            }
            Command::Call {
                action: SPACE_RENAME.into(),
                input: json!({ "node": args[0], "name": args[1..].join(" ") }),
            }
        }
        "grant" | "donner" => {
            if let Err(e) = need(3, "!grant <node> <@user:server> <role>") {
                return Some(e);
            }
            Command::Call {
                action: "role.grant".into(),
                input: json!({ "node": args[0], "user": args[1], "role": args[2].to_lowercase() }),
            }
        }
        "revoke" | "retirer" => {
            if let Err(e) = need(2, "!revoke <node> <@user:server>") {
                return Some(e);
            }
            Command::Call {
                action: "role.revoke".into(),
                input: json!({ "node": args[0], "user": args[1] }),
            }
        }
        "visibility" | "visibilite" | "visibilité" => {
            if let Err(e) = need(2, "!visibility <node> private|internal|public") {
                return Some(e);
            }
            Command::Call {
                action: "space.set_visibility".into(),
                input: json!({ "node": args[0], "visibility": args[1].to_lowercase() }),
            }
        }
        "vouch" | "attester" => {
            if let Err(e) = need(3, "!vouch <node> <@user:server> <master key>") {
                return Some(e);
            }
            Command::Call {
                action: "member.vouch".into(),
                input: json!({ "node": args[0], "user": args[1], "master_key": args[2] }),
            }
        }
        "adopt" | "adopter" => {
            if let Err(e) = need(2, "!adopt <room> <kind> [under <node>]") {
                return Some(e);
            }
            let (_, under) = split_at_keyword(&args[2..], &UNDER);
            Command::Adopt {
                room: args[0].clone(),
                kind: args[1].clone(),
                under: under.and_then(|u| u.first()).cloned(),
            }
        }
        name => match catalog.get(name) {
            Some(_) => match generic_input(args) {
                // A message stays in the room's history: secrets go through the API.
                Ok(input) if catalog.redact(name, &input) != input => Command::Bad(format!(
                    "!{name}: secrets are never sent in a message (they would stay in the room); set them through the API (POST /_stroma/v0/actions/{name})"
                )),
                Ok(input) => Command::Call {
                    action: name.to_owned(),
                    input,
                },
                Err(e) => Command::Bad(e),
            },
            None => Command::Bad(format!("unknown command !{name}: try !help")),
        },
    };
    Some(cmd)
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

/// The help, generated from the catalog.
pub fn help(catalog: &Catalog) -> Reply {
    let mut body = String::from("Stroma commands (any action: !<action> field=value …)\n");
    let mut html = String::from(
        "<p><b>Stroma commands</b> (any action: <code>!&lt;action&gt; field=value …</code>)</p><ul>",
    );
    for d in catalog.list() {
        let alias = ALIASES
            .iter()
            .find(|(_, a)| *a == d.name)
            .map(|(al, _)| format!(" (!{al})"))
            .unwrap_or_default();
        let required: BTreeSet<&str> = d
            .input_schema
            .get("required")
            .and_then(Value::as_array)
            .map(|r| r.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let fields: Vec<String> = d
            .input_schema
            .get("properties")
            .and_then(Value::as_object)
            .map(|p| {
                p.keys()
                    .map(|k| {
                        if required.contains(k.as_str()) {
                            k.clone()
                        } else {
                            format!("[{k}]")
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        body.push_str(&format!(
            "!{}{alias} {} — {}\n",
            d.name,
            fields.join(" "),
            d.summary
        ));
        html.push_str(&format!(
            "<li><code>!{}</code>{} <code>{}</code> — {}</li>",
            escape(&d.name),
            escape(&alias),
            escape(&fields.join(" ")),
            escape(&d.summary)
        ));
    }
    body.push_str("!tree [node] — the tree; !adopt <room> <kind> [under <node>] — bring an existing room in; !secure — your encrypted command room\n");
    html.push_str("<li><code>!tree [node]</code> — the tree</li><li><code>!adopt &lt;room&gt; &lt;kind&gt; [under &lt;node&gt;]</code> — bring an existing room (and its children) in</li><li><code>!secure</code> — your encrypted command room with Stroma, where requests are checked from your device</li></ul>");
    Reply { body, html }
}

/// Runs a command for `actor` and returns the answer.
pub async fn run(
    ctx: &MatrixCtx,
    pipeline: &Pipeline,
    actor: &Actor,
    cmd: Command,
) -> Result<Reply, SyncError> {
    Ok(match cmd {
        Command::Help => help(pipeline.catalog()),
        Command::Bad(why) => Reply::text(why),
        Command::Secure => {
            Reply::text("Requests checked from your device are not enabled on this Stroma.")
        }
        Command::Tree(root) => {
            let root = match root.as_deref() {
                None => None,
                Some(text) => match ref_of(ctx, text).await? {
                    Ok(r) => Some(r),
                    Err(e) => return Ok(Reply::text(e)),
                },
            };
            render_tree(ctx, &actor.user, root.as_ref(), 300).await?
        }
        Command::Call { action, input } => {
            let req = CallRequest {
                actor: actor.clone(),
                action: action.clone(),
                input,
            };
            match pipeline.call(req).await {
                Ok(CallOutcome::Done { node, changes, .. }) => {
                    let id = node.map(|n| n.to_string()).unwrap_or_default();
                    let extra = if action == SPACE_HYDRATE {
                        " — its room is being created; you will be invited"
                    } else {
                        ""
                    };
                    Reply::text(format!(
                        "✅ {action} {id}: {} change(s){extra}",
                        changes.len()
                    ))
                }
                Ok(CallOutcome::Held { reason, call_id }) => {
                    Reply::text(format!("⏸ {action} held ({reason}), call {call_id}"))
                }
                Err(f) => Reply::text(format!("⛔ {action}: {}", describe_failure(&f))),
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

/// The tree (or the subtree of `root`) as text and HTML, at most `max` lines.
pub async fn render_tree(
    ctx: &MatrixCtx,
    user: &UserId,
    root: Option<&NodeRef>,
    max: usize,
) -> Result<Reply, SyncError> {
    let mut tx = ctx.store.begin().await?;
    let (tops, mut all) = match root {
        Some(r) => {
            let Some(res) = tx.resolve(r).await? else {
                tx.rollback().await?;
                return Ok(Reply::text(format!("no space {r}")));
            };
            let Some(top) = tx.node(&res.key).await? else {
                tx.rollback().await?;
                return Ok(Reply::text(format!("no space {r}")));
            };
            let below = tx.nodes_below(&res.key).await?;
            (vec![top], below)
        }
        None => {
            let roots = tx.roots().await?;
            let mut below = Vec::new();
            for r in &roots {
                below.extend(tx.nodes_below(&r.key).await?);
            }
            (roots, below)
        }
    };
    tx.rollback().await?;
    all.extend(tops.iter().cloned());
    // Only what the person may view (D25 closed by stroma-authz): a node
    // whose parents are all hidden is shown at the top.
    let keys: Vec<NodeKey> = all.iter().map(|n| n.key.clone()).collect();
    let seen = ctx
        .access
        .visible(user, &keys)
        .await
        .map_err(|e| SyncError::Other(e.to_string()))?;
    all.retain(|n| seen.contains(&n.key));
    let by_key: BTreeMap<NodeKey, Node> = all.into_iter().map(|n| (n.key.clone(), n)).collect();
    let tops: Vec<Node> = by_key
        .values()
        .filter(|n| !n.parents.iter().any(|p| by_key.contains_key(p)))
        .cloned()
        .collect();
    let mut children: BTreeMap<NodeKey, Vec<&Node>> = BTreeMap::new();
    for n in by_key.values() {
        for p in &n.parents {
            children.entry(p.clone()).or_default().push(n);
        }
    }
    for v in children.values_mut() {
        v.sort_by_key(|n| n.name.to_lowercase());
    }
    let via = ctx.matrix.via().to_owned();
    let mut body = String::new();
    let mut html = String::from("<ul>");
    let mut lines = 0;
    #[allow(clippy::too_many_arguments)]
    fn walk(
        n: &Node,
        depth: usize,
        children: &BTreeMap<NodeKey, Vec<&Node>>,
        via: &str,
        body: &mut String,
        html: &mut String,
        lines: &mut usize,
        max: usize,
        path: &mut Vec<NodeKey>,
    ) {
        if *lines >= max
            || body.len() > TREE_BODY_BUDGET
            || html.len() > TREE_HTML_BUDGET
            || path.contains(&n.key)
        {
            return;
        }
        *lines += 1;
        let archived = if n.archived { " [archived]" } else { "" };
        let room = n.hydration.room_id();
        body.push_str(&format!(
            "{}• {} ({}) {}{}{}\n",
            "  ".repeat(depth),
            n.name,
            n.kind,
            n.id(),
            archived,
            room.map(|r| format!(" https://matrix.to/#/{r}?via={via}"))
                .unwrap_or_default()
        ));
        let name = match room {
            Some(r) => format!(
                "<a href=\"https://matrix.to/#/{}?via={}\">{}</a>",
                escape(r.as_str()),
                escape(via),
                escape(&n.name)
            ),
            None => escape(&n.name),
        };
        html.push_str(&format!(
            "<li>{name} <i>{}</i> <code>{}</code>{}",
            escape(n.kind.as_str()),
            escape(&n.id().to_string()),
            archived
        ));
        if let Some(cs) = children.get(&n.key) {
            html.push_str("<ul>");
            path.push(n.key.clone());
            for c in cs {
                walk(c, depth + 1, children, via, body, html, lines, max, path);
            }
            path.pop();
            html.push_str("</ul>");
        }
        html.push_str("</li>");
    }
    // Live spaces first, then archived ones; by name.
    let mut tops = tops;
    tops.sort_by_key(|n| (n.archived, n.name.to_lowercase()));
    for t in &tops {
        let mut path = Vec::new();
        walk(
            t, 0, &children, &via, &mut body, &mut html, &mut lines, max, &mut path,
        );
    }
    html.push_str("</ul>");
    if tops.is_empty() {
        return Ok(Reply::text(
            "Nothing to show: the tree is empty, or you have no role in it yet. !new <kind> <name> creates a space.",
        ));
    }
    if lines >= max || body.len() > TREE_BODY_BUDGET || html.len() > TREE_HTML_BUDGET {
        body.push_str("… (more: ask for a part, e.g. !tree <space>)\n");
        html.push_str("<p>… (more: ask for a part, e.g. <code>!tree &lt;space&gt;</code>)</p>");
    }
    Ok(Reply { body, html })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Catalog {
        Catalog::builtin().unwrap()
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
        let mut c = catalog();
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
    }

    #[test]
    fn aliases_become_catalog_calls() {
        let c = catalog();
        assert_eq!(
            parse("!new project Dupont SA under clients~k3x9z2", &c),
            Some(Command::Call {
                action: "space.create".into(),
                input: json!({"kind": "project", "name": "Dupont SA", "parent": "clients~k3x9z2"})
            })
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
        assert_eq!(parse("!secure", &c), Some(Command::Secure));
        assert_eq!(parse("hello", &c), None);
        assert!(matches!(parse("!frobnicate", &c), Some(Command::Bad(_))));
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
        let h = help(&c);
        for d in c.list() {
            assert!(h.body.contains(&d.name), "{} in help", d.name);
        }
        assert!(h.body.contains("(!move)"));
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
