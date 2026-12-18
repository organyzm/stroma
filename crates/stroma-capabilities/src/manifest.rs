// SPDX-License-Identifier: AGPL-3.0-or-later
//! `capability.toml`: what a capability declares.
//!
//! ```toml
//! name = "mail"                     # prefix of its actions: mail.send
//! summary = "Send e-mails from a shared mailbox."
//! account = "space"                 # none | space (set on a space, inherited) | user (each person's own)
//! reads = []                        # ["messages"]: refused in an encrypted room unless allowed
//! subscribe = ["node.archived"]     # changes relayed to POST <url>/events (signed)
//! calls = ["space.create"]          # actions it may call back through the API, for the person
//!
//! [secrets]                         # fields of the account: write-only, sent at call time
//! smtp_url = "smtp://user:password@host:port"
//!
//! [actions.send]
//! summary = "Send an e-mail"
//! requires = "contribute"           # permission on the space the call names (field node)
//! approval = { by = "manage" }      # optional: by = <permission> | "self", when = "always" | "agent"
//! [actions.send.input]              # short form (string, integer, number, boolean, object, array; ? = optional)
//! to = "string"                     # or a JSON Schema object (type = "object", properties, required)
//! subject = "string"
//! text = "string"
//! ```
//!
//! Every action gets the fields `node` (the space it runs in, required) and
//! `instance` (optional): Stroma resolves the installation and its account from
//! them.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{Map, Value, json};

/// Names a capability may not take (prefixes of built-in actions, executors).
pub const RESERVED: [&str; 12] = [
    "space",
    "role",
    "member",
    "message",
    "approval",
    "capability",
    "account",
    "delegate",
    "builtin",
    "core",
    "authz",
    "requests",
];

/// Change types a capability may subscribe to (the change format of stroma-graph).
pub const CHANGE_TYPES: [&str; 11] = [
    "node.created",
    "node.renamed",
    "node.described",
    "node.parent_added",
    "node.parent_removed",
    "node.moved",
    "node.archived",
    "node.restored",
    "node.kind_changed",
    "node.hydration_requested",
    "node.room_attached",
];

/// Pattern of an instance name.
pub const INSTANCE_PATTERN: &str = "^[a-z][a-z0-9_-]{0,39}$";

const NODE_REF_PATTERN: &str = "^([a-z0-9]+(-[a-z0-9]+)*~)?[0-9a-hjkmnp-tv-z]{4,16}$";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("capability manifest {name}: {message}")]
pub struct ManifestError {
    pub name: String,
    pub message: String,
}

/// Which account a capability uses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccountKind {
    /// No account.
    #[default]
    None,
    /// One account per space, set on a space and inherited below it.
    Space,
    /// Each person's own account (OAuth, or a key they set).
    User,
    /// The caller's own account when she has one (her own settings with it), else the
    /// space's, set on a space and inherited below (an AI: hers first, else the space's).
    #[serde(rename = "user_or_space")]
    UserOrSpace,
}

impl AccountKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Space => "space",
            Self::User => "user",
            Self::UserOrSpace => "user_or_space",
        }
    }

    /// A space may hold an account of it (set with `capability.enable` or `account.set`).
    pub fn space_held(&self) -> bool {
        matches!(self, Self::Space | Self::UserOrSpace)
    }

    /// A person may connect her own account of it (`account.connect`).
    pub fn user_held(&self) -> bool {
        matches!(self, Self::User | Self::UserOrSpace)
    }
}

/// The approval an action waits for (the same rule as the model's
/// `approvals:`; the daemon turns it into a rule of the approval policy).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalDecl {
    /// A permission of the model, or `self`.
    pub by: String,
    /// `always` (default) or `agent`.
    #[serde(default)]
    pub when: Option<String>,
    #[serde(default)]
    pub flow: Option<String>,
    #[serde(default)]
    pub params: BTreeMap<String, String>,
    /// What a decision needs: `device` (default) or `server` (the person's session is enough).
    #[serde(default)]
    pub confirm: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAction {
    #[serde(default)]
    summary: String,
    #[serde(default = "default_requires")]
    requires: String,
    #[serde(default)]
    approval: Option<ApprovalDecl>,
    #[serde(default)]
    kinds: Option<Vec<String>>,
    #[serde(default = "yes")]
    mutates: bool,
    #[serde(default = "one")]
    version: u32,
    #[serde(default)]
    input: Option<Value>,
    /// `journal` (default) or `private`: the output goes to the caller only.
    #[serde(default)]
    output: Option<String>,
    /// Its `!command` in a command center (stroma-15); none: `!<capability>.<action>` only.
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    aliases: Vec<String>,
    /// Its name for people, in Stroma's messages and widgets (stroma-18): `Send an e-mail`.
    #[serde(default)]
    label: Option<String>,
    /// What Stroma says once it is done: `{field}` in words (`An e-mail went to {to}.`).
    #[serde(default)]
    done: Option<String>,
    /// `main` (default), `expert` or `internal`.
    #[serde(default)]
    category: Option<String>,
    /// Positional words of its command.
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWidget {
    url: String,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOAuth {
    #[serde(default)]
    scopes: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    name: String,
    #[serde(default = "one")]
    version: u32,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    account: AccountKind,
    #[serde(default)]
    secrets: BTreeMap<String, String>,
    #[serde(default)]
    reads: Vec<String>,
    #[serde(default)]
    subscribe: Vec<String>,
    #[serde(default)]
    calls: Vec<String>,
    /// The capability carries its own data of a branch from one Stroma to
    /// another (stroma-13): Stroma calls `<url>/transfer/export` at the
    /// source and `<url>/transfer/import` at the destination.
    #[serde(default)]
    transfer: bool,
    #[serde(default)]
    widget: Option<RawWidget>,
    #[serde(default)]
    oauth: Option<RawOAuth>,
    #[serde(default)]
    actions: BTreeMap<String, RawAction>,
}

fn default_requires() -> String {
    "contribute".into()
}
fn yes() -> bool {
    true
}
fn one() -> u32 {
    1
}

/// An action of a capability, as registered in the catalog.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionDecl {
    /// Full name, e.g. `mail.send`.
    pub name: String,
    pub summary: String,
    pub requires: String,
    pub approval: Option<ApprovalDecl>,
    /// The action's JSON Schema (title, `x-stroma`), ready for the catalog.
    pub schema: Value,
    /// Input fields naming another space (type `node`), each a target with its permission.
    pub node_fields: Vec<String>,
    /// The output goes to the caller only (`output = "private"`).
    pub private_output: bool,
}

/// A loaded, validated manifest.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub name: String,
    pub version: u32,
    pub summary: String,
    pub account: AccountKind,
    /// Account fields (all secret), with their description.
    pub secrets: BTreeMap<String, String>,
    /// Reads the messages of a space's room (`reads = ["messages"]`).
    pub reads_messages: bool,
    pub subscribe: Vec<String>,
    pub calls: Vec<String>,
    pub widget: Option<(String, Option<String>)>,
    /// OAuth scopes when the account is per user and connected by OAuth.
    pub oauth_scopes: Option<Vec<String>>,
    pub actions: BTreeMap<String, ActionDecl>,
    /// Its data of a branch travels with a transfer (`transfer = true`):
    /// `POST <url>/transfer/export` and `POST <url>/transfer/import`.
    pub transfer: bool,
}

fn valid_name(s: &str, max: usize, camel: bool) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && s.len() <= max
        && chars.all(|c| {
            c.is_ascii_lowercase()
                || c.is_ascii_digit()
                || c == '_'
                || (camel && c.is_ascii_uppercase())
                || (!camel && c == '-')
        })
}

/// Whether `s` is a valid instance name.
pub fn valid_instance(s: &str) -> bool {
    valid_name(s, 40, false)
}

fn short_type(spec: &str) -> Option<(Value, bool)> {
    let (t, optional) = match spec.strip_suffix('?') {
        Some(t) => (t, true),
        None => (spec, false),
    };
    let schema = match t {
        "string" | "integer" | "number" | "boolean" | "object" | "array" => json!({ "type": t }),
        "email" => json!({ "type": "string", "format": "email", "maxLength": 320 }),
        _ => return None,
    };
    Some((schema, optional))
}

impl Manifest {
    pub fn from_toml(text: &str) -> Result<Self, ManifestError> {
        let raw: RawManifest = toml::from_str(text).map_err(|e| ManifestError {
            name: "?".into(),
            message: e.to_string(),
        })?;
        let name = raw.name.clone();
        let err = |message: String| ManifestError {
            name: name.clone(),
            message,
        };
        if !valid_name(&raw.name, 40, false) || raw.name.contains('-') {
            return Err(err(
                "name: lowercase letters, digits and _ (at most 40), starting with a letter".into(),
            ));
        }
        if RESERVED.contains(&raw.name.as_str()) {
            return Err(err(format!("name {} is reserved", raw.name)));
        }
        if raw.actions.is_empty() {
            return Err(err("declares no action".into()));
        }
        match raw.account {
            AccountKind::None if !raw.secrets.is_empty() => {
                return Err(err("secrets need an account (space or user)".into()));
            }
            AccountKind::Space | AccountKind::UserOrSpace if raw.secrets.is_empty() => {
                return Err(err(format!(
                    "account = \"{}\" needs [secrets] (its fields)",
                    raw.account.as_str()
                )));
            }
            _ => {}
        }
        for k in raw.secrets.keys() {
            if !valid_name(k, 40, false) || k.contains('-') {
                return Err(err(format!(
                    "secret field {k}: lowercase letters, digits and _"
                )));
            }
        }
        if raw.oauth.is_some() && raw.account != AccountKind::User {
            return Err(err("[oauth] is for account = \"user\"".into()));
        }
        let mut reads_messages = false;
        for r in &raw.reads {
            match r.as_str() {
                "messages" => reads_messages = true,
                other => return Err(err(format!("reads: unknown {other} (only messages)"))),
            }
        }
        for s in &raw.subscribe {
            if !CHANGE_TYPES.contains(&s.as_str()) {
                return Err(err(format!("subscribe: unknown change type {s}")));
            }
        }
        for c in &raw.calls {
            let base = c.strip_suffix(".*").unwrap_or(c);
            if base.is_empty()
                || !base.split('.').all(|p| {
                    !p.is_empty() && p.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
                })
            {
                return Err(err(format!("calls: {c} is not an action name or prefix.*")));
            }
        }
        let mut actions = BTreeMap::new();
        for (short, a) in &raw.actions {
            if !valid_name(short, 40, true) {
                return Err(err(format!(
                    "action {short}: letters, digits and _, starting with a lowercase letter"
                )));
            }
            if !valid_name(&a.requires, 40, false) || a.requires.contains('-') {
                return Err(err(format!(
                    "action {short}: requires {} is not a permission",
                    a.requires
                )));
            }
            if let Some(ap) = &a.approval {
                if ap.by != "self" && (!valid_name(&ap.by, 40, false) || ap.by.contains('-')) {
                    return Err(err(format!(
                        "action {short}: approval.by must be a permission or self"
                    )));
                }
                if let Some(w) = &ap.when
                    && w != "always"
                    && w != "agent"
                {
                    return Err(err(format!(
                        "action {short}: approval.when must be always or agent"
                    )));
                }
            }
            let private_output = match a.output.as_deref() {
                None | Some("journal") => false,
                Some("private") => true,
                Some(o) => {
                    return Err(err(format!(
                        "action {short}: output {o} (journal or private)"
                    )));
                }
            };
            let full = format!("{}.{short}", raw.name);
            let (schema, node_fields) = action_schema(&full, a, private_output)
                .map_err(|m| err(format!("action {short}: {m}")))?;
            actions.insert(
                full.clone(),
                ActionDecl {
                    name: full,
                    summary: a.summary.clone(),
                    requires: a.requires.clone(),
                    approval: a.approval.clone(),
                    schema,
                    node_fields,
                    private_output,
                },
            );
        }
        Ok(Self {
            name: raw.name,
            version: raw.version,
            summary: raw.summary,
            account: raw.account,
            secrets: raw.secrets,
            reads_messages,
            subscribe: raw.subscribe,
            calls: raw.calls,
            widget: raw.widget.map(|w| (w.url, w.name)),
            oauth_scopes: raw.oauth.map(|o| o.scopes),
            transfer: raw.transfer,
            actions,
        })
    }

    /// What the API shows of a manifest (never a secret: there is none here).
    pub fn describe(&self) -> Value {
        json!({
            "name": self.name, "version": self.version, "summary": self.summary,
            "account": self.account.as_str(), "secrets": self.secrets,
            "reads": if self.reads_messages { vec!["messages"] } else { Vec::new() },
            "subscribe": self.subscribe, "calls": self.calls,
            "widget": self.widget.as_ref().map(|(u, n)| json!({ "url": u, "name": n })),
            "oauth": self.oauth_scopes.as_ref().map(|s| json!({ "scopes": s })),
            "actions": self.actions.values().map(|a| json!({
                "name": a.name, "summary": a.summary, "requires": a.requires,
                "approval": a.approval.as_ref().map(|ap| json!({
                    "by": ap.by, "when": ap.when.as_deref().unwrap_or("always"), "flow": ap.flow,
                })),
            })).collect::<Vec<_>>(),
        })
    }
}

/// The JSON Schema of a capability's action: its input plus `node` and
/// `instance`, and the `x-stroma` member (target `node`, the permission it
/// requires, kinds).
fn action_schema(
    full: &str,
    a: &RawAction,
    private_output: bool,
) -> Result<(Value, Vec<String>), String> {
    let mut node_fields: Vec<(String, String)> = Vec::new();
    let mut props = Map::new();
    let mut required: Vec<Value> = Vec::new();
    let mut additional = Value::Bool(false);
    let mut defs = None;
    match &a.input {
        None => {}
        Some(Value::Object(m)) if m.get("type").and_then(Value::as_str) == Some("object") => {
            if let Some(Value::Object(p)) = m.get("properties") {
                props.extend(p.clone());
            }
            if let Some(Value::Array(r)) = m.get("required") {
                required.extend(r.iter().cloned());
            }
            if let Some(ap) = m.get("additionalProperties") {
                additional = ap.clone();
            }
            defs = m.get("$defs").cloned();
        }
        Some(Value::Object(m)) => {
            for (k, v) in m {
                let spec = v.as_str().ok_or_else(|| {
                    format!("input.{k}: a type name (string, integer…) or a JSON Schema")
                })?;
                // Another space the call names: `node` (the action's permission),
                // `node:<permission>`, optional with `?`. A target of the Authorizer.
                let bare = spec.strip_suffix('?').unwrap_or(spec);
                if bare == "node" || bare.starts_with("node:") {
                    let permission = bare
                        .strip_prefix("node:")
                        .map_or_else(|| a.requires.clone(), str::to_owned);
                    if !valid_name(&permission, 40, false) || permission.contains('-') {
                        return Err(format!("input.{k}: {permission} is not a permission"));
                    }
                    props.insert(
                        k.clone(),
                        json!({ "type": "string", "pattern": NODE_REF_PATTERN,
                                "description": "A space: slug~key or the key alone." }),
                    );
                    if !spec.ends_with('?') {
                        required.push(Value::String(k.clone()));
                    }
                    node_fields.push((k.clone(), permission));
                    continue;
                }
                let (schema, optional) =
                    short_type(spec).ok_or_else(|| format!("input.{k}: unknown type {spec}"))?;
                props.insert(k.clone(), schema);
                if !optional {
                    required.push(Value::String(k.clone()));
                }
            }
        }
        Some(_) => return Err("input must be a table".into()),
    }
    for reserved in ["node", "instance"] {
        if props.contains_key(reserved) {
            return Err(format!("input may not declare {reserved} (Stroma adds it)"));
        }
    }
    let names: BTreeSet<&str> = props.keys().map(String::as_str).collect();
    for r in &required {
        if !r.as_str().is_some_and(|r| names.contains(r)) {
            return Err(format!("required {r} is not a property"));
        }
    }
    props.insert(
        "node".into(),
        json!({ "type": "string", "pattern": NODE_REF_PATTERN,
                "description": "The space the action runs in: slug~key or the key alone." }),
    );
    props.insert(
        "instance".into(),
        json!({ "type": "string", "pattern": INSTANCE_PATTERN,
                "description": "Which installation, when several are enabled here (default: \"default\")." }),
    );
    required.insert(0, Value::String("node".into()));
    let mut targets = vec![json!({ "role": "node", "field": "node", "permission": a.requires })];
    for (f, p) in &node_fields {
        targets.push(json!({ "role": f, "field": f, "permission": p }));
    }
    let category = a.category.as_deref().unwrap_or("main");
    if stroma_actions::Category::parse(category).is_none() {
        return Err(format!("category {category}: main, expert or internal"));
    }
    for c in a.command.iter().chain(a.aliases.iter()) {
        if !stroma_actions::manifest::valid_command(c) {
            return Err(format!("command {c}: lowercase letters, digits, - and _"));
        }
    }
    for f in &a.args {
        if !props.contains_key(f.trim_end_matches("...")) {
            return Err(format!("args: {f} is not an input field"));
        }
    }
    let service = full.split('.').next().unwrap_or_default();
    let mut meta = json!({
        "version": a.version,
        "mutates": a.mutates,
        "targets": targets,
        "category": category,
        "executor": "http",
        "service": service,
    });
    if let Some(c) = &a.command {
        meta["command"] = json!(c);
    }
    if !a.aliases.is_empty() {
        meta["aliases"] = json!(a.aliases);
    }
    if let Some(l) = &a.label {
        meta["label"] = json!(l);
    }
    if let Some(d) = &a.done {
        for f in stroma_actions::manifest::placeholders(d) {
            if f != "node" && !props.contains_key(f) {
                return Err(format!("done: {{{f}}} is not an input field"));
            }
        }
        meta["done"] = json!(d);
    }
    if !a.args.is_empty() {
        meta["args"] = json!(a.args);
    }
    if private_output {
        meta["output"] = json!("private");
    }
    if let Some(k) = &a.kinds {
        meta["kinds"] = json!(k);
    }
    let mut schema = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": full,
        "description": a.summary,
        "type": "object",
        "additionalProperties": additional,
        "required": required,
        "properties": props,
        "x-stroma": meta,
    });
    if let Some(d) = defs {
        schema["$defs"] = d;
    }
    Ok((schema, node_fields.into_iter().map(|(f, _)| f).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use stroma_actions::{Catalog, ExecutorRef};

    pub const MAIL: &str = r#"
name = "mail"
summary = "Send e-mails"
account = "space"
subscribe = ["node.archived"]
calls = ["space.create"]

[secrets]
smtp_url = "smtp://user:password@host:port"

[actions.send]
summary = "Send an e-mail"
requires = "contribute"
approval = { by = "manage" }
[actions.send.input]
to = "email"
subject = "string"
text = "string?"
"#;

    #[test]
    fn user_or_space_needs_secrets_and_holds_both_ways() {
        let m = Manifest::from_toml(
            &MAIL.replace("account = \"space\"", "account = \"user_or_space\""),
        )
        .unwrap();
        assert_eq!(m.account, AccountKind::UserOrSpace);
        assert_eq!(m.account.as_str(), "user_or_space");
        assert!(m.account.space_held() && m.account.user_held());
        assert!(!AccountKind::User.space_held() && !AccountKind::Space.user_held());
        let bare = "name = \"x\"\nsummary = \"x\"\naccount = \"user_or_space\"\n[actions.a]\nsummary = \"a\"\nrequires = \"view\"\n";
        let e = Manifest::from_toml(bare).unwrap_err();
        assert!(e.message.contains("needs [secrets]"), "{}", e.message);
    }

    #[test]
    fn a_manifest_gives_actions_of_the_catalog() {
        let m = Manifest::from_toml(MAIL).unwrap();
        assert_eq!(m.account, AccountKind::Space);
        let a = &m.actions["mail.send"];
        assert_eq!(a.requires, "contribute");
        assert_eq!(a.approval.as_ref().unwrap().by, "manage");
        let c = Catalog::empty();
        c.register(a.schema.clone(), ExecutorRef("mail".into()))
            .unwrap();
        let d = c.get("mail.send").unwrap();
        assert_eq!(d.targets[0].role, "node");
        assert_eq!(d.targets[0].permission, "contribute");
        assert!(
            c.validate(
                "mail.send",
                &json!({"node": "dupont~k3x9a2", "to": "a@b.fr", "subject": "Hi"})
            )
            .is_ok()
        );
        assert!(
            c.validate("mail.send", &json!({"to": "a@b.fr", "subject": "Hi"}))
                .is_err()
        );
        assert!(
            c.validate(
                "mail.send",
                &json!({"node": "k3x9a2", "to": "a@b.fr", "subject": "Hi", "x": 1})
            )
            .is_err()
        );
        assert!(
            c.validate(
                "mail.send",
                &json!({"node": "k3x9a2", "instance": "Bad Name", "to": "a@b.fr", "subject": "Hi"})
            )
            .is_err()
        );
    }

    #[test]
    fn a_second_target_and_a_private_output() {
        let m = Manifest::from_toml(
            r#"
name = "memory"
[actions.move]
requires = "contribute"
[actions.move.input]
item = "string"
to = "node:manage"
also = "node?"
[actions.read]
requires = "view"
output = "private"
[actions.read.input]
item = "string"
"#,
        )
        .unwrap();
        let mv = &m.actions["memory.move"];
        assert_eq!(mv.node_fields, ["also", "to"]);
        assert!(!mv.private_output && m.actions["memory.read"].private_output);
        let c = Catalog::empty();
        c.register(mv.schema.clone(), ExecutorRef("memory".into()))
            .unwrap();
        c.register(
            m.actions["memory.read"].schema.clone(),
            ExecutorRef("memory".into()),
        )
        .unwrap();
        let d = c.get("memory.move").unwrap();
        let t: Vec<(&str, &str)> = d
            .targets
            .iter()
            .map(|t| (t.role.as_str(), t.permission.as_str()))
            .collect();
        assert_eq!(
            t,
            [
                ("node", "contribute"),
                ("also", "contribute"),
                ("to", "manage")
            ]
        );
        assert!(c.is_private("memory.read") && !c.is_private("memory.move"));
        assert!(
            c.validate(
                "memory.move",
                &json!({"node": "k3x9a2", "item": "i", "to": "p7d2q0"})
            )
            .is_ok()
        );
        assert!(
            c.validate("memory.move", &json!({"node": "k3x9a2", "item": "i"}))
                .is_err()
        );
        assert!(
            c.validate(
                "memory.move",
                &json!({"node": "k3x9a2", "item": "i", "to": "Not A Node"})
            )
            .is_err()
        );
        for bad in [
            "name = \"m\"\n[actions.a]\noutput = \"secret\"\n",
            "name = \"m\"\n[actions.a.input]\nto = \"node:Not-Perm\"\n",
        ] {
            assert!(Manifest::from_toml(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_json_schema_input_is_kept() {
        let m = Manifest::from_toml(
            r#"
name = "github"
account = "user"
[oauth]
scopes = ["repo"]
[actions.createIssue]
requires = "contribute"
approval = { by = "self", when = "agent" }
[actions.createIssue.input]
type = "object"
required = ["repo", "title"]
[actions.createIssue.input.properties.repo]
type = "string"
[actions.createIssue.input.properties.title]
type = "string"
maxLength = 200
"#,
        )
        .unwrap();
        let a = &m.actions["github.createIssue"];
        assert_eq!(a.schema["properties"]["title"]["maxLength"], 200);
        assert_eq!(a.schema["required"], json!(["node", "repo", "title"]));
        assert_eq!(m.oauth_scopes, Some(vec!["repo".to_owned()]));
    }

    #[test]
    fn bad_manifests_are_refused() {
        for (bad, why) in [
            ("name = \"space\"\n[actions.a]\n", "reserved"),
            ("name = \"Mail\"\n[actions.a]\n", "name"),
            ("name = \"m\"\n", "no action"),
            (
                "name = \"m\"\naccount = \"space\"\n[actions.a]\n",
                "secrets",
            ),
            (
                "name = \"m\"\n[secrets]\nx = \"y\"\n[actions.a]\n",
                "account",
            ),
            ("name = \"m\"\nreads = [\"files\"]\n[actions.a]\n", "reads"),
            (
                "name = \"m\"\nsubscribe = [\"node.eaten\"]\n[actions.a]\n",
                "subscribe",
            ),
            (
                "name = \"m\"\n[actions.a]\napproval = { by = \"manage\", when = \"sometimes\" }\n",
                "when",
            ),
            (
                "name = \"m\"\n[actions.a.input]\nnode = \"string\"\n",
                "node",
            ),
            (
                "name = \"m\"\n[actions.a.input]\nx = \"blob\"\n",
                "unknown type",
            ),
            ("name = \"m\"\nunknown = 1\n[actions.a]\n", "unknown field"),
        ] {
            let e = Manifest::from_toml(bad).expect_err(bad);
            assert!(e.to_string().contains(why), "{bad}: {e}");
        }
    }

    #[test]
    fn reads_messages_is_declared() {
        let m =
            Manifest::from_toml("name = \"digest\"\nreads = [\"messages\"]\n[actions.weekly]\n")
                .unwrap();
        assert!(m.reads_messages);
        assert_eq!(m.describe()["reads"], json!(["messages"]));
    }

    #[test]
    fn a_manifest_written_by_the_typescript_sdk_loads() {
        // examples/capabilities/tickets/capability.toml is written by @matrix-stroma/sdk (manifest()) from capability.ts.
        let m = Manifest::from_toml(include_str!(
            "../../../examples/capabilities/tickets/capability.toml"
        ))
        .unwrap();
        assert_eq!(m.name, "tickets");
        assert_eq!(m.calls, ["space.create"]);
        assert_eq!(m.subscribe, ["node.archived"]);
        assert_eq!(m.actions["tickets.open"].requires, "contribute");
        let req = m.actions["tickets.open"].schema["required"].clone();
        assert!(req.as_array().unwrap().iter().any(|v| v == "title"));
        assert!(!req.as_array().unwrap().iter().any(|v| v == "body"));
        assert_eq!(m.actions["tickets.stats"].requires, "view");
    }

    #[test]
    fn the_mcp_client_example_loads() {
        // examples/capabilities/mcp-client: a remote MCP server's tools as a capability; reading private and never
        // held, writing held for the person when her agent asks.
        let m = Manifest::from_toml(include_str!(
            "../../../examples/capabilities/mcp-client/example/capability.toml"
        ))
        .unwrap();
        assert_eq!(m.account, AccountKind::User);
        assert_eq!(m.oauth_scopes, Some(vec![]));
        let read = &m.actions["wiki.read"];
        assert!(read.private_output && read.approval.is_none());
        let write = &m.actions["wiki.write"];
        let approval = write.approval.as_ref().unwrap();
        assert_eq!(
            (approval.by.as_str(), approval.when.as_deref()),
            ("self", Some("agent"))
        );
        assert!(!write.private_output);
        assert!(m.actions.contains_key("wiki.tools"));
    }
}
