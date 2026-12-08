// SPDX-License-Identifier: AGPL-3.0-or-later
//! The catalog: every action Stroma can run, with its compiled input schema.
//! Built-in actions come from `schemas/actions/*.json`; capabilities (07)
//! register theirs the same way, with another executor.

use std::collections::BTreeMap;
use std::fmt;

use boon::{Compiler, SchemaIndex, Schemas};
use serde_json::Value;
use stroma_graph::actions::BUILTIN_ACTIONS;

use crate::descriptor::{ActionDescriptor, ExecutorRef, SchemaMeta};

/// Schemas of the built-in actions, embedded at build time.
pub const BUILTIN_SCHEMAS: [(&str, &str); 11] = [
    (
        "space.create",
        include_str!("../../../schemas/actions/space.create.json"),
    ),
    (
        "space.rename",
        include_str!("../../../schemas/actions/space.rename.json"),
    ),
    (
        "space.add_parent",
        include_str!("../../../schemas/actions/space.add_parent.json"),
    ),
    (
        "space.remove_parent",
        include_str!("../../../schemas/actions/space.remove_parent.json"),
    ),
    (
        "space.move",
        include_str!("../../../schemas/actions/space.move.json"),
    ),
    (
        "space.archive",
        include_str!("../../../schemas/actions/space.archive.json"),
    ),
    (
        "space.restore",
        include_str!("../../../schemas/actions/space.restore.json"),
    ),
    (
        "space.set_kind",
        include_str!("../../../schemas/actions/space.set_kind.json"),
    ),
    (
        "space.hydrate",
        include_str!("../../../schemas/actions/space.hydrate.json"),
    ),
    (
        "space.adopt",
        include_str!("../../../schemas/actions/space.adopt.json"),
    ),
    (
        "space.describe",
        include_str!("../../../schemas/actions/space.describe.json"),
    ),
];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CatalogError {
    #[error("action {0} is already in the catalog")]
    Duplicate(String),
    #[error("schema of {action}: {message}")]
    Schema { action: String, message: String },
}

struct Entry {
    descriptor: ActionDescriptor,
    schema: SchemaIndex,
    /// Paths of the input's write-only fields (`writeOnly: true`): secrets,
    /// never journaled nor held.
    secrets: Vec<Vec<String>>,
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

/// The catalog of actions.
pub struct Catalog {
    entries: BTreeMap<String, Entry>,
    schemas: Schemas,
}

impl fmt::Debug for Catalog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Catalog")
            .field("actions", &self.entries.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl Catalog {
    pub fn empty() -> Self {
        Self {
            entries: BTreeMap::new(),
            schemas: Schemas::new(),
        }
    }

    /// The built-in `space.*` actions.
    pub fn builtin() -> Result<Self, CatalogError> {
        let mut c = Self::empty();
        for (name, text) in BUILTIN_SCHEMAS {
            let schema: Value = serde_json::from_str(text).map_err(|e| CatalogError::Schema {
                action: name.to_owned(),
                message: e.to_string(),
            })?;
            c.register(schema, ExecutorRef::builtin())?;
        }
        debug_assert!(BUILTIN_ACTIONS.iter().all(|a| c.get(a).is_some()));
        Ok(c)
    }

    /// Registers an action from its schema: `title` is its name,
    /// `description` its summary, `x-stroma` its metadata.
    pub fn register(&mut self, schema: Value, executor: ExecutorRef) -> Result<(), CatalogError> {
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
        if self.entries.contains_key(&name) {
            return Err(CatalogError::Duplicate(name));
        }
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
        let url = format!("https://stroma.invalid/actions/{name}.json");
        let mut compiler = Compiler::new();
        compiler
            .add_resource(&url, schema.clone())
            .map_err(|e| err(e.to_string()))?;
        let index = compiler
            .compile(&url, &mut self.schemas)
            .map_err(|e| err(e.to_string()))?;
        let mut secrets = Vec::new();
        write_only_paths(&schema, &mut Vec::new(), &mut secrets);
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
        };
        self.entries.insert(
            name,
            Entry {
                descriptor,
                schema: index,
                secrets,
            },
        );
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<&ActionDescriptor> {
        self.entries.get(name).map(|e| &e.descriptor)
    }

    /// Whether the output of `name` goes to its caller only (`output = "private"`).
    pub fn is_private(&self, name: &str) -> bool {
        self.entries
            .get(name)
            .is_some_and(|e| e.descriptor.private_output)
    }

    /// Whether the input of `name` carries secrets (write-only fields).
    pub fn has_secrets(&self, name: &str) -> bool {
        self.entries
            .get(name)
            .is_some_and(|e| !e.secrets.is_empty())
    }

    /// The input as journaled: every write-only field replaced by
    /// [`REDACTED`]. Unknown actions are returned unchanged.
    pub fn redact(&self, name: &str, input: &Value) -> Value {
        let mut out = input.clone();
        if let Some(e) = self.entries.get(name) {
            for p in &e.secrets {
                redact_path(&mut out, p);
            }
        }
        out
    }

    pub fn list(&self) -> impl Iterator<Item = &ActionDescriptor> {
        self.entries.values().map(|e| &e.descriptor)
    }

    /// Validates an input against the action's schema.
    pub fn validate(&self, name: &str, input: &Value) -> Result<(), String> {
        let entry = self
            .entries
            .get(name)
            .ok_or_else(|| format!("unknown action {name}"))?;
        self.schemas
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
        let mut c = Catalog::builtin().unwrap();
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
}
