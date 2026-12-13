// SPDX-License-Identifier: AGPL-3.0-or-later
//! The catalog: every action Stroma can run, with its compiled input schema.
//!
//! Every action is a folder `actions/<namespace>/<id>/` (`manifest.rs`): Stroma's
//! own ones (`actions/stroma/`, the socle) are embedded in the binary and
//! registered by the crate that runs them; capabilities (07) register theirs
//! from `capability.toml`, actions received later (`action.create`) from their
//! package. The catalog changes while Stroma runs (received actions come and
//! go), so it is shared behind a lock and hands out `Arc`s.
//!
//! Each action has one `!command` word (and aliases), unique in the catalog:
//! a duplicate is refused when it is registered. Former names (`capability.enable`,
//! now `action.enable`) still resolve.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use boon::{Compiler, SchemaIndex, Schemas};
use serde_json::Value;
use stroma_graph::actions::BUILTIN_ACTIONS;

use crate::descriptor::{ActionDescriptor, ExecutorRef, SchemaMeta};
use crate::manifest::{self, Category, MAX_DEPTH};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CatalogError {
    #[error("action {0} is already in the catalog")]
    Duplicate(String),
    #[error("command !{word} of {action} is already the command of {other}")]
    DuplicateCommand {
        word: String,
        action: String,
        other: String,
    },
    #[error("schema of {action}: {message}")]
    Schema { action: String, message: String },
    #[error("{action}: {message}")]
    Dependency { action: String, message: String },
}

struct Entry {
    descriptor: Arc<ActionDescriptor>,
    schema: SchemaIndex,
    /// Paths of the input's write-only fields (`writeOnly: true`): secrets,
    /// never journaled nor held.
    secrets: Vec<Vec<String>>,
    /// Why it cannot run now (an action it depends on was revoked).
    unavailable: Option<String>,
}

/// What a secret field becomes in the journal.
pub const REDACTED: &str = "[secret]";

fn write_only_paths(schema: &Value, prefix: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return;
    };
    for (k, v) in props {
        prefix.push(k.clone());
        if v.get("writeOnly").and_then(Value::as_bool) == Some(true) {
            out.push(prefix.clone());
        } else {
            write_only_paths(v, prefix, out);
        }
        prefix.pop();
    }
}

fn redact_path(value: &mut Value, path: &[String]) {
    let Some((first, rest)) = path.split_first() else {
        return;
    };
    let Some(obj) = value.as_object_mut() else {
        return;
    };
    let Some(v) = obj.get_mut(first) else {
        return;
    };
    if rest.is_empty() {
        if !v.is_null() {
            *v = Value::String(REDACTED.to_owned());
        }
    } else {
        redact_path(v, rest);
    }
}

#[derive(Default)]
struct Inner {
    entries: BTreeMap<String, Entry>,
    schemas: Schemas,
    /// Command words and aliases (lowercase) → action.
    words: BTreeMap<String, String>,
    /// Former names → action.
    former: BTreeMap<String, String>,
}

impl Inner {
    fn name_of<'a>(&'a self, name: &'a str) -> Option<&'a str> {
        if self.entries.contains_key(name) {
            Some(name)
        } else {
            self.former.get(name).map(String::as_str)
        }
    }
}

/// The catalog of actions.
pub struct Catalog {
    inner: RwLock<Inner>,
    compiled: AtomicU64,
}

impl fmt::Debug for Catalog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Catalog")
            .field("actions", &self.names())
            .finish()
    }
}

impl Default for Catalog {
    fn default() -> Self {
        Self::empty()
    }
}

impl Catalog {
    pub fn empty() -> Self {
        Self {
            inner: RwLock::new(Inner::default()),
            compiled: AtomicU64::new(0),
        }
    }

    fn read(&self) -> RwLockReadGuard<'_, Inner> {
        self.inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, Inner> {
        self.inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The built-in `space.*` actions (their folders in `actions/stroma/`).
    pub fn builtin() -> Result<Self, CatalogError> {
        let c = Self::empty();
        for name in BUILTIN_ACTIONS {
            c.register_socle(name, ExecutorRef::builtin())?;
        }
        Ok(c)
    }

    /// Registers socle action `id` (`actions/stroma/<id>/`) with `executor`.
    pub fn register_socle(&self, id: &str, executor: ExecutorRef) -> Result<(), CatalogError> {
        let schema = manifest::socle_schema(id).map_err(|e| CatalogError::Schema {
            action: id.to_owned(),
            message: e.message,
        })?;
        self.register(schema, executor)
    }

    /// Registers an action from its JSON form: `title` is its name,
    /// `description` its summary, `x-stroma` its metadata.
    pub fn register(&self, schema: Value, executor: ExecutorRef) -> Result<(), CatalogError> {
        let (name, entry) = self.compile(schema, executor)?;
        let mut inner = self.write();
        Self::insert(&mut inner, name, entry)
    }

    /// Replaces action `name` (a received action's new version): the old one
    /// stays when the new one is refused.
    pub fn replace(&self, schema: Value, executor: ExecutorRef) -> Result<(), CatalogError> {
        let (name, entry) = self.compile(schema, executor)?;
        let mut inner = self.write();
        let old = Self::take(&mut inner, &name);
        match Self::insert(&mut inner, name.clone(), entry) {
            Ok(()) => Ok(()),
            Err(e) => {
                if let Some(old) = old {
                    let _ = Self::insert(&mut inner, name, old);
                }
                Err(e)
            }
        }
    }

    /// Removes action `name` from the catalog.
    pub fn remove(&self, name: &str) -> Option<Arc<ActionDescriptor>> {
        let mut inner = self.write();
        Self::take(&mut inner, name).map(|e| e.descriptor)
    }

    fn take(inner: &mut Inner, name: &str) -> Option<Entry> {
        let e = inner.entries.remove(name)?;
        inner.words.retain(|_, a| a != name);
        inner.former.retain(|_, a| a != name);
        Some(e)
    }

    fn compile(
        &self,
        schema: Value,
        executor: ExecutorRef,
    ) -> Result<(String, Entry), CatalogError> {
        let name = schema
            .get("title")
            .and_then(Value::as_str)
            .ok_or_else(|| CatalogError::Schema {
                action: "?".into(),
                message: "no title".into(),
            })?
            .to_owned();
        let err = |message: String| CatalogError::Schema {
            action: name.clone(),
            message,
        };
        let meta: SchemaMeta =
            serde_json::from_value(schema.get("x-stroma").cloned().unwrap_or(Value::Null))
                .map_err(|e| err(format!("x-stroma: {e}")))?;
        let private_output = match meta.output.as_deref() {
            None | Some("journal") => false,
            Some("private") => true,
            Some(o) => return Err(err(format!("x-stroma.output {o}: journal or private"))),
        };
        let props = schema.get("properties").and_then(Value::as_object);
        for t in &meta.targets {
            if !props.is_some_and(|p| p.contains_key(&t.field)) {
                return Err(err(format!("target field {} is not a property", t.field)));
            }
        }
        for c in meta.command.iter().chain(meta.aliases.iter()) {
            if !manifest::valid_command(c) {
                return Err(err(format!("command {c} is not a command word")));
            }
        }
        let journal = meta.journal.unwrap_or(true);
        if !journal && meta.mutates {
            return Err(err(
                "journal = false is for actions that change nothing".into()
            ));
        }
        // A fresh URL each time: a replaced action is compiled again.
        let n = self.compiled.fetch_add(1, Ordering::Relaxed);
        let url = format!("https://stroma.invalid/actions/{name}/{n}.json");
        let mut compiler = Compiler::new();
        compiler
            .add_resource(&url, schema.clone())
            .map_err(|e| err(e.to_string()))?;
        let index = {
            let mut inner = self.write();
            compiler
                .compile(&url, &mut inner.schemas)
                .map_err(|e| err(e.to_string()))?
        };
        let mut secrets = Vec::new();
        write_only_paths(&schema, &mut Vec::new(), &mut secrets);
        let kind = meta.executor.unwrap_or_default();
        let descriptor = ActionDescriptor {
            name: name.clone(),
            version: meta.version,
            summary: schema
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            input_schema: schema,
            targets: meta.targets,
            mutates: meta.mutates,
            kinds: meta.kinds,
            executor,
            private_output,
            command: meta.command,
            aliases: meta.aliases,
            label: meta.label,
            done: meta.done,
            former_ids: meta.former_ids,
            category: meta.category.unwrap_or_default(),
            journal,
            kind,
            socle: meta.socle,
            args: meta.args,
            keywords: meta.keywords,
            depends_on: meta.depends_on,
            service: meta.service,
            steps: meta.steps,
            approval: meta.approval,
            device: meta.device,
            widget: meta.widget,
        };
        Ok((
            name,
            Entry {
                descriptor: Arc::new(descriptor),
                schema: index,
                secrets,
                unavailable: None,
            },
        ))
    }

    fn insert(inner: &mut Inner, name: String, entry: Entry) -> Result<(), CatalogError> {
        if inner.entries.contains_key(&name) || inner.former.contains_key(&name) {
            return Err(CatalogError::Duplicate(name));
        }
        let d = &entry.descriptor;
        for f in &d.former_ids {
            if inner.entries.contains_key(f) || inner.former.contains_key(f) {
                return Err(CatalogError::Duplicate(f.clone()));
            }
        }
        let words: Vec<String> = d
            .command
            .iter()
            .chain(d.aliases.iter())
            .map(|w| w.to_lowercase())
            .collect();
        let mut mine = BTreeSet::new();
        for w in &words {
            if let Some(other) = inner.words.get(w) {
                return Err(CatalogError::DuplicateCommand {
                    word: w.clone(),
                    action: name,
                    other: other.clone(),
                });
            }
            if !mine.insert(w.clone()) {
                return Err(CatalogError::DuplicateCommand {
                    word: w.clone(),
                    action: name.clone(),
                    other: name,
                });
            }
        }
        for w in words {
            inner.words.insert(w, name.clone());
        }
        for f in &d.former_ids {
            inner.former.insert(f.clone(), name.clone());
        }
        inner.entries.insert(name, entry);
        Ok(())
    }

    /// The action `name` (or a former name of it).
    pub fn get(&self, name: &str) -> Option<Arc<ActionDescriptor>> {
        let inner = self.read();
        let n = inner.name_of(name)?;
        inner.entries.get(n).map(|e| e.descriptor.clone())
    }

    /// The current name of `name` (itself, or the action a former name now is).
    pub fn canonical(&self, name: &str) -> Option<String> {
        let inner = self.read();
        inner.name_of(name).map(str::to_owned)
    }

    /// The action a word launches: its command, an alias, its name or a former name.
    pub fn command(&self, word: &str) -> Option<String> {
        let inner = self.read();
        let w = word.to_lowercase();
        if let Some(a) = inner.words.get(&w) {
            return Some(a.clone());
        }
        inner.name_of(word).map(str::to_owned)
    }

    /// Why `name` cannot run now, if so (an action it depends on was revoked).
    pub fn unavailable(&self, name: &str) -> Option<String> {
        let inner = self.read();
        let n = inner.name_of(name)?;
        inner.entries.get(n).and_then(|e| e.unavailable.clone())
    }

    /// Marks `name` unavailable (with why) or available again (`None`).
    pub fn set_unavailable(&self, name: &str, why: Option<String>) {
        let mut inner = self.write();
        if let Some(e) = inner.entries.get_mut(name) {
            e.unavailable = why;
        }
    }

    /// The actions that depend on `name`, directly or through others.
    pub fn dependents(&self, name: &str) -> Vec<String> {
        let inner = self.read();
        let mut out: BTreeSet<String> = BTreeSet::new();
        let mut todo = vec![name.to_owned()];
        while let Some(n) = todo.pop() {
            for (k, e) in &inner.entries {
                if e.descriptor.depends_on.contains(&n) && out.insert(k.clone()) {
                    todo.push(k.clone());
                }
            }
        }
        out.into_iter().collect()
    }

    /// Checks the dependencies of action `id` as if it declared `depends_on`:
    /// each one exists, and none leads back to `id` (no cycle), within
    /// [`MAX_DEPTH`] levels of composed actions.
    pub fn check_dependencies(&self, id: &str, depends_on: &[String]) -> Result<(), String> {
        let inner = self.read();
        for d in depends_on {
            if inner.name_of(d).is_none() {
                return Err(format!("depends on {d}, which is not in the catalog"));
            }
        }
        // Depth-first from id's dependencies, with id's new list.
        fn walk(
            inner: &Inner,
            id: &str,
            deps: &[String],
            path: &mut Vec<String>,
        ) -> Result<(), String> {
            if path.len() > MAX_DEPTH + 1 {
                return Err(format!(
                    "composed actions nest deeper than {MAX_DEPTH} levels: {}",
                    path.join(" → ")
                ));
            }
            for d in deps {
                let d = inner.name_of(d).unwrap_or(d).to_owned();
                if d == id || path.contains(&d) {
                    path.push(d);
                    return Err(format!("a cycle: {}", path.join(" → ")));
                }
                let next: Vec<String> = inner
                    .entries
                    .get(&d)
                    .map(|e| e.descriptor.depends_on.clone())
                    .unwrap_or_default();
                path.push(d);
                walk(inner, id, &next, path)?;
                path.pop();
            }
            Ok(())
        }
        walk(&inner, id, depends_on, &mut vec![id.to_owned()])
    }

    /// Checks every action's dependencies (once everything is registered).
    pub fn check_all(&self) -> Result<(), CatalogError> {
        for d in self.list() {
            self.check_dependencies(&d.name, &d.depends_on)
                .map_err(|message| CatalogError::Dependency {
                    action: d.name.clone(),
                    message,
                })?;
        }
        Ok(())
    }

    /// Whether the output of `name` goes to its caller only (`output = "private"`).
    pub fn is_private(&self, name: &str) -> bool {
        self.get(name).is_some_and(|d| d.private_output)
    }

    /// Whether the input of `name` carries secrets (write-only fields).
    pub fn has_secrets(&self, name: &str) -> bool {
        let inner = self.read();
        inner
            .name_of(name)
            .and_then(|n| inner.entries.get(n))
            .is_some_and(|e| !e.secrets.is_empty())
    }

    /// The input as journaled: every write-only field replaced by
    /// [`REDACTED`]. Unknown actions are returned unchanged.
    pub fn redact(&self, name: &str, input: &Value) -> Value {
        let mut out = input.clone();
        let inner = self.read();
        if let Some(e) = inner.name_of(name).and_then(|n| inner.entries.get(n)) {
            for p in &e.secrets {
                redact_path(&mut out, p);
            }
        }
        out
    }

    /// Every action, by name.
    pub fn list(&self) -> std::vec::IntoIter<Arc<ActionDescriptor>> {
        self.read()
            .entries
            .values()
            .map(|e| e.descriptor.clone())
            .collect::<Vec<_>>()
            .into_iter()
    }

    /// The actions offered in `category` and above (`Main`: the main ones;
    /// `Expert`: main and expert; `Internal`: all), by command.
    pub fn offered(&self, up_to: Category) -> Vec<Arc<ActionDescriptor>> {
        let mut out: Vec<_> = self.list().filter(|d| d.category <= up_to).collect();
        out.sort_by(|a, b| {
            (a.category, a.command.as_deref().unwrap_or(&a.name))
                .cmp(&(b.category, b.command.as_deref().unwrap_or(&b.name)))
        });
        out
    }

    pub fn names(&self) -> Vec<String> {
        self.read().entries.keys().cloned().collect()
    }

    /// Validates an input against the action's schema.
    pub fn validate(&self, name: &str, input: &Value) -> Result<(), String> {
        let inner = self.read();
        let entry = inner
            .name_of(name)
            .and_then(|n| inner.entries.get(n))
            .ok_or_else(|| format!("unknown action {name}"))?;
        inner
            .schemas
            .validate(input, entry.schema)
            .map_err(|e| format!("{e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn write_only_fields_are_redacted() {
        let c = Catalog::builtin().unwrap();
        c.register(
            json!({"title": "x.set", "type": "object",
                   "properties": {"node": {"type": "string"},
                                  "account": {"type": "object", "writeOnly": true},
                                  "nested": {"type": "object", "properties": {"pin": {"type": "string", "writeOnly": true}}}},
                   "x-stroma": {"version": 1}}),
            ExecutorRef("x".into()),
        )
        .unwrap();
        assert!(c.has_secrets("x.set"));
        assert!(!c.has_secrets("space.create"));
        let input =
            json!({"node": "k3x9a2", "account": {"k": "v"}, "nested": {"pin": "1234", "keep": 1}});
        assert_eq!(
            c.redact("x.set", &input),
            json!({"node": "k3x9a2", "account": REDACTED, "nested": {"pin": REDACTED, "keep": 1}})
        );
        assert_eq!(
            c.redact("x.set", &json!({"node": "k3x9a2"})),
            json!({"node": "k3x9a2"})
        );
        assert_eq!(c.redact("unknown", &input), input);
    }

    fn action(name: &str, extra: Value) -> Value {
        let mut meta = json!({"version": 1});
        if let (Some(m), Some(e)) = (meta.as_object_mut(), extra.as_object()) {
            m.extend(e.clone());
        }
        json!({"title": name, "type": "object", "properties": {}, "x-stroma": meta})
    }

    #[test]
    fn commands_come_from_the_catalog_and_are_unique() {
        let c = Catalog::builtin().unwrap();
        assert_eq!(c.command("create").as_deref(), Some("space.create"));
        assert_eq!(c.command("NEW").as_deref(), Some("space.create"));
        assert_eq!(c.command("space.move").as_deref(), Some("space.move"));
        assert_eq!(c.command("nope"), None);
        let e = c
            .register(
                action("x.make", json!({"command": "create"})),
                ExecutorRef("x".into()),
            )
            .unwrap_err();
        assert!(
            matches!(e, CatalogError::DuplicateCommand { ref other, .. } if other == "space.create"),
            "{e}"
        );
        let e = c
            .register(
                action("x.make", json!({"command": "make", "aliases": ["make"]})),
                ExecutorRef("x".into()),
            )
            .unwrap_err();
        assert!(matches!(e, CatalogError::DuplicateCommand { .. }), "{e}");
        assert!(matches!(
            c.register(action("space.create", json!({})), ExecutorRef("x".into())),
            Err(CatalogError::Duplicate(_))
        ));
        // A refused action leaves nothing behind.
        assert_eq!(c.command("make"), None);
        c.register(
            action("x.make", json!({"command": "make"})),
            ExecutorRef("x".into()),
        )
        .unwrap();
        assert_eq!(c.command("make").as_deref(), Some("x.make"));
    }

    #[test]
    fn former_names_resolve_to_the_action() {
        let c = Catalog::empty();
        c.register(
            action(
                "action.enable",
                json!({"former_ids": ["capability.enable"], "command": "enable"}),
            ),
            ExecutorRef("x".into()),
        )
        .unwrap();
        assert_eq!(c.get("capability.enable").unwrap().name, "action.enable");
        assert_eq!(
            c.canonical("capability.enable").as_deref(),
            Some("action.enable")
        );
        assert!(c.validate("capability.enable", &json!({})).is_ok());
        assert!(matches!(
            c.register(
                action("capability.enable", json!({})),
                ExecutorRef("x".into())
            ),
            Err(CatalogError::Duplicate(_))
        ));
    }

    #[test]
    fn dependencies_exist_and_never_loop() {
        let c = Catalog::builtin().unwrap();
        c.register(
            action("x.a", json!({"depends_on": ["space.create"]})),
            ExecutorRef("x".into()),
        )
        .unwrap();
        c.register(
            action("x.b", json!({"depends_on": ["x.a"]})),
            ExecutorRef("x".into()),
        )
        .unwrap();
        assert!(c.check_all().is_ok());
        assert_eq!(c.dependents("space.create"), vec!["x.a", "x.b"]);
        assert!(
            c.check_dependencies("x.c", &["x.missing".into()])
                .unwrap_err()
                .contains("not in the catalog")
        );
        // x.a would depend on x.b, which depends on x.a.
        let e = c.check_dependencies("x.a", &["x.b".into()]).unwrap_err();
        assert!(e.contains("cycle"), "{e}");
        // Too deep.
        for i in 0..6 {
            let prev = if i == 0 {
                "space.create".to_owned()
            } else {
                format!("y.l{}", i - 1)
            };
            c.register(
                action(&format!("y.l{i}"), json!({"depends_on": [prev]})),
                ExecutorRef("x".into()),
            )
            .unwrap();
        }
        assert!(
            c.check_dependencies("y.top", &["y.l5".into()])
                .unwrap_err()
                .contains("deeper")
        );
    }

    #[test]
    fn replace_keeps_the_old_one_when_refused() {
        let c = Catalog::builtin().unwrap();
        c.register(
            action("x.a", json!({"command": "aa"})),
            ExecutorRef("x".into()),
        )
        .unwrap();
        // Takes the command of space.create: refused, x.a stays as it was.
        assert!(
            c.replace(
                action("x.a", json!({"command": "create"})),
                ExecutorRef("x".into())
            )
            .is_err()
        );
        assert_eq!(c.command("aa").as_deref(), Some("x.a"));
        c.replace(
            action("x.a", json!({"command": "bb", "version": 2})),
            ExecutorRef("x".into()),
        )
        .unwrap();
        assert_eq!(c.command("aa"), None);
        assert_eq!(c.get("x.a").unwrap().version, 2);
        assert!(c.remove("x.a").is_some());
        assert_eq!(c.command("bb"), None);
    }

    #[test]
    fn categories_order_what_is_offered() {
        let c = Catalog::builtin().unwrap();
        let main: Vec<String> = c
            .offered(Category::Main)
            .iter()
            .map(|d| d.name.clone())
            .collect();
        assert!(main.contains(&"space.create".to_owned()));
        assert!(!main.contains(&"space.set_kind".to_owned()));
        let expert: Vec<String> = c
            .offered(Category::Expert)
            .iter()
            .map(|d| d.name.clone())
            .collect();
        assert!(expert.contains(&"space.set_kind".to_owned()));
    }
}
