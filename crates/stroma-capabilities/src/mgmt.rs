// SPDX-License-Identifier: AGPL-3.0-or-later
//! The executor `capabilities`: `capability.enable`, `capability.disable`,
//! `account.set` (a space's account, inherited below) and `account.connect`
//! (the caller's own account). Each write and its journal entry are one
//! transaction; account fields are sealed before they are written and the
//! journal only sees `[secret]` (write-only fields of the schemas).

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_actions::{
    Catalog, CatalogError, ExecCall, ExecError, ExecMode, ExecOutput, Executor, ExecutorRef,
};
use stroma_graph::ports::store::{GraphStore, JournalEntry};
use stroma_graph::{CHANGE_FORMAT_VERSION, Change, ChangeEvent, NodeId};

use crate::DEFAULT_INSTANCE;
use crate::executor::node_of;
use crate::manifest::{AccountKind, valid_instance};
use crate::registry::{Registry, Service};
use crate::seal::Sealer;
use crate::store::{CapStore, CapWrite, Install, SealedAccount, SecretScope};

/// Name of this executor.
pub const EXECUTOR: &str = "capabilities";
/// `capability.enable` (formerly `action.enable`, still accepted).
pub const CAPABILITY_ENABLE: &str = "capability.enable";
/// `capability.disable` (formerly `action.disable`, still accepted).
pub const CAPABILITY_DISABLE: &str = "capability.disable";
pub const ACCOUNT_SET: &str = "account.set";
pub const ACCOUNT_CONNECT: &str = "account.connect";
/// Takes the caller's own account of a capability away.
pub const ACCOUNT_DISCONNECT: &str = "account.disconnect";
/// Installs on another space what holds on this one: same instance, same settings, and its
/// space account sealed again for the other space (never through the client).
pub const CAPABILITY_COPY: &str = "capability.copy";

pub const SCHEMAS: [&str; 6] = [
    CAPABILITY_ENABLE,
    CAPABILITY_DISABLE,
    CAPABILITY_COPY,
    ACCOUNT_SET,
    ACCOUNT_CONNECT,
    ACCOUNT_DISCONNECT,
];

/// Adds the actions of this executor to a catalog.
pub fn register(catalog: &Catalog) -> Result<(), CatalogError> {
    for name in SCHEMAS {
        catalog.register_socle(name, ExecutorRef(EXECUTOR.to_owned()))?;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct CapabilitiesExecutor {
    registry: Arc<Registry>,
    store: Arc<dyn CapStore>,
    graph: Arc<dyn GraphStore>,
    sealer: Option<Arc<Sealer>>,
}

impl CapabilitiesExecutor {
    pub fn new(
        registry: Arc<Registry>,
        store: Arc<dyn CapStore>,
        graph: Arc<dyn GraphStore>,
        sealer: Option<Arc<Sealer>>,
    ) -> Self {
        Self {
            registry,
            store,
            graph,
            sealer,
        }
    }

    fn service(&self, input: &Value) -> Result<&Arc<Service>, ExecError> {
        let name = input
            .get("capability")
            .and_then(Value::as_str)
            .ok_or_else(|| ExecError::Invalid("capability is required".into()))?;
        self.registry.get(name).ok_or_else(|| {
            let known: Vec<&str> = self
                .registry
                .services()
                .map(|s| s.manifest.name.as_str())
                .collect();
            ExecError::NotFound(format!("capability {name} (loaded: {})", known.join(", ")))
        })
    }

    /// Seals the `account` of the input for `scope`.
    fn seal(
        &self,
        s: &Service,
        scope: SecretScope,
        instance: &str,
        account: &Value,
        by: &str,
        at_ms: i64,
    ) -> Result<SealedAccount, ExecError> {
        let fields = account
            .as_object()
            .ok_or_else(|| ExecError::Invalid("account must be an object".into()))?;
        if fields.is_empty() {
            return Err(ExecError::Invalid("account has no field".into()));
        }
        let declared = &s.manifest.secrets;
        // A per-user account connected by OAuth holds what the provider gave (token…).
        let free = s.manifest.account == AccountKind::User && declared.is_empty();
        let sealer = self.sealer.as_ref().ok_or_else(|| {
            ExecError::Failed("no secrets key configured ([capabilities] secrets_key_file)".into())
        })?;
        let mut names = Vec::new();
        let mut clean = BTreeMap::new();
        for (k, v) in fields {
            if !free && !declared.contains_key(k) {
                return Err(ExecError::Invalid(format!(
                    "{} has no account field {k} (fields: {})",
                    s.manifest.name,
                    declared.keys().cloned().collect::<Vec<_>>().join(", ")
                )));
            }
            let v = v
                .as_str()
                .ok_or_else(|| ExecError::Invalid(format!("account.{k} must be a string")))?;
            names.push(k.clone());
            clean.insert(k.clone(), v.to_owned());
        }
        let plain = serde_json::to_vec(&clean).map_err(|e| ExecError::Failed(e.to_string()))?;
        let sealed = sealer
            .seal(
                &SealedAccount::aad(&scope, &s.manifest.name, instance),
                &plain,
            )
            .map_err(|e| ExecError::Failed(e.to_string()))?;
        Ok(SealedAccount {
            scope,
            capability: s.manifest.name.clone(),
            instance: instance.to_owned(),
            sealed,
            fields: names,
            settings: None,
            by: Some(by.to_owned()),
            updated_at_ms: at_ms,
        })
    }
}

fn instance_of(input: &Value) -> Result<String, ExecError> {
    let i = input
        .get("instance")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_INSTANCE);
    if !valid_instance(i) {
        return Err(ExecError::Invalid(format!(
            "instance {i}: lowercase letters, digits, _ and -"
        )));
    }
    Ok(i.to_owned())
}

#[async_trait]
impl Executor for CapabilitiesExecutor {
    async fn execute(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let s = self.service(&call.input)?.clone();
        let cap = s.manifest.name.clone();
        let instance = instance_of(&call.input)?;
        let by = call.actor.user.to_string();
        let account = call.input.get("account").filter(|a| !a.is_null());
        let mut w = CapWrite::default();
        let mut node_id = None;
        let output = match call.action.as_str() {
            CAPABILITY_ENABLE | CAPABILITY_DISABLE | ACCOUNT_SET => {
                let node = node_of(self.graph.as_ref(), &call.input).await?;
                node_id = Some(NodeId::new(node.slug.clone(), node.key.clone()));
                let enabled = call.action == CAPABILITY_ENABLE;
                if call.action != ACCOUNT_SET {
                    let settings = call
                        .input
                        .get("settings")
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    w.install = Some(Install {
                        node: node.key.clone(),
                        capability: cap.clone(),
                        instance: instance.clone(),
                        enabled,
                        settings,
                        by: Some(by.clone()),
                        updated_at_ms: call.now_ms,
                    });
                    w.change = Some(Change {
                        v: CHANGE_FORMAT_VERSION,
                        at_ms: call.now_ms,
                        call_id: Some(call.call_id.clone()),
                        actor: Some(call.actor.clone()),
                        imported: false,
                        event: ChangeEvent::CapabilityChanged {
                            key: node.key.clone(),
                            capability: cap.clone(),
                            instance: instance.clone(),
                            enabled,
                        },
                    });
                }
                if let Some(a) = account {
                    if !s.manifest.account.space_held() {
                        return Err(ExecError::Invalid(format!(
                            "{cap} uses {} accounts: a space has none to set",
                            s.manifest.account.as_str()
                        )));
                    }
                    if call.action == CAPABILITY_DISABLE {
                        return Err(ExecError::Invalid(
                            "capability.disable takes no account".into(),
                        ));
                    }
                    w.account = Some(self.seal(
                        &s,
                        SecretScope::Space(node.key.clone()),
                        &instance,
                        a,
                        &by,
                        call.now_ms,
                    )?);
                } else if call.action == ACCOUNT_SET {
                    return Err(ExecError::Invalid("account is required".into()));
                }
                json!({
                    "capability": cap, "instance": instance, "node": node.key.as_str(),
                    "enabled": if call.action == ACCOUNT_SET { Value::Null } else { Value::Bool(enabled) },
                    "account_fields": w.account.as_ref().map(|a| a.fields.clone()),
                })
            }
            ACCOUNT_CONNECT => {
                if !s.manifest.account.user_held() {
                    return Err(ExecError::Invalid(format!(
                        "{cap} uses {} accounts: nobody connects their own",
                        s.manifest.account.as_str()
                    )));
                }
                let a = account.ok_or_else(|| ExecError::Invalid("account is required".into()))?;
                let settings = call.input.get("settings").filter(|v| !v.is_null()).cloned();
                if settings.as_ref().is_some_and(|v| !v.is_object()) {
                    return Err(ExecError::Invalid("settings must be an object".into()));
                }
                let scope = SecretScope::User(call.actor.user.clone());
                let mut sealed = self.seal(&s, scope, DEFAULT_INSTANCE, a, &by, call.now_ms)?;
                sealed.settings = settings;
                w.account = Some(sealed);
                json!({
                    "capability": cap, "user": by,
                    "account_fields": w.account.as_ref().map(|a| a.fields.clone()),
                    "settings": w.account.as_ref().and_then(|a| a.settings.clone()),
                })
            }
            ACCOUNT_DISCONNECT => {
                let scope = SecretScope::User(call.actor.user.clone());
                let had = self
                    .store
                    .user_account(&call.actor.user, &cap)
                    .await
                    .map_err(|e| ExecError::Failed(e.to_string()))?
                    .is_some();
                if !had {
                    return Err(ExecError::NotFound(format!(
                        "{} has no account of {cap}",
                        call.actor.user
                    )));
                }
                w.remove_account = Some((scope, cap.clone(), DEFAULT_INSTANCE.to_owned()));
                json!({ "capability": cap, "user": by, "disconnected": true })
            }
            CAPABILITY_COPY => {
                let from = node_of(self.graph.as_ref(), &call.input).await?;
                let to_ref = call
                    .input
                    .get("to")
                    .ok_or_else(|| ExecError::Invalid("to is required".into()))?;
                let to = node_of(self.graph.as_ref(), &json!({ "node": to_ref })).await?;
                if to.key == from.key {
                    return Err(ExecError::Invalid("to is the same space".into()));
                }
                node_id = Some(NodeId::new(to.slug.clone(), to.key.clone()));
                let installs = self
                    .store
                    .installs_above(&from.key, Some(&cap))
                    .await
                    .map_err(|e| ExecError::Failed(e.to_string()))?;
                let wanted = call.input.get("instance").and_then(Value::as_str);
                let install = crate::resolve::choose(&installs, &cap, wanted)
                    .map_err(|e| ExecError::Invalid(e.to_string()))?;
                let instance = install.instance.clone();
                w.install = Some(Install {
                    node: to.key.clone(),
                    capability: cap.clone(),
                    instance: instance.clone(),
                    enabled: true,
                    settings: install.settings.clone(),
                    by: Some(by.clone()),
                    updated_at_ms: call.now_ms,
                });
                w.change = Some(Change {
                    v: CHANGE_FORMAT_VERSION,
                    at_ms: call.now_ms,
                    call_id: Some(call.call_id.clone()),
                    actor: Some(call.actor.clone()),
                    imported: false,
                    event: ChangeEvent::CapabilityChanged {
                        key: to.key.clone(),
                        capability: cap.clone(),
                        instance: instance.clone(),
                        enabled: true,
                    },
                });
                // The space account that serves here, opened and sealed again for the other
                // space (bound to its row): the key follows on the server, never through the client.
                let serving = if s.manifest.account.space_held() {
                    self.store
                        .space_account(&from.key, &cap, &instance)
                        .await
                        .map_err(|e| ExecError::Failed(e.to_string()))?
                } else {
                    None
                };
                if let Some(a) = serving {
                    let opened = crate::executor::open(self.sealer.as_deref(), &a)?;
                    w.account = Some(self.seal(
                        &s,
                        SecretScope::Space(to.key.clone()),
                        &instance,
                        &opened,
                        &by,
                        call.now_ms,
                    )?);
                }
                json!({
                    "capability": cap, "instance": instance,
                    "from": from.key.as_str(), "installed_on": install.node.as_str(),
                    "node": to.key.as_str(), "enabled": true,
                    "account_fields": w.account.as_ref().map(|a| a.fields.clone()),
                })
            }
            other => return Err(ExecError::Unsupported(other.to_owned())),
        };
        let changes: Vec<ChangeEvent> = w.change.iter().map(|c| c.event.clone()).collect();
        if mode == ExecMode::DryRun {
            return Ok(ExecOutput {
                node: node_id,
                changes,
                output,
            });
        }
        let mut entry = journal.clone();
        entry.status = stroma_graph::ports::store::CallStatus::Done;
        entry.output = Some(output.clone());
        self.store.write(&w, &entry).await?;
        Ok(ExecOutput {
            node: node_id,
            changes,
            output,
        })
    }
}
