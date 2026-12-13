// SPDX-License-Identifier: AGPL-3.0-or-later
//! What Stroma says about a call, in plain words (stroma-18).
//!
//! Every message of Stroma (the command center, Impulse, the journal line of a
//! space's room) names the action by its label (`Move a space`), the spaces
//! and the people by their names, and never shows raw JSON or a call's ID:
//! those are in the event's metadata (`call_id`, `node`…), for clients and
//! scripts. An action says what it did with `done` in its manifest
//! (`{node} moved under {to}.`); without it, `Done: <label>`.

use std::collections::BTreeMap;

use serde_json::Value;
use stroma_graph::UserId;

use crate::ActionDescriptor;
use crate::manifest::placeholders;
use crate::ports::names::{Names, person_name};

/// The longest value told in a message; longer ones are cut with "…".
const MAX_VALUE: usize = 120;

/// Its name for people: its `label`, else its name with spaces (`space move`).
pub fn label(d: &ActionDescriptor) -> String {
    d.label
        .clone()
        .unwrap_or_else(|| d.name.replace(['.', '_'], " "))
}

/// Same, from the catalog when the action may be unknown there.
pub fn label_of(catalog: &crate::Catalog, action: &str) -> String {
    catalog
        .get(action)
        .map(|d| label(&d))
        .unwrap_or_else(|| action.replace(['.', '_'], " "))
}

fn cut(s: &str) -> String {
    if s.chars().count() <= MAX_VALUE {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(MAX_VALUE).collect();
    out.push('…');
    out
}

/// Whether a string is a Matrix user ID (`@local:server`).
fn looks_like_user(s: &str) -> bool {
    s.starts_with('@') && s.contains(':') && !s.contains(char::is_whitespace)
}

/// The input told in words, field by field: a space by its name, a person by
/// their name, a secret never, `null` as "the top level" for a space.
pub async fn told(
    d: &ActionDescriptor,
    input: &Value,
    names: &dyn Names,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(obj) = input.as_object() else {
        return out;
    };
    let props = d.input_schema.get("properties").and_then(Value::as_object);
    for (k, v) in obj {
        let schema = props.and_then(|p| p.get(k));
        if schema
            .and_then(|s| s.get("writeOnly"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            continue;
        }
        let space = d.targets.iter().any(|t| &t.field == k);
        let word = match v {
            Value::Null if space => "the top level".to_owned(),
            Value::Null => continue,
            Value::String(s) if space => names.space(s).await.unwrap_or_else(|| s.clone()),
            Value::String(s) if looks_like_user(s) => match UserId::parse(s) {
                Ok(u) => person_name(names, &u).await,
                Err(_) => s.clone(),
            },
            Value::String(s) => s.clone(),
            Value::Bool(b) => if *b { "yes" } else { "no" }.to_owned(),
            Value::Number(n) => n.to_string(),
            Value::Array(a) => {
                let mut words = Vec::new();
                for x in a {
                    match x {
                        Value::String(s) if space => {
                            words.push(names.space(s).await.unwrap_or_else(|| s.clone()));
                        }
                        Value::String(s) => words.push(s.clone()),
                        other => words.push(other.to_string()),
                    }
                }
                words.join(", ")
            }
            Value::Object(o) => format!("{} settings", o.len()),
        };
        out.insert(k.clone(), cut(&word));
    }
    out
}

/// Fills `{field}` from `told` (and `{node}` from the call's space).
pub fn fill(template: &str, told: &BTreeMap<String, String>, node: Option<&str>) -> String {
    let mut out = template.to_owned();
    let fields: Vec<String> = placeholders(template).map(str::to_owned).collect();
    for f in fields {
        let v = told
            .get(&f)
            .cloned()
            .or_else(|| (f == "node").then(|| node.map(str::to_owned)).flatten())
            .unwrap_or_else(|| "—".to_owned());
        out = out.replace(&format!("{{{f}}}"), &v);
    }
    out
}

/// The input in a short line: `name: Homepage, under: Website redesign`.
pub fn line(d: &ActionDescriptor, told: &BTreeMap<String, String>) -> String {
    // The schema's order (required first), with each field's title when it has one.
    let props = d.input_schema.get("properties").and_then(Value::as_object);
    let mut keys: Vec<&String> = told.keys().collect();
    if let Some(p) = props {
        keys.sort_by_key(|k| p.keys().position(|x| x == *k).unwrap_or(usize::MAX));
    }
    keys.iter()
        .map(|k| {
            let title = props
                .and_then(|p| p.get(*k))
                .and_then(|s| s.get("title"))
                .and_then(Value::as_str)
                .map_or_else(|| k.replace('_', " "), str::to_lowercase);
            format!("{title}: {}", told[*k])
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// What Stroma says once a call is done.
pub fn done(d: &ActionDescriptor, told: &BTreeMap<String, String>, node: Option<&str>) -> String {
    match &d.done {
        Some(t) => fill(t, told, node),
        None => match node {
            Some(n) => format!("Done: {} ({n}).", label(d)),
            None => format!("Done: {}.", label(d)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::names::NoNames;
    use async_trait::async_trait;
    use serde_json::json;

    #[derive(Debug)]
    struct Book;

    #[async_trait]
    impl Names for Book {
        async fn space(&self, r: &str) -> Option<String> {
            match r {
                "dupont~k1" => Some("Dupont Bakery".into()),
                "clients~k2" | "k2" => Some("Clients".into()),
                _ => None,
            }
        }
        async fn person(&self, u: &UserId) -> Option<String> {
            (u.as_str() == "@tom:acme.example").then(|| "Tom".into())
        }
    }

    fn desc(m: &crate::manifest::ActionManifest) -> ActionDescriptor {
        let c = crate::Catalog::empty();
        c.register(m.to_schema(false), crate::ExecutorRef::builtin())
            .unwrap();
        (*c.get(&m.id).unwrap()).clone()
    }

    fn mv() -> ActionDescriptor {
        let m = crate::manifest::ActionManifest::parse(
            "id = \"space.move\"\nlabel = \"Move a space\"\ndone = \"{node} moved under {to}.\"\n[input]\nnode = \"node:manage\"\nto = \"node:contribute\"\n",
            &|_| None,
        )
        .unwrap();
        desc(&m)
    }

    #[tokio::test]
    async fn names_replace_identifiers() {
        let d = mv();
        let t = told(&d, &json!({ "node": "dupont~k1", "to": "k2" }), &Book).await;
        assert_eq!(
            done(&d, &t, t.get("node").map(String::as_str)),
            "Dupont Bakery moved under Clients."
        );
        assert_eq!(line(&d, &t), "node: Dupont Bakery, to: Clients");
        let t = told(&d, &json!({ "node": "dupont~k1", "to": null }), &Book).await;
        assert_eq!(t["to"], "the top level");
    }

    #[tokio::test]
    async fn people_secrets_and_fallbacks() {
        let m = crate::manifest::ActionManifest::parse(
            "id = \"role.grant\"\n[input]\nuser = \"string\"\ntoken = \"secret\"\n",
            &|_| None,
        )
        .unwrap();
        let d = desc(&m);
        let t = told(
            &d,
            &json!({ "user": "@tom:acme.example", "token": "s3cr3t" }),
            &Book,
        )
        .await;
        assert_eq!(t.get("user").map(String::as_str), Some("Tom"));
        assert!(!t.contains_key("token"), "a secret is never told");
        assert_eq!(done(&d, &t, None), "Done: role grant.");
        let t = told(&d, &json!({ "user": "@ann:b.example" }), &NoNames).await;
        assert_eq!(t["user"], "@ann:b.example");
    }

    #[test]
    fn templates_name_input_fields_only() {
        let bad = crate::manifest::ActionManifest::parse(
            "id = \"a.b\"\ndone = \"{nope} done\"\n[input]\nx = \"string\"\n",
            &|_| None,
        );
        assert!(bad.is_err());
    }
}
