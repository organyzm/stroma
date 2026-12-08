// SPDX-License-Identifier: AGPL-3.0-or-later
//! The capabilities the daemon loaded: manifest, endpoint, signing secret and,
//! for per-user accounts, the OAuth provider.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;
use stroma_actions::{Catalog, CatalogError, ExecutorRef};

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

    pub fn get(&self, name: &str) -> Option<&Arc<Service>> {
        self.services.get(name)
    }

    pub fn is_empty(&self) -> bool {
        self.services.is_empty()
    }

    pub fn services(&self) -> impl Iterator<Item = &Arc<Service>> {
        self.services.values()
    }

    /// The capability and declaration of an action (`mail.send`).
    pub fn of_action(&self, action: &str) -> Option<(&Arc<Service>, &ActionDecl)> {
        let (cap, _) = action.split_once('.')?;
        let s = self.services.get(cap)?;
        s.manifest.actions.get(action).map(|a| (s, a))
    }

    /// Adds every capability's actions to the catalog, each with its
    /// capability's executor (`ExecutorRef` = the capability's name).
    pub fn register(&self, catalog: &mut Catalog) -> Result<(), CatalogError> {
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

    /// What the API lists.
    pub fn describe(&self) -> Vec<Value> {
        self.services
            .values()
            .map(|s| s.manifest.describe())
            .collect()
    }
}
