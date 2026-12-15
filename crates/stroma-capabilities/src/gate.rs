// SPDX-License-Identifier: AGPL-3.0-or-later
//! The capability Gate, around the daemon's Gate: a capability's action runs
//! only where that capability is enabled (on the call's space or above, the
//! nearest installation deciding), and a capability that reads messages
//! (`reads = ["messages"]`) is refused in a space whose room is encrypted, unless
//! the configuration allows it by name (designed for, not tested: decision 9).
//! Then the inner Gate decides (device-only actions, approvals). Fails closed.

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use stroma_actions::{Gate, GateDecision, GateRequest};
use stroma_graph::ports::kinds::KindSource;

use crate::registry::Registry;
use crate::resolve;
use crate::store::CapStore;

#[derive(Debug, Clone)]
pub struct CapabilityGate {
    inner: Arc<dyn Gate>,
    registry: Arc<Registry>,
    store: Arc<dyn CapStore>,
    kinds: Arc<dyn KindSource>,
    /// Capabilities allowed to read messages in encrypted rooms.
    reads_in_encrypted: BTreeSet<String>,
    /// The kinds' capabilities, caught up before each decision.
    defaults: Option<Arc<crate::defaults::KindCapabilities>>,
}

impl CapabilityGate {
    pub fn new(
        inner: Arc<dyn Gate>,
        registry: Arc<Registry>,
        store: Arc<dyn CapStore>,
        kinds: Arc<dyn KindSource>,
    ) -> Self {
        Self {
            inner,
            registry,
            store,
            kinds,
            reads_in_encrypted: BTreeSet::new(),
            defaults: None,
        }
    }

    /// Catches up the kinds' capabilities before each decision.
    pub fn with_kind_capabilities(mut self, d: Arc<crate::defaults::KindCapabilities>) -> Self {
        self.defaults = Some(d);
        self
    }

    /// Lets these capabilities read messages in encrypted rooms.
    pub fn allow_reads_in_encrypted(mut self, names: impl IntoIterator<Item = String>) -> Self {
        self.reads_in_encrypted.extend(names);
        self
    }

    async fn check_capability(&self, req: &GateRequest) -> Option<String> {
        let (s, _) = self.registry.of_action(&req.action)?;
        let cap = &s.manifest.name;
        if let Some(d) = &self.defaults
            && let Err(e) = d.catch_up().await
        {
            tracing::warn!(error = %e, "kind capabilities: not caught up");
        }
        let Some(target) = req
            .targets
            .iter()
            .find(|t| t.role == "node" && t.node.is_some())
        else {
            return Some(format!("{} names no space", req.action));
        };
        let node = target.node.as_ref()?;
        let installs = match self.store.installs_above(node, Some(cap)).await {
            Ok(i) => i,
            Err(e) => return Some(format!("cannot check where {cap} is enabled: {e}")),
        };
        let wanted = req.input.get("instance").and_then(Value::as_str);
        if let Err(e) = resolve::choose(&installs, cap, wanted) {
            return Some(e.to_string());
        }
        if s.manifest.reads_messages && !self.reads_in_encrypted.contains(cap) {
            let set = self.kinds.kind_set();
            let encrypted = target
                .kind
                .as_ref()
                .and_then(|k| set.get(k))
                .is_none_or(|d| d.encrypted());
            if encrypted {
                return Some(format!(
                    "{cap} reads messages: refused in a space whose room is encrypted (allow it in [capabilities] reads_in_encrypted)"
                ));
            }
        }
        None
    }
}

#[async_trait]
impl Gate for CapabilityGate {
    async fn check(&self, req: &GateRequest) -> GateDecision {
        if let Some(reason) = self.check_capability(req).await {
            return GateDecision::Deny { reason };
        }
        self.inner.check(req).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use stroma_actions::{AuthzTarget, OpenGate};
    use stroma_graph::ports::kinds::StaticKinds;
    use stroma_graph::{Actor, KindName, KindSet, NodeKey, UserId};

    use crate::Manifest;
    use crate::registry::Service;
    use crate::sign::Signer;
    use crate::store::{CapWrite, Install, MemCapStore};

    fn kinds() -> Arc<dyn KindSource> {
        Arc::new(StaticKinds::new(
            KindSet::from_yaml(
                "name: t\nversion: 1\nkinds:\n  open: {room: space, hydrate: on_demand, root: true, children: [\"*\"], encrypted: false}\n  secret: {room: room, hydrate: on_demand, encrypted: true}\n",
            )
            .unwrap(),
        ))
    }

    fn registry() -> Arc<Registry> {
        let mut r = Registry::new();
        for text in [
            "name = \"digest\"\nreads = [\"messages\"]\n[actions.weekly]\n",
            "name = \"mail\"\naccount = \"space\"\n[secrets]\nsmtp_url = \"x\"\n[actions.send]\n",
        ] {
            r.add(Service {
                manifest: Manifest::from_toml(text).unwrap(),
                url: "http://127.0.0.1:9".into(),
                signer: Signer::new(b"k"),
                oauth: None,
            })
            .unwrap();
        }
        Arc::new(r)
    }

    fn req(action: &str, node: &str, kind: &str) -> GateRequest {
        GateRequest {
            call_id: "c".into(),
            actor: Actor::person(UserId::parse("@bob:acme.example").unwrap()),
            action: action.into(),
            input: json!({ "node": node }),
            targets: vec![AuthzTarget {
                role: "node".into(),
                permission: "contribute".into(),
                node: Some(NodeKey::parse(node).unwrap()),
                kind: Some(KindName::parse(kind).unwrap()),
            }],
        }
    }

    async fn enable(store: &MemCapStore, node: &str, cap: &str, enabled: bool) {
        let entry = stroma_actions::journal::entry(
            "c",
            "capability.enable",
            &Actor::person(UserId::parse("@alice:acme.example").unwrap()),
            &json!({}),
            0,
        );
        store
            .write(
                &CapWrite {
                    install: Some(Install {
                        node: NodeKey::parse(node).unwrap(),
                        capability: cap.into(),
                        instance: "default".into(),
                        enabled,
                        settings: json!({}),
                        by: None,
                        updated_at_ms: 0,
                    }),
                    account: None,
                    change: None,
                    remove_account: None,
                },
                &entry,
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_capability_runs_only_where_it_is_enabled() {
        let store = MemCapStore::new();
        let below = NodeKey::parse("t4sk22").unwrap();
        store.set_above(below.clone(), vec![NodeKey::parse("k3x9a2").unwrap()]);
        let gate = CapabilityGate::new(
            Arc::new(OpenGate),
            registry(),
            Arc::new(store.clone()),
            kinds(),
        );
        let d = gate.check(&req("mail.send", "t4sk22", "open")).await;
        assert!(
            matches!(&d, GateDecision::Deny { reason } if reason.contains("not enabled")),
            "{d:?}"
        );
        enable(&store, "k3x9a2", "mail", true).await;
        assert_eq!(
            gate.check(&req("mail.send", "t4sk22", "open")).await,
            GateDecision::Allow
        );
        enable(&store, "t4sk22", "mail", false).await;
        assert!(matches!(
            gate.check(&req("mail.send", "t4sk22", "open")).await,
            GateDecision::Deny { .. }
        ));
        // Other actions are not its business.
        assert_eq!(
            gate.check(&req("space.rename", "t4sk22", "open")).await,
            GateDecision::Allow
        );
    }

    /// Decision 9: designed for, tested only here (no bench).
    #[tokio::test]
    async fn reading_messages_is_refused_in_an_encrypted_room_by_default() {
        let store = MemCapStore::new();
        enable(&store, "k3x9a2", "digest", true).await;
        enable(&store, "p7d2q0", "digest", true).await;
        let gate = CapabilityGate::new(
            Arc::new(OpenGate),
            registry(),
            Arc::new(store.clone()),
            kinds(),
        );
        let d = gate.check(&req("digest.weekly", "k3x9a2", "secret")).await;
        assert!(
            matches!(&d, GateDecision::Deny { reason } if reason.contains("encrypted")),
            "{d:?}"
        );
        assert_eq!(
            gate.check(&req("digest.weekly", "p7d2q0", "open")).await,
            GateDecision::Allow
        );
        let gate = gate.allow_reads_in_encrypted(["digest".to_owned()]);
        assert_eq!(
            gate.check(&req("digest.weekly", "k3x9a2", "secret")).await,
            GateDecision::Allow
        );
    }
}
