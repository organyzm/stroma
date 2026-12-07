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
pub const BUILTIN_SCHEMAS: [(&str, &str); 10] = [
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
        };
        self.entries.insert(
            name,
            Entry {
                descriptor,
                schema: index,
            },
        );
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<&ActionDescriptor> {
        self.entries.get(name).map(|e| &e.descriptor)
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
