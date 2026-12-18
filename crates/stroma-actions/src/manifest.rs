// SPDX-License-Identifier: AGPL-3.0-or-later
//! `action.toml`: one action, in a folder of its own (`actions/<namespace>/<id>/`).
//!
//! Every action of Stroma is such a folder (`actions/stroma/…`, embedded in the
//! binary: the socle); actions received later (`action.create`) use the same
//! format. The manifest says what the action is (id, `!command`, category,
//! summary), what it takes (its input: a JSON Schema file or the short form),
//! which input fields name a space and the permission asked there, how it runs
//! (`builtin`: Rust code of Stroma; `http`: a capability's service; `actions`: a
//! sequence of other actions) and what it depends on. See `docs/actions.md`.
//!
//! Converted to the catalog's JSON form: a JSON Schema whose `title` is the id,
//! `description` the summary and `x-stroma` the rest ([`ActionManifest::to_schema`]).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Namespace of the actions Stroma ships (the socle: neither revocable nor editable).
pub const SOCLE_NAMESPACE: &str = "stroma";

/// Pattern of a node reference in a generated schema.
pub const NODE_REF_PATTERN: &str = "^([a-z0-9]+(-[a-z0-9]+)*~)?[0-9a-hjkmnp-tv-z]{4,16}$";

/// How deep composed actions may call one another.
pub const MAX_DEPTH: usize = 4;

/// Where an action is offered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    /// Offered first (`!help`).
    Main,
    /// Offered on demand (`!help expert`).
    #[default]
    Expert,
    /// Never offered: run by Stroma itself or reached by a link (an invitation).
    Internal,
}

impl Category {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Expert => "expert",
            Self::Internal => "internal",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "main" => Some(Self::Main),
            "expert" => Some(Self::Expert),
            "internal" => Some(Self::Internal),
            _ => None,
        }
    }
}

/// What runs an action.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExecutorKind {
    /// Rust code of Stroma (only the socle).
    #[default]
    Builtin,
    /// A capability's HTTP service (signed calls).
    Http,
    /// A sequence of other actions, each checked for who launched it.
    Actions,
}

impl ExecutorKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Http => "http",
            Self::Actions => "actions",
        }
    }
}

/// One step of a composed action (`executor = "actions"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// The action called (declared in `depends_on`).
    pub action: String,
    /// Its input; strings `{{input.x}}`, `{{steps.0.node}}`, `{{steps.0.output.y}}` are replaced
    /// (a whole string by the value, else inside the text).
    #[serde(default)]
    pub input: Value,
    /// Called once per item of this list (`input.owners`, a path like the templates'): `{{item}}` is
    /// the item. Its answers are one entry of `steps` (`steps.N.items`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub for_each: Option<String>,
}

/// An approval the action waits for (the same rule as the model's `approvals:`; the model wins).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalSpec {
    pub by: String,
    #[serde(default)]
    pub when: Option<String>,
    #[serde(default)]
    pub flow: Option<String>,
    #[serde(default)]
    pub params: BTreeMap<String, String>,
    /// The target (its role in the call) whose node `by` is held on (default: the call's node).
    #[serde(default)]
    pub on: Option<String>,
    /// What a decision needs: `device` (default) or `server` (the person's session is enough).
    #[serde(default)]
    pub confirm: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    id: String,
    #[serde(default)]
    former_ids: Vec<String>,
    #[serde(default = "one")]
    version: u32,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    category: Option<Category>,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    done: Option<String>,
    #[serde(default)]
    executor: ExecutorKind,
    #[serde(default)]
    service: Option<String>,
    #[serde(default = "yes")]
    mutates: bool,
    #[serde(default)]
    journal: Option<bool>,
    #[serde(default)]
    output: Option<String>,
    #[serde(default)]
    kinds: Option<Vec<String>>,
    #[serde(default)]
    input: Option<toml::Value>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    keywords: BTreeMap<String, String>,
    #[serde(default)]
    targets: BTreeMap<String, String>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    approval: Option<ApprovalSpec>,
    #[serde(default)]
    device: bool,
    #[serde(default)]
    widget: Option<String>,
    #[serde(default)]
    steps: Vec<RawStep>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStep {
    action: String,
    #[serde(default)]
    input: Option<toml::Value>,
    #[serde(default)]
    for_each: Option<String>,
}

fn one() -> u32 {
    1
}
fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("action {id}: {message}")]
pub struct ManifestError {
    pub id: String,
    pub message: String,
}

/// A parsed, checked `action.toml`.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionManifest {
    pub id: String,
    pub former_ids: Vec<String>,
    pub version: u32,
    pub command: Option<String>,
    pub aliases: Vec<String>,
    pub category: Category,
    pub summary: String,
    /// Its name for people, in messages and widgets (`Move a space`).
    pub label: Option<String>,
    /// What Stroma says once it is done, `{field}` replaced by the input's
    /// value told in words (a space's name, a person's name): `{node} moved under {to}.`
    pub done: Option<String>,
    pub executor: ExecutorKind,
    /// `http`: the capability (a service of the daemon's configuration) that serves it.
    pub service: Option<String>,
    pub mutates: bool,
    pub journal: bool,
    pub output: Option<String>,
    pub kinds: Option<Vec<String>>,
    /// The input's JSON Schema (properties, required, `$defs`…), without title nor `x-stroma`.
    pub input: Value,
    pub args: Vec<String>,
    pub keywords: BTreeMap<String, String>,
    pub targets: BTreeMap<String, String>,
    pub depends_on: Vec<String>,
    pub approval: Option<ApprovalSpec>,
    pub device: bool,
    /// Path of its widget's page in the folder (`widget/index.html`).
    pub widget: Option<String>,
    pub steps: Vec<Step>,
}

/// The `{field}` placeholders of a message template.
pub fn placeholders(template: &str) -> impl Iterator<Item = &str> {
    template.split('{').skip(1).filter_map(|s| {
        let (f, _) = s.split_once('}')?;
        (!f.is_empty()
            && f.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
        .then_some(f)
    })
}

/// Whether `s` is a valid action name: dotted words of letters, digits and `_`.
pub fn valid_action_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 80
        && s.split('.').all(|p| {
            p.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

/// Whether `s` is a valid command word (`create`, `créer`, `add-action`).
pub fn valid_command(s: &str) -> bool {
    s.chars().next().is_some_and(char::is_alphabetic)
        && s.chars().count() <= 32
        && s.chars().all(|c| {
            (c.is_alphabetic() && !c.is_uppercase()) || c.is_ascii_digit() || c == '-' || c == '_'
        })
}

fn valid_permission(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && s.len() <= 40
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// A short type of the `[input]` table: `string`, `integer`, `number`, `boolean`,
/// `object`, `array`, `email`, `secret` (write-only), `node` / `node:<permission>`
/// (a space, a target), `choice:a|b|c`; a trailing `?` makes the field optional.
fn short_field(
    name: &str,
    spec: &str,
    targets: &mut BTreeMap<String, String>,
) -> Result<(Value, bool), String> {
    let (t, optional) = match spec.strip_suffix('?') {
        Some(t) => (t, true),
        None => (spec, false),
    };
    let schema = match t {
        "string" | "integer" | "number" | "boolean" | "object" | "array" => json!({ "type": t }),
        "email" => json!({ "type": "string", "format": "email", "maxLength": 320 }),
        "secret" => json!({ "type": "string", "writeOnly": true, "maxLength": 4096 }),
        _ if t == "node" || t.starts_with("node:") => {
            let permission = t.strip_prefix("node:").unwrap_or("view");
            if !valid_permission(permission) {
                return Err(format!("input.{name}: {permission} is not a permission"));
            }
            targets
                .entry(name.to_owned())
                .or_insert_with(|| permission.to_owned());
            json!({ "type": "string", "pattern": NODE_REF_PATTERN,
                    "description": "A space: slug~key or the key alone." })
        }
        _ if t.starts_with("choice:") => {
            let choices: Vec<&str> = t["choice:".len()..]
                .split('|')
                .filter(|c| !c.is_empty())
                .collect();
            if choices.is_empty() {
                return Err(format!("input.{name}: choice: needs a|b|c"));
            }
            json!({ "type": "string", "enum": choices })
        }
        _ => return Err(format!("input.{name}: unknown type {spec}")),
    };
    Ok((schema, optional))
}

/// The `[input]` table as a JSON Schema: short types, or a table per field with
/// `type`, `required`, `choices`, `secret`, `summary`, `permission` (for `node`).
fn input_from_table(
    table: &Map<String, Value>,
    targets: &mut BTreeMap<String, String>,
) -> Result<Value, String> {
    let mut props = Map::new();
    let mut required = Vec::new();
    for (k, v) in table {
        if !valid_permission(k) {
            return Err(format!(
                "input.{k}: field names are lowercase letters, digits and _"
            ));
        }
        let (schema, optional) = match v {
            Value::String(spec) => short_field(k, spec, targets)?,
            Value::Object(m) => {
                let mut t = m
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("string")
                    .to_owned();
                if t == "node"
                    && let Some(p) = m.get("permission").and_then(Value::as_str)
                {
                    t = format!("node:{p}");
                }
                if let Some(c) = m.get("choices").and_then(Value::as_array) {
                    t = format!(
                        "choice:{}",
                        c.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join("|")
                    );
                }
                if m.get("secret").and_then(Value::as_bool) == Some(true) {
                    t = "secret".to_owned();
                }
                let (mut s, _) = short_field(k, &t, targets)?;
                if let Some(d) = m.get("summary").and_then(Value::as_str) {
                    s["description"] = json!(d);
                }
                let optional = m.get("required").and_then(Value::as_bool) == Some(false);
                (s, optional)
            }
            _ => return Err(format!("input.{k}: a type name or a table")),
        };
        props.insert(k.clone(), schema);
        if !optional {
            required.push(Value::String(k.clone()));
        }
    }
    Ok(json!({ "type": "object", "additionalProperties": false,
               "required": required, "properties": props }))
}

fn to_json(v: &toml::Value) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

impl ActionManifest {
    /// Parses an `action.toml`; `file` reads another file of the folder (the
    /// input schema named by `input = "…"`).
    pub fn parse(text: &str, file: &dyn Fn(&str) -> Option<String>) -> Result<Self, ManifestError> {
        let raw: Raw = toml::from_str(text).map_err(|e| ManifestError {
            id: "?".into(),
            message: e.to_string(),
        })?;
        let id = raw.id.clone();
        let err = |message: String| ManifestError {
            id: id.clone(),
            message,
        };
        if !valid_action_name(&raw.id) {
            return Err(err(
                "id: dotted words of lowercase letters, digits and _".into()
            ));
        }
        for f in &raw.former_ids {
            if !valid_action_name(f) {
                return Err(err(format!("former id {f} is not an action name")));
            }
        }
        for c in raw.command.iter().chain(raw.aliases.iter()) {
            if !valid_command(c) {
                return Err(err(format!(
                    "command {c}: lowercase letters, digits, - and _, starting with a letter"
                )));
            }
        }
        let mut targets = raw.targets.clone();
        for (f, p) in &targets {
            if !valid_permission(p) {
                return Err(err(format!("targets.{f}: {p} is not a permission")));
            }
        }
        let input = match raw.input.as_ref().map(to_json) {
            None => json!({ "type": "object", "additionalProperties": false, "properties": {} }),
            Some(Value::String(path)) => {
                let text = file(&path).ok_or_else(|| err(format!("input: no file {path}")))?;
                let v: Value =
                    serde_json::from_str(&text).map_err(|e| err(format!("{path}: {e}")))?;
                if !v.is_object() {
                    return Err(err(format!("{path}: not a JSON Schema object")));
                }
                v
            }
            Some(Value::Object(m)) => input_from_table(&m, &mut targets).map_err(err)?,
            Some(_) => return Err(err("input: a file name or a table".into())),
        };
        let props = input.get("properties").and_then(Value::as_object);
        for f in targets.keys() {
            if !props.is_some_and(|p| p.contains_key(f)) {
                return Err(err(format!("target {f} is not an input field")));
            }
        }
        for a in raw.args.iter().chain(raw.keywords.values()) {
            let f = a.trim_end_matches("...");
            if !props.is_some_and(|p| p.contains_key(f)) {
                return Err(err(format!("args/keywords: {f} is not an input field")));
            }
        }
        if let Some((last, rest)) = raw.args.split_last()
            && rest.iter().any(|a| a.ends_with("..."))
        {
            return Err(err(format!(
                "args: only the last one ({last}) may take the rest of the words"
            )));
        }
        let journal = raw.journal.unwrap_or(true);
        if !journal && raw.mutates {
            return Err(err(
                "journal = false is for actions that change nothing (mutates = false)".into(),
            ));
        }
        match raw.output.as_deref() {
            None | Some("journal" | "private") => {}
            Some(o) => return Err(err(format!("output {o}: journal or private"))),
        }
        for d in &raw.depends_on {
            if !valid_action_name(d) {
                return Err(err(format!("depends_on: {d} is not an action name")));
            }
            if d == &raw.id {
                return Err(err("depends on itself".into()));
            }
        }
        let steps: Vec<Step> = raw
            .steps
            .iter()
            .map(|s| Step {
                action: s.action.clone(),
                input: s.input.as_ref().map_or(json!({}), to_json),
                for_each: s.for_each.clone(),
            })
            .collect();
        match raw.executor {
            ExecutorKind::Actions => {
                if steps.is_empty() {
                    return Err(err("executor actions needs [[steps]]".into()));
                }
                for s in &steps {
                    if !raw.depends_on.contains(&s.action) {
                        return Err(err(format!(
                            "step {} is not declared in depends_on",
                            s.action
                        )));
                    }
                    if !s.input.is_object() {
                        return Err(err(format!("step {}: input must be a table", s.action)));
                    }
                }
            }
            _ if !steps.is_empty() => {
                return Err(err("[[steps]] are for executor = \"actions\"".into()));
            }
            _ => {}
        }
        if raw.executor == ExecutorKind::Http && raw.service.is_none() {
            return Err(err(
                "executor http names the capability that serves it (service = \"…\")".into(),
            ));
        }
        if let Some(a) = &raw.approval {
            if a.by != "self" && !valid_permission(&a.by) {
                return Err(err("approval.by: a permission or self".into()));
            }
            if let Some(w) = &a.when
                && w != "always"
                && w != "agent"
            {
                return Err(err("approval.when: always or agent".into()));
            }
        }
        if let Some(w) = &raw.widget
            && (w.starts_with('/') || w.contains("..") || w.contains("://"))
        {
            return Err(err("widget: a path inside the folder".into()));
        }
        if raw
            .label
            .as_ref()
            .is_some_and(|l| l.trim().is_empty() || l.len() > 80)
        {
            return Err(err("label: a short name, 1 to 80 bytes".into()));
        }
        if let Some(d) = &raw.done {
            let fields: Vec<&str> = placeholders(d).collect();
            for f in fields {
                if f != "node" && !props.is_some_and(|p| p.contains_key(f)) {
                    return Err(err(format!("done: {{{f}}} is not an input field")));
                }
            }
        }
        Ok(Self {
            id: raw.id,
            former_ids: raw.former_ids,
            version: raw.version,
            command: raw.command,
            aliases: raw.aliases,
            category: raw.category.unwrap_or_default(),
            summary: raw.summary,
            label: raw.label,
            done: raw.done,
            executor: raw.executor,
            service: raw.service,
            mutates: raw.mutates,
            journal,
            output: raw.output,
            kinds: raw.kinds,
            input,
            args: raw.args,
            keywords: raw.keywords,
            targets,
            depends_on: raw.depends_on,
            approval: raw.approval,
            device: raw.device,
            widget: raw.widget,
            steps,
        })
    }

    /// The catalog's JSON form: the input schema with `title`, `description`
    /// and `x-stroma` (every other field of the manifest). `socle`: an action
    /// Stroma ships (neither revocable nor editable).
    pub fn to_schema(&self, socle: bool) -> Value {
        let mut schema = self.input.clone();
        let Some(o) = schema.as_object_mut() else {
            return schema;
        };
        o.insert("title".into(), json!(self.id));
        o.insert("description".into(), json!(self.summary));
        o.entry("$schema")
            .or_insert_with(|| json!("https://json-schema.org/draft/2020-12/schema"));
        // The first target is the call's main node: the fields named by args first.
        let mut fields: Vec<&str> = self
            .args
            .iter()
            .map(|a| a.trim_end_matches("..."))
            .chain(self.keywords.values().map(String::as_str))
            .filter(|f| self.targets.contains_key(*f))
            .collect();
        if self.targets.contains_key("node") {
            fields.insert(0, "node");
        }
        fields.extend(self.targets.keys().map(String::as_str));
        let mut seen: Vec<&str> = Vec::new();
        for f in fields {
            if !seen.contains(&f) {
                seen.push(f);
            }
        }
        let targets: Vec<Value> = seen
            .iter()
            .map(|f| json!({ "role": f, "field": f, "permission": self.targets[*f] }))
            .collect();
        let mut meta = Map::new();
        meta.insert("version".into(), json!(self.version));
        meta.insert("mutates".into(), json!(self.mutates));
        meta.insert("targets".into(), json!(targets));
        meta.insert("category".into(), json!(self.category.as_str()));
        meta.insert("journal".into(), json!(self.journal));
        meta.insert("executor".into(), json!(self.executor.as_str()));
        if socle {
            meta.insert("socle".into(), json!(true));
        }
        if let Some(c) = &self.command {
            meta.insert("command".into(), json!(c));
        }
        if let Some(l) = &self.label {
            meta.insert("label".into(), json!(l));
        }
        if let Some(d) = &self.done {
            meta.insert("done".into(), json!(d));
        }
        if !self.aliases.is_empty() {
            meta.insert("aliases".into(), json!(self.aliases));
        }
        if !self.former_ids.is_empty() {
            meta.insert("former_ids".into(), json!(self.former_ids));
        }
        if let Some(out) = &self.output {
            meta.insert("output".into(), json!(out));
        }
        if let Some(k) = &self.kinds {
            meta.insert("kinds".into(), json!(k));
        }
        if !self.args.is_empty() {
            meta.insert("args".into(), json!(self.args));
        }
        if !self.keywords.is_empty() {
            meta.insert("keywords".into(), json!(self.keywords));
        }
        if !self.depends_on.is_empty() {
            meta.insert("depends_on".into(), json!(self.depends_on));
        }
        if let Some(s) = &self.service {
            meta.insert("service".into(), json!(s));
        }
        if let Some(a) = &self.approval {
            meta.insert("approval".into(), json!(a));
        }
        if self.device {
            meta.insert("device".into(), json!(true));
        }
        if let Some(w) = &self.widget {
            meta.insert("widget".into(), json!(w));
        }
        if !self.steps.is_empty() {
            meta.insert("steps".into(), json!(self.steps));
        }
        o.insert("x-stroma".into(), Value::Object(meta));
        schema
    }
}

/// One action of the socle, embedded at build time from `actions/stroma/<id>/`.
#[derive(Debug, Clone, Copy)]
pub struct SocleAction {
    pub id: &'static str,
    pub manifest: &'static str,
    /// The folder's other files (name, content): its input schema.
    pub files: &'static [(&'static str, &'static str)],
}

include!(concat!(env!("OUT_DIR"), "/socle.rs"));

/// The socle action `id`, parsed.
pub fn socle(id: &str) -> Option<Result<ActionManifest, ManifestError>> {
    let a = SOCLE.iter().find(|a| a.id == id)?;
    let file = |name: &str| {
        a.files
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, t)| (*t).to_owned())
    };
    Some(ActionManifest::parse(a.manifest, &file))
}

/// A file of socle action `id`'s folder (`widget/screen.js`: its screen in the Actions widget).
pub fn socle_file(id: &str, name: &str) -> Option<&'static str> {
    SOCLE
        .iter()
        .find(|a| a.id == id)?
        .files
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, t)| *t)
}

/// The catalog's JSON form of socle action `id`.
pub fn socle_schema(id: &str) -> Result<Value, ManifestError> {
    match socle(id) {
        Some(m) => Ok(m?.to_schema(true)),
        None => Err(ManifestError {
            id: id.to_owned(),
            message: "not an action of the socle (actions/stroma/)".into(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_file(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn every_socle_manifest_parses_and_matches_its_folder() {
        assert!(SOCLE.len() >= 35, "{}", SOCLE.len());
        for a in SOCLE {
            let m = socle(a.id).unwrap().unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(m.id, a.id, "folder and id");
            assert!(m.command.is_some(), "{}: every action has a !command", a.id);
            assert!(!m.summary.is_empty(), "{}", a.id);
            assert_ne!(m.executor, ExecutorKind::Http, "{}", a.id);
            assert!(
                m.label.is_some(),
                "{}: every action has a label for people",
                a.id
            );
            // Julien (2026-12-11, decision 4): every action Stroma ships has its own screen
            // (stroma-18), but the internal ones, which nobody launches by hand.
            if m.category != Category::Internal {
                assert_eq!(
                    m.widget.as_deref(),
                    Some("widget/screen.js"),
                    "{}: its screen",
                    a.id
                );
                let screen = socle_file(a.id, "widget/screen.js")
                    .unwrap_or_else(|| panic!("{}: no widget/screen.js", a.id));
                assert!(screen.contains("export default"), "{}: a module", a.id);
            }
        }
    }

    #[test]
    fn short_input_gives_a_schema_and_targets() {
        let m = ActionManifest::parse(
            r#"
id = "notes.add"
command = "note"
category = "main"
summary = "Add a note."
executor = "http"
service = "notes"
[input]
node = "node:contribute"
text = "string"
mood = "choice:good|bad?"
pin = "secret?"
"#,
            &no_file,
        )
        .unwrap();
        assert_eq!(
            m.targets.get("node").map(String::as_str),
            Some("contribute")
        );
        let s = m.to_schema(false);
        assert_eq!(s["title"], "notes.add");
        assert_eq!(s["properties"]["mood"]["enum"], json!(["good", "bad"]));
        assert_eq!(s["properties"]["pin"]["writeOnly"], json!(true));
        let mut req: Vec<String> = serde_json::from_value(s["required"].clone()).unwrap();
        req.sort();
        assert_eq!(req, vec!["node", "text"]);
        assert_eq!(s["x-stroma"]["command"], "note");
        assert_eq!(s["x-stroma"]["category"], "main");
        assert!(s["x-stroma"].get("socle").is_none());
    }

    #[test]
    fn bad_manifests_are_refused() {
        let cases = [
            ("id = \"Bad\"", "id"),
            ("id = \"a.b\"\ncommand = \"Has Space\"", "command"),
            ("id = \"a.b\"\nmutates = true\njournal = false", "journal"),
            ("id = \"a.b\"\nexecutor = \"actions\"", "steps"),
            (
                "id = \"a.b\"\nexecutor = \"actions\"\n[[steps]]\naction = \"space.create\"",
                "depends_on",
            ),
            ("id = \"a.b\"\nexecutor = \"http\"", "service"),
            ("id = \"a.b\"\ndepends_on = [\"a.b\"]", "itself"),
            ("id = \"a.b\"\nwidget = \"../x.html\"", "widget"),
            (
                "id = \"a.b\"\n[targets]\nnode = \"view\"",
                "not an input field",
            ),
            ("id = \"a.b\"\nunknown = 1", "unknown"),
        ];
        for (text, why) in cases {
            let e = ActionManifest::parse(text, &no_file).unwrap_err();
            assert!(e.to_string().contains(why), "{text}: {e}");
        }
    }
}
