// SPDX-License-Identifier: AGPL-3.0-or-later
//! The widgets of capabilities (stroma-08): a capability whose manifest has a
//! `[widget]` shows it in the rooms of the spaces where it is enabled (on the
//! space or above, any instance) and in the command centers. Answers the
//! `Widgets` port of stroma-actions, read by the Matrix projection.
//!
//! The URL is the widget's page plus what it needs to find Stroma and its
//! space: `stroma_api` (the API as browsers reach it), `capability`, `node`
//! (the space's key; absent in a command center), and the variables the client
//! fills (`$matrix_user_id`, `$matrix_room_id`, `$matrix_widget_id`). The
//! widget signs in with the person's OpenID token: it never does more than them.

use std::sync::Arc;

use async_trait::async_trait;
use stroma_actions::{WidgetSpec, Widgets};
use stroma_graph::NodeKey;

use crate::registry::{Registry, WidgetDecl};
use crate::resolve;
use crate::store::CapStore;

#[derive(Debug, Clone)]
pub struct CapabilityWidgets {
    registry: Arc<Registry>,
    store: Arc<dyn CapStore>,
    /// `[api] public_url` + `/_stroma/v0`.
    api_url: String,
}

impl CapabilityWidgets {
    pub fn new(registry: Arc<Registry>, store: Arc<dyn CapStore>, api_url: String) -> Self {
        Self {
            registry,
            store,
            api_url: api_url.trim_end_matches('/').to_owned(),
        }
    }

    fn spec(&self, w: &WidgetDecl, node: Option<&NodeKey>) -> WidgetSpec {
        let sep = if w.url.contains('?') { '&' } else { '?' };
        let node = node
            .map(|n| format!("&node={}", n.as_str()))
            .unwrap_or_default();
        WidgetSpec {
            id: WidgetSpec::id_of(&w.capability),
            name: w.name.clone(),
            url: format!(
                "{}{sep}stroma_api={}&capability={}{node}&room=$matrix_room_id&user=$matrix_user_id&widgetId=$matrix_widget_id",
                w.url,
                encode(&self.api_url),
                encode(&w.capability),
            ),
            capability: w.capability.clone(),
        }
    }
}

/// Percent-encodes a query value (RFC 3986 unreserved characters kept).
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[async_trait]
impl Widgets for CapabilityWidgets {
    async fn at(&self, node: &NodeKey) -> Result<Vec<WidgetSpec>, String> {
        let widgets = self.registry.widgets();
        if widgets.is_empty() {
            return Ok(Vec::new());
        }
        let installs = self
            .store
            .installs_above(node, None)
            .await
            .map_err(|e| e.to_string())?;
        Ok(widgets
            .iter()
            .filter(|w| {
                resolve::effective(&installs, &w.capability)
                    .values()
                    .any(|i| i.enabled)
            })
            .map(|w| self.spec(w, Some(node)))
            .collect())
    }

    fn everywhere(&self) -> Vec<WidgetSpec> {
        self.registry
            .widgets()
            .iter()
            .map(|w| self.spec(w, None))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::store::{CapWrite, Install, MemCapStore};
    use crate::{Manifest, Service, Signer};

    fn registry() -> Registry {
        let mut r = Registry::new();
        for (name, widget) in [("mail", true), ("echo", false)] {
            let w = if widget {
                "[widget]\nurl = \"widget/index.html\"\nname = \"E-mail\"\n"
            } else {
                ""
            };
            let m = Manifest::from_toml(&format!(
                "name = \"{name}\"\n{w}[actions.send]\n[actions.send.input]\nto = \"string\"\n"
            ))
            .unwrap();
            r.add(Service {
                manifest: m,
                url: format!("http://{name}:8090"),
                signer: Signer::new(b"0123456789abcdef0123456789abcdef"),
                oauth: None,
            })
            .unwrap();
            r.set_public_url(name, &format!("https://{name}.acme.example"));
        }
        r
    }

    fn install(node: &str, instance: &str, enabled: bool) -> CapWrite {
        CapWrite {
            install: Some(Install {
                node: NodeKey::parse(node).unwrap(),
                capability: "mail".into(),
                instance: instance.into(),
                enabled,
                settings: json!({}),
                by: None,
                updated_at_ms: 0,
            }),
            ..CapWrite::default()
        }
    }

    fn entry() -> stroma_graph::ports::store::JournalEntry {
        stroma_actions::journal::entry(
            "c1",
            "capability.enable",
            &stroma_graph::Actor::person(
                stroma_graph::UserId::parse("@alice:acme.example").unwrap(),
            ),
            &json!({}),
            0,
        )
    }

    #[tokio::test]
    async fn a_widget_shows_where_its_capability_holds() {
        let store = MemCapStore::new();
        let (clients, dupont, lab) = (
            NodeKey::parse("k3x9a2").unwrap(),
            NodeKey::parse("p7d2q0").unwrap(),
            NodeKey::parse("t4sk22").unwrap(),
        );
        store.set_above(dupont.clone(), vec![clients.clone()]);
        store.set_above(lab.clone(), vec![dupont.clone(), clients.clone()]);
        let w = CapabilityWidgets::new(
            Arc::new(registry()),
            Arc::new(store.clone()),
            "https://stroma.acme.example/_stroma/v0/".into(),
        );
        assert!(
            w.at(&dupont).await.unwrap().is_empty(),
            "not enabled: no widget"
        );

        store
            .write(&install("k3x9a2", "default", true), &entry())
            .await
            .unwrap();
        let got = w.at(&dupont).await.unwrap();
        assert_eq!(got.len(), 1, "echo has no widget");
        assert_eq!(got[0].id, "stroma-cap-mail");
        assert_eq!(got[0].name, "E-mail");
        assert_eq!(
            got[0].url,
            "https://mail.acme.example/widget/index.html?stroma_api=https%3A%2F%2Fstroma.acme.example%2F_stroma%2Fv0&capability=mail&node=p7d2q0&room=$matrix_room_id&user=$matrix_user_id&widgetId=$matrix_widget_id"
        );

        // Disabled below: gone there, kept above; another instance enabled below brings it back.
        store
            .write(&install("t4sk22", "default", false), &entry())
            .await
            .unwrap();
        assert!(w.at(&lab).await.unwrap().is_empty());
        assert_eq!(w.at(&clients).await.unwrap().len(), 1);
        store
            .write(&install("t4sk22", "support", true), &entry())
            .await
            .unwrap();
        assert_eq!(w.at(&lab).await.unwrap().len(), 1);

        // A command center: every capability with a widget, no node.
        let dm = w.everywhere();
        assert_eq!(dm.len(), 1);
        assert!(!dm[0].url.contains("node="));
    }
}
