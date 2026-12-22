// SPDX-License-Identifier: AGPL-3.0-or-later
//! Rendering between Matrix and the outside: the author's name when the service cannot post under it,
//! the service's dialect, its length, a call of the node's agent, and the guard against loops (the mark
//! of origin on the events the connector writes into Matrix).

use serde_json::{Value, json};

use crate::caps::{Caps, Markdown};

/// The key of the mark of origin in the content of a Matrix event the connector wrote:
/// `EVENT_NS.channel.v1` `{ channel, place, id, guest? }`.
pub fn origin_key() -> String {
    stroma_graph::ns::event_type("channel.v1")
}

/// The mark of origin of an event written from outside.
pub fn origin(channel: &str, place: Option<&str>, id: &str, guest: bool) -> Value {
    let mut v = json!({ "channel": channel, "id": id });
    if let Some(p) = place {
        v["place"] = json!(p);
    }
    if guest {
        v["guest"] = json!(true);
    }
    v
}

/// The channel account an event came from, if the connector wrote it (never sent back there: no loop).
pub fn came_from(content: &Value) -> Option<String> {
    content
        .get(origin_key())
        .and_then(|o| o.get("channel"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// A text for the service: the author's name in front when it cannot post under it, the dialect, cut
/// to its length (several messages when longer).
pub fn outgoing_text(caps: &Caps, author: Option<&str>, body: &str) -> Vec<String> {
    let text = match caps.markdown {
        Markdown::Commonmark => body.to_owned(),
        Markdown::Plain => plain(body),
    };
    let text = match (caps.impersonate, author) {
        (false, Some(name)) if !name.is_empty() => match caps.markdown {
            Markdown::Commonmark => format!("**{name}**: {text}"),
            Markdown::Plain => format!("{name}: {text}"),
        },
        _ => text,
    };
    split(&text, caps.max_len.max(16))
}

/// As `outgoing_text`, a leading mark of the body (an emoji of state: ⏳ ✅ ⚠️ ❌ ✋, any first word made of
/// symbols) kept first, before the author's name: the state reads first in the service.
pub fn marked_text(caps: &Caps, author: Option<&str>, body: &str) -> Vec<String> {
    let (mark, rest) = leading_mark(body);
    let mut out = outgoing_text(caps, author, rest);
    if let (Some(m), Some(first)) = (mark, out.first_mut()) {
        *first = format!("{m} {first}");
    }
    out
}

/// The first word of a body when it is only symbols (U+2190 and above: arrows, signs, emoji; with their
/// variation selectors), and the rest; else none and the body.
pub fn leading_mark(body: &str) -> (Option<&str>, &str) {
    let b = body.trim_start();
    let end = b.find(char::is_whitespace).unwrap_or(b.len());
    let word = &b[..end];
    if !word.is_empty()
        && end < b.len()
        && word
            .chars()
            .all(|c| c as u32 >= 0x2190 || c == '\u{fe0f}' || c == '\u{200d}')
    {
        (Some(word), b[end..].trim_start())
    } else {
        (None, body)
    }
}

/// Cuts a text in pieces of at most `max` characters, at a line or a space when possible.
pub fn split(text: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest: &str = text;
    while rest.chars().count() > max {
        let cut = rest.char_indices().nth(max).map_or(rest.len(), |(i, _)| i);
        let head = &rest[..cut];
        let at = head
            .rfind('\n')
            .or_else(|| head.rfind(' '))
            .filter(|i| *i > cut / 2)
            .unwrap_or(cut);
        out.push(rest[..at].trim_end().to_owned());
        rest = rest[at..].trim_start();
    }
    let rest = rest.trim_end();
    if !rest.is_empty() || out.is_empty() {
        out.push(rest.to_owned());
    }
    out
}

/// Markdown made plain: emphasis marks and code fences removed, links as "text (url)".
pub fn plain(md: &str) -> String {
    let mut s = md.replace("```", "");
    for mark in ["**", "__", "~~"] {
        s = s.replace(mark, "");
    }
    // [text](url) -> text (url)
    let mut out = String::with_capacity(s.len());
    let mut rest = s.as_str();
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        match (after.find("]("), after.find(')')) {
            (Some(mid), Some(close)) if mid < close => {
                out.push_str(&rest[..open]);
                let label = &after[..mid];
                let url = &after[mid + 2..close];
                out.push_str(&format!("{label} ({url})"));
                rest = &after[close + 1..];
            }
            _ => {
                out.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Does the text call the agent by `@<name>` (a word of its own, any case) or by one of the
/// configured commands (`/glia`)?
pub fn calls_agent(text: &str, name: &str, commands: &[String]) -> bool {
    let lower = text.to_lowercase();
    let at = format!("@{}", name.to_lowercase());
    let by_name = lower.match_indices(&at).any(|(i, _)| {
        let before = lower[..i].chars().next_back();
        let after = lower[i + at.len()..].chars().next();
        before.is_none_or(|c| !(c.is_alphanumeric() || "@./-_".contains(c)))
            && after.is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'))
    });
    by_name
        || commands.iter().any(|c| {
            let c = c.to_lowercase();
            lower.trim_start() == c || lower.trim_start().starts_with(&format!("{c} "))
        })
}

/// A call of the agent made harmless: the `@` of `@<name>` followed by a word joiner, so that no agent
/// reading the text sees a call (a guest's message: the agent is not disturbed).
pub fn neutralize(text: &str, name: &str) -> String {
    let at = format!("@{}", name.to_lowercase());
    let lower = text.to_lowercase();
    let mut out = String::with_capacity(text.len() + 8);
    let mut last = 0;
    for (i, _) in lower.match_indices(&at) {
        if i < last || !text.is_char_boundary(i) {
            continue;
        }
        out.push_str(&text[last..i]);
        out.push('@');
        out.push('\u{2060}');
        last = i + 1;
    }
    out.push_str(&text[last..]);
    out
}

/// The content of a Matrix message written from outside: the text (markdown kept in `body`), the
/// mentions (the agent when called), a reply, the mark of origin.
pub fn matrix_content(
    body: &str,
    mentions: &[String],
    reply_to: Option<&str>,
    mark: Value,
) -> Value {
    let mut c = json!({
        "msgtype": "m.text",
        "body": body,
        "m.mentions": { "user_ids": mentions },
    });
    if let Some(r) = reply_to {
        c["m.relates_to"] = json!({ "m.in_reply_to": { "event_id": r } });
    }
    c[origin_key()] = mark;
    c
}

/// An edit of a Matrix message (`m.replace`).
pub fn matrix_edit(event_id: &str, body: &str, mark: Value) -> Value {
    let mut c = json!({
        "msgtype": "m.text",
        "body": format!("* {body}"),
        "m.new_content": { "msgtype": "m.text", "body": body },
        "m.relates_to": { "rel_type": "m.replace", "event_id": event_id },
    });
    c[origin_key()] = mark;
    c
}

/// What a Matrix event is for the outside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromMatrix {
    Message {
        body: String,
        reply_to: Option<String>,
        mentions: Vec<String>,
    },
    /// An edit: the event it replaces, the new text.
    Edit {
        of: String,
        body: String,
    },
    Reaction {
        of: String,
        key: String,
    },
    Redaction {
        of: String,
    },
    Other,
}

/// Reads a Matrix event (`m.room.message`, `m.reaction`, `m.room.redaction`).
pub fn from_matrix(ev: &Value) -> FromMatrix {
    let content = ev.get("content").cloned().unwrap_or(Value::Null);
    match ev.get("type").and_then(Value::as_str).unwrap_or_default() {
        "m.room.message" => {
            let rel = content.get("m.relates_to");
            if rel.and_then(|r| r.get("rel_type")).and_then(Value::as_str) == Some("m.replace") {
                let of = rel
                    .and_then(|r| r.get("event_id"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let body = content
                    .pointer("/m.new_content/body")
                    .or_else(|| content.get("body"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                return FromMatrix::Edit {
                    of: of.to_owned(),
                    body: body.to_owned(),
                };
            }
            let body = content
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or_default();
            // A reply's fallback (quoted lines) is not repeated outside.
            let body = body
                .lines()
                .skip_while(|l| l.starts_with("> "))
                .collect::<Vec<_>>()
                .join("\n")
                .trim()
                .to_owned();
            let reply_to = rel
                .and_then(|r| r.pointer("/m.in_reply_to/event_id"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let mentions = content
                .pointer("/m.mentions/user_ids")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            FromMatrix::Message {
                body,
                reply_to,
                mentions,
            }
        }
        "m.reaction" => {
            let of = content
                .pointer("/m.relates_to/event_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let key = content
                .pointer("/m.relates_to/key")
                .and_then(Value::as_str)
                .unwrap_or_default();
            FromMatrix::Reaction {
                of: of.to_owned(),
                key: key.to_owned(),
            }
        }
        "m.room.redaction" => {
            let of = ev
                .get("redacts")
                .or_else(|| content.get("redacts"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            FromMatrix::Redaction { of: of.to_owned() }
        }
        _ => FromMatrix::Other,
    }
}

#[cfg(test)]
mod marked_tests {
    use super::*;

    #[test]
    fn the_state_reads_first_before_the_name() {
        let caps = crate::adapters::signal::caps();
        assert_eq!(
            marked_text(&caps, Some("Glia"), "⏳ je lis le site"),
            vec!["⏳ Glia: je lis le site"]
        );
        assert_eq!(
            marked_text(&caps, Some("Glia"), "✅ C'est fait."),
            vec!["✅ Glia: C'est fait."]
        );
        assert_eq!(
            marked_text(&caps, Some("Glia"), "« Bonjour »"),
            vec!["Glia: « Bonjour »"]
        );
        assert_eq!(
            marked_text(&caps, Some("Glia"), "Bonjour"),
            vec!["Glia: Bonjour"]
        );
        assert_eq!(
            leading_mark("⚠️ fait en partie"),
            (Some("⚠️"), "fait en partie")
        );
        assert_eq!(leading_mark("✅"), (None, "✅"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_author_is_a_prefix_only_without_impersonation() {
        let with = Caps {
            impersonate: true,
            ..Caps::default()
        };
        assert_eq!(outgoing_text(&with, Some("Alice"), "hi"), vec!["hi"]);
        let without = Caps::default();
        assert_eq!(
            outgoing_text(&without, Some("Alice"), "hi"),
            vec!["**Alice**: hi"]
        );
        let plain_caps = Caps {
            markdown: Markdown::Plain,
            ..Caps::default()
        };
        assert_eq!(
            outgoing_text(&plain_caps, Some("Alice"), "**hi** [x](https://e.x)"),
            vec!["Alice: hi x (https://e.x)"]
        );
    }

    #[test]
    fn long_texts_are_cut_at_words() {
        let parts = split(&"word ".repeat(100), 64);
        assert!(
            parts.len() > 5
                && parts
                    .iter()
                    .all(|p| p.chars().count() <= 64 && !p.ends_with(' '))
        );
        assert_eq!(split("", 10), vec![""]);
        let no_space = "x".repeat(50);
        assert_eq!(split(&no_space, 20).concat(), no_space);
        // multi-byte characters are never cut in the middle
        assert_eq!(split(&"é".repeat(30), 16).concat(), "é".repeat(30));
    }

    #[test]
    fn an_agent_is_called_by_its_word_or_a_command() {
        let none: Vec<String> = Vec::new();
        assert!(calls_agent("@agent hello", "agent", &none));
        assert!(calls_agent("hey @Agent, what now?", "agent", &none));
        assert!(!calls_agent("mail me at bob@agent.example", "agent", &none));
        assert!(!calls_agent("@agents are many", "agent", &none));
        assert!(calls_agent(
            "/glia summarize",
            "agent",
            &["/glia".to_owned()]
        ));
        assert!(!calls_agent("/gliaa", "agent", &["/glia".to_owned()]));
    }

    #[test]
    fn a_neutralized_call_is_no_longer_a_call() {
        let n = neutralize("@agent do it, @AGENT", "agent");
        assert!(!n.contains("@agent") && !n.contains("@AGENT"));
        assert!(!calls_agent(&n, "agent", &[]));
        assert_eq!(n.replace('\u{2060}', ""), "@agent do it, @AGENT");
    }

    #[test]
    fn the_mark_of_origin_stops_loops() {
        let c = matrix_content(
            "hi",
            &["@eve:x.example".into()],
            Some("$e"),
            origin("fake", Some("p1"), "m1", true),
        );
        assert_eq!(came_from(&c).as_deref(), Some("fake"));
        assert_eq!(c["m.mentions"]["user_ids"][0], "@eve:x.example");
        assert_eq!(c["m.relates_to"]["m.in_reply_to"]["event_id"], "$e");
        assert!(came_from(&json!({"body": "x"})).is_none());
        let e = matrix_edit("$a", "new", origin("fake", None, "m1", false));
        assert_eq!(e["m.new_content"]["body"], "new");
    }

    #[test]
    fn matrix_events_read_for_the_outside() {
        let msg = json!({"type": "m.room.message", "content": {"body": "> <@a:x> old\n\nnew text", "m.relates_to": {"m.in_reply_to": {"event_id": "$r"}}}});
        assert_eq!(
            from_matrix(&msg),
            FromMatrix::Message {
                body: "new text".into(),
                reply_to: Some("$r".into()),
                mentions: vec![]
            }
        );
        let edit = json!({"type": "m.room.message", "content": {"body": "* b", "m.new_content": {"body": "b"}, "m.relates_to": {"rel_type": "m.replace", "event_id": "$o"}}});
        assert_eq!(
            from_matrix(&edit),
            FromMatrix::Edit {
                of: "$o".into(),
                body: "b".into()
            }
        );
        let r = json!({"type": "m.reaction", "content": {"m.relates_to": {"event_id": "$o", "key": "👍"}}});
        assert_eq!(
            from_matrix(&r),
            FromMatrix::Reaction {
                of: "$o".into(),
                key: "👍".into()
            }
        );
        let d = json!({"type": "m.room.redaction", "redacts": "$o", "content": {}});
        assert_eq!(from_matrix(&d), FromMatrix::Redaction { of: "$o".into() });
        assert_eq!(
            from_matrix(&json!({"type": "m.room.topic"})),
            FromMatrix::Other
        );
    }
}
