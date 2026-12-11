// SPDX-License-Identifier: AGPL-3.0-or-later
//! The capabilities the daemon loaded: manifest, endpoint, signing secret and,
//! for per-user accounts, the OAuth provider.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use serde_json::Value;
use stroma_actions::received::ActionHosts;
use stroma_actions::{ActionDescriptor, Catalog, CatalogError, ExecutorRef};

use crate::manifest::{ActionDecl, Manifest};
use crate::oauth::OAuthProvider;
use crate::sign::Signer;

/// One capability as served.
#[derive(Debug, Clone)]
pub struct Service {
    pub manifest: Manifest,
    /// Base URL of its endpoint: Stroma calls `<url>/actions/<action>` and
    /// `<url>/events`.
    pub url: String,
    pub signer: Signer,
    pub oauth: Option<Arc<dyn OAuthProvider>>,
}

/// Every loaded capability, by name.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    services: BTreeMap<String, Arc<Service>>,
    /// Where browsers reach a capability's public files (its widget), by name.
    public_urls: BTreeMap<String, String>,
    /// Actions received as packages (`action.create`) that a capability serves, by name.
    received: Arc<RwLock<BTreeMap<String, ActionDecl>>>,
}

/// A capability's widget as browsers reach it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetDecl {
    pub capability: String,
    /// Absolute URL of its page (without the parameters Stroma adds).
    pub url: String,
    pub name: String,
}

/// Whether a URL is absolute (`http://` or `https://`).
fn is_absolute(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, service: Service) -> Result<(), String> {
        let name = service.manifest.name.clone();
        if self.services.contains_key(&name) {
            return Err(format!("capability {name} is loaded twice"));
        }
        self.services.insert(name, Arc::new(service));
        Ok(())
    }

    /// Where browsers reach the public files of capability `name` (its
    /// widget's relative URL is resolved against it).
    pub fn set_public_url(&mut self, name: &str, url: &str) {
        self.public_urls
            .insert(name.to_owned(), url.trim_end_matches('/').to_owned());
    }

    /// The widget of a capability, if its manifest declares one that browsers
    /// can reach: an absolute `[widget] url`, or a relative one resolved
    /// against the service's `public_url`.
    pub fn widget_of(&self, name: &str) -> Option<WidgetDecl> {
        let s = self.services.get(name)?;
        let (url, title) = s.manifest.widget.as_ref()?;
        let url = if is_absolute(url) {
            url.clone()
        } else {
            let base = self.public_urls.get(name)?;
            format!("{base}/{}", url.trim_start_matches('/'))
        };
        Some(WidgetDecl {
            capability: name.to_owned(),
            url,
            name: title.clone().unwrap_or_else(|| s.manifest.summary.clone()),
        })
    }

    /// Every widget browsers can reach, by capability name.
    pub fn widgets(&self) -> Vec<WidgetDecl> {
        self.services
            .keys()
            .filter_map(|n| self.widget_of(n))
            .collect()
    }

    /// Origins of the widgets (scheme, host and port): the API answers their
    /// cross-origin calls (CORS).
    pub fn widget_origins(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .widgets()
            .iter()
            .filter_map(|w| origin_of(&w.url))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    pub fn get(&self, name: &str) -> Option<&Arc<Service>> {
        self.services.get(name)
    }

    pub fn is_empty(&self) -> bool {
        self.services.is_empty()
    }

    pub fn services(&self) -> impl Iterator<Item = &Arc<Service>> {
        self.services.values()
    }

    /// The capability and declaration of an action (`mail.send`): from its
    /// manifest, or received later (`action.create`, served by that capability).
    pub fn of_action(&self, action: &str) -> Option<(Arc<Service>, ActionDecl)> {
        let (cap, _) = action.split_once('.')?;
        let s = self.services.get(cap)?;
        if let Some(a) = s.manifest.actions.get(action) {
            return Some((s.clone(), a.clone()));
        }
        let received = self.received.read().unwrap_or_else(|e| e.into_inner());
        received.get(action).map(|a| (s.clone(), a.clone()))
    }

    /// Adds every capability's actions to the catalog, each with its
    /// capability's executor (`ExecutorRef` = the capability's name).
    pub fn register(&self, catalog: &Catalog) -> Result<(), CatalogError> {
        for s in self.services.values() {
            for a in s.manifest.actions.values() {
                catalog.register(a.schema.clone(), ExecutorRef(s.manifest.name.clone()))?;
            }
        }
        Ok(())
    }

    /// The approvals the manifests declare, by action.
    pub fn approvals(&self) -> Vec<(String, crate::manifest::ApprovalDecl)> {
        self.services
            .values()
            .flat_map(|s| s.manifest.actions.values())
            .filter_map(|a| a.approval.clone().map(|ap| (a.name.clone(), ap)))
            .collect()
    }

    /// What the API lists (with the widget's reachable URL, when there is one).
    pub fn describe(&self) -> Vec<Value> {
        self.services
            .values()
            .map(|s| {
                let mut v = s.manifest.describe();
                if let Some(w) = self.widget_of(&s.manifest.name) {
                    v["widget"] = serde_json::json!({ "url": w.url, "name": w.name });
                }
                v
            })
            .collect()
    }
}

/// A received action served by a capability: the same declaration as its manifest's own.
impl ActionHosts for Registry {
    fn serves(&self, service: &str) -> bool {
        self.services.contains_key(service)
    }

    fn host(&self, d: &ActionDescriptor) -> Result<(), String> {
        let cap = d.service.as_deref().unwrap_or_default();
        if !self.services.contains_key(cap) || !d.name.starts_with(&format!("{cap}.")) {
            return Err(format!("{}: not an action of capability {cap}", d.name));
        }
        let Some(node) = d.targets.iter().find(|t| t.field == "node") else {
            return Err(format!(
                "{}: an action of a capability names its space (input node = node:<permission>)",
                d.name
            ));
        };
        let decl = ActionDecl {
            name: d.name.clone(),
            summary: d.summary.clone(),
            requires: node.permission.clone(),
            approval: None,
            schema: d.input_schema.clone(),
            node_fields: d
                .targets
                .iter()
                .filter(|t| t.field != "node")
                .map(|t| t.field.clone())
                .collect(),
            private_output: d.private_output,
        };
        let mut received = self.received.write().unwrap_or_else(|e| e.into_inner());
        received.insert(d.name.clone(), decl);
        Ok(())
    }

    fn unhost(&self, id: &str) {
        let mut received = self.received.write().unwrap_or_else(|e| e.into_inner());
        received.remove(id);
    }
}

/// `https://host[:port]` of an absolute URL.
pub fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    if host.is_empty() || !(scheme == "https" || scheme == "http") {
        return None;
    }
    Some(format!("{scheme}://{host}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Manifest;

    fn service(widget: &str) -> Service {
        let m = Manifest::from_toml(&format!(
            "name = \"mail\"\nsummary = \"Mail\"\n[widget]\n{widget}\n[actions.send]\n[actions.send.input]\nto = \"email\"\n"
        ))
        .unwrap();
        Service {
            manifest: m,
            url: "http://mail:8090".into(),
            signer: crate::Signer::new(b"0123456789abcdef0123456789abcdef"),
            oauth: None,
        }
    }

    #[test]
    fn widget_urls_are_absolute_or_resolved_against_the_public_url() {
        let mut r = Registry::new();
        r.add(service("url = \"widget/index.html\"\nname = \"E-mail\""))
            .unwrap();
        assert_eq!(
            r.widget_of("mail"),
            None,
            "relative without a public URL: none"
        );
        r.set_public_url("mail", "https://mail.acme.example/");
        let w = r.widget_of("mail").unwrap();
        assert_eq!(w.url, "https://mail.acme.example/widget/index.html");
        assert_eq!(w.name, "E-mail");
        assert_eq!(
            r.widget_origins(),
            vec!["https://mail.acme.example".to_owned()]
        );
        assert_eq!(
            r.describe()[0]["widget"]["url"],
            "https://mail.acme.example/widget/index.html"
        );

        let mut r = Registry::new();
        r.add(service("url = \"https://w.other.example:8443/mail/\""))
            .unwrap();
        let w = r.widget_of("mail").unwrap();
        assert_eq!(w.name, "Mail", "the summary when the widget has no name");
        assert_eq!(
            r.widget_origins(),
            vec!["https://w.other.example:8443".to_owned()]
        );
    }

    #[test]
    fn origins() {
        assert_eq!(
            origin_of("https://a.example/x?y"),
            Some("https://a.example".into())
        );
        assert_eq!(
            origin_of("http://a.example:8080"),
            Some("http://a.example:8080".into())
        );
        assert_eq!(origin_of("ftp://a.example/"), None);
        assert_eq!(origin_of("widget/index.html"), None);
    }
}
