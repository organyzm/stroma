// SPDX-License-Identifier: AGPL-3.0-or-later
//! The `secrets` impacts of a preview, after those of the inner provider (the
//! model's access impacts): which account a capability's call would receive and
//! where it was set (`secrets.used`), or which spaces an account set by
//! `capability.enable` / `account.set` would serve (`secrets.set`). Field names
//! only, never a value.

use std::sync::Arc;

use async_trait::async_trait;
use stroma_graph::Actor;
use stroma_graph::ports::impacts::{Impact, ImpactProvider};
use stroma_graph::preview::StructurePreview;

use crate::manifest::AccountKind;
use crate::mgmt::{
    ACCOUNT_CONNECT, ACCOUNT_DISCONNECT, ACCOUNT_SET, CAPABILITY_COPY, CAPABILITY_ENABLE,
};
use crate::registry::Registry;
use crate::resolve;
use crate::store::CapStore;

#[derive(Debug, Clone)]
pub struct SecretsImpacts {
    inner: Arc<dyn ImpactProvider>,
    registry: Arc<Registry>,
    store: Arc<dyn CapStore>,
}

impl SecretsImpacts {
    pub fn new(
        inner: Arc<dyn ImpactProvider>,
        registry: Arc<Registry>,
        store: Arc<dyn CapStore>,
    ) -> Self {
        Self {
            inner,
            registry,
            store,
        }
    }

    async fn secrets(&self, actor: &Actor, s: &StructurePreview) -> Option<Impact> {
        if matches!(s.action.as_str(), CAPABILITY_ENABLE | ACCOUNT_SET) {
            let node = s.node.as_ref()?;
            return Some(Impact {
                kind: "secrets.set".into(),
                summary: format!(
                    "the account set here is sent to the capability by every call in {node} and below that has no account of its own (never readable back)"
                ),
                subjects: vec![node.to_string()],
            });
        }
        if s.action == CAPABILITY_COPY {
            let node = s.node.as_ref()?;
            return Some(Impact {
                kind: "secrets.set".into(),
                summary: format!(
                    "the settings and the account that serve in {node} are installed on the other space too, the account sealed again there by Stroma (never shown, never through the client)"
                ),
                subjects: vec![node.to_string()],
            });
        }
        if s.action == ACCOUNT_DISCONNECT {
            return Some(Impact {
                kind: "secrets.removed".into(),
                summary: format!("your own account is taken away ({})", actor.user),
                subjects: vec![actor.user.to_string()],
            });
        }
        if s.action == ACCOUNT_CONNECT {
            return Some(Impact {
                kind: "secrets.set".into(),
                summary: format!(
                    "your own account, sent only with your calls ({})",
                    actor.user
                ),
                subjects: vec![actor.user.to_string()],
            });
        }
        let (svc, _) = self.registry.of_action(&s.action)?;
        let cap = &svc.manifest.name;
        let node = s.node.as_ref()?;
        let installs = self.store.installs_above(&node.key, Some(cap)).await.ok()?;
        let install = resolve::choose(&installs, cap, None).ok()?;
        let mine = if svc.manifest.account == AccountKind::UserOrSpace {
            self.store
                .user_account(&actor.user, cap)
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        if let Some(a) = mine {
            return Some(Impact {
                kind: "secrets.used".into(),
                summary: format!(
                    "{cap} receives your own account first: {} (values never shown)",
                    a.fields.join(", ")
                ),
                subjects: a.fields,
            });
        }
        match svc.manifest.account {
            AccountKind::None => None,
            AccountKind::Space | AccountKind::UserOrSpace => {
                let acct = self
                    .store
                    .space_account(&node.key, cap, &install.instance)
                    .await
                    .ok()
                    .flatten();
                Some(match acct {
                    Some(a) => Impact {
                        kind: "secrets.used".into(),
                        summary: format!(
                            "{cap} (instance {}, enabled on {}) receives the account set on {}: {} (values never shown)",
                            install.instance,
                            install.node,
                            a.scope.owner(),
                            a.fields.join(", ")
                        ),
                        subjects: a.fields,
                    },
                    None => Impact {
                        kind: "secrets.missing".into(),
                        summary: format!(
                            "no account of {cap} on this space or above: the call would fail"
                        ),
                        subjects: Vec::new(),
                    },
                })
            }
            AccountKind::User => {
                let acct = self
                    .store
                    .user_account(&actor.user, cap)
                    .await
                    .ok()
                    .flatten();
                Some(match acct {
                    Some(a) => Impact {
                        kind: "secrets.used".into(),
                        summary: format!(
                            "{cap} receives your own account: {} (values never shown)",
                            a.fields.join(", ")
                        ),
                        subjects: a.fields,
                    },
                    None => Impact {
                        kind: "secrets.missing".into(),
                        summary: format!(
                            "you have not connected an account of {cap}: the call would fail"
                        ),
                        subjects: Vec::new(),
                    },
                })
            }
        }
    }
}

#[async_trait]
impl ImpactProvider for SecretsImpacts {
    async fn impacts(&self, actor: &Actor, structure: &StructurePreview) -> Vec<Impact> {
        let mut out = self.inner.impacts(actor, structure).await;
        out.extend(self.secrets(actor, structure).await);
        out
    }
}
