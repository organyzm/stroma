// SPDX-License-Identifier: AGPL-3.0-or-later
//! [`AuthzStore`] in memory, over any [`GraphStore`] (tests, `MemStore`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use stroma_graph::ports::store::{CallStatus, GraphStore};
use stroma_graph::{NodeKey, UserId};

use super::{AuthzChange, AuthzError, AuthzStore, Grant, Write, WriteCtx};
use crate::model::{OWNER, Visibility};
use crate::tuple::Tuple;

#[derive(Debug, Default)]
struct State {
    grants: BTreeMap<(NodeKey, UserId), String>,
    visibility: BTreeMap<NodeKey, Visibility>,
    log: Vec<(i64, AuthzChange)>,
    cursors: BTreeMap<String, i64>,
    mirror: BTreeSet<Tuple>,
    meta: BTreeMap<String, serde_json::Value>,
}

/// Roles and visibility in memory.
#[derive(Debug, Clone)]
pub struct MemAuthzStore {
    graph: Arc<dyn GraphStore>,
    state: Arc<Mutex<State>>,
    barriers: Arc<Mutex<BTreeSet<stroma_graph::KindName>>>,
}

impl MemAuthzStore {
    pub fn new(graph: Arc<dyn GraphStore>) -> Self {
        Self {
            graph,
            state: Arc::new(Mutex::new(State::default())),
            barriers: Arc::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[async_trait]
impl AuthzStore for MemAuthzStore {
    fn set_barrier_kinds(&self, kinds: BTreeSet<stroma_graph::KindName>) {
        *self
            .barriers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kinds;
    }

    async fn grants_on(&self, nodes: &[NodeKey]) -> Result<Vec<Grant>, AuthzError> {
        let want: BTreeSet<&NodeKey> = nodes.iter().collect();
        Ok(self
            .lock()
            .grants
            .iter()
            .filter(|((n, _), _)| want.contains(n))
            .map(|((n, u), r)| Grant {
                node: n.clone(),
                user: u.clone(),
                role: r.clone(),
            })
            .collect())
    }

    async fn grants_of(&self, user: &UserId) -> Result<Vec<Grant>, AuthzError> {
        Ok(self
            .lock()
            .grants
            .iter()
            .filter(|((_, u), _)| u == user)
            .map(|((n, u), r)| Grant {
                node: n.clone(),
                user: u.clone(),
                role: r.clone(),
            })
            .collect())
    }

    async fn visibilities(&self) -> Result<BTreeMap<NodeKey, Visibility>, AuthzError> {
        Ok(self.lock().visibility.clone())
    }

    async fn write(&self, w: &Write, ctx: &WriteCtx) -> Result<Option<AuthzChange>, AuthzError> {
        let node = w.node();
        let mut tx = self.graph.begin().await?;
        let Some(n) = tx.node(node).await? else {
            tx.rollback().await?;
            return Err(AuthzError::NotFound(format!("node {node}")));
        };
        let barriers = if ctx.barrier_kinds.is_empty() {
            self.barriers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        } else {
            ctx.barrier_kinds.clone()
        };
        // A root, or a barrier (unless a removal from above leaves it without owner).
        let is_root = n.parents.is_empty() || (barriers.contains(&n.kind) && !ctx.orphan_barrier);
        let change = {
            let mut s = self.lock();
            let others_owning = |s: &State, user: &UserId| {
                s.grants
                    .iter()
                    .any(|((gn, gu), r)| gn == node && gu != user && r == OWNER)
            };
            let change = match w {
                Write::Grant { user, role, .. } => {
                    let prev = s.grants.get(&(node.clone(), user.clone())).cloned();
                    if prev.as_deref() == Some(role.as_str())
                        || (ctx.only_if_none && prev.is_some())
                    {
                        None
                    } else {
                        if is_root && prev.as_deref() == Some(OWNER) && !others_owning(&s, user) {
                            return Err(AuthzError::LastOwner {
                                node: n.id().to_string(),
                                user: user.to_string(),
                            });
                        }
                        s.grants.insert((node.clone(), user.clone()), role.clone());
                        Some(AuthzChange::RoleGranted {
                            node: node.clone(),
                            user: user.clone(),
                            role: role.clone(),
                            previous: prev,
                            by: ctx.by.clone(),
                            call_id: ctx.call_id.clone(),
                        })
                    }
                }
                Write::Revoke { user, .. } => {
                    let Some(prev) = s.grants.get(&(node.clone(), user.clone())).cloned() else {
                        return Err(AuthzError::NotFound(format!(
                            "{user} has no role on {}",
                            n.id()
                        )));
                    };
                    if is_root && prev == OWNER && !others_owning(&s, user) {
                        return Err(AuthzError::LastOwner {
                            node: n.id().to_string(),
                            user: user.to_string(),
                        });
                    }
                    s.grants.remove(&(node.clone(), user.clone()));
                    Some(AuthzChange::RoleRevoked {
                        node: node.clone(),
                        user: user.clone(),
                        previous: prev,
                        by: ctx.by.clone(),
                        call_id: ctx.call_id.clone(),
                    })
                }
                Write::SetVisibility { visibility, .. } => {
                    let prev = s.visibility.get(node).copied();
                    if prev == Some(*visibility) {
                        None
                    } else {
                        s.visibility.insert(node.clone(), *visibility);
                        Some(AuthzChange::VisibilitySet {
                            node: node.clone(),
                            visibility: *visibility,
                            previous: prev,
                            by: ctx.by.clone(),
                            call_id: ctx.call_id.clone(),
                        })
                    }
                }
            };
            if let Some(c) = &change {
                let seq = s.log.last().map_or(1, |(q, _)| q + 1);
                s.log.push((seq, c.clone()));
            }
            change
        };
        if let Some(j) = &ctx.journal {
            let mut e = j.clone();
            e.status = CallStatus::Done;
            tx.journal(&e).await?;
        }
        tx.commit().await?;
        Ok(change)
    }

    async fn log_poll(
        &self,
        reader: &str,
        limit: u32,
    ) -> Result<Vec<(i64, AuthzChange)>, AuthzError> {
        let mut s = self.lock();
        let cursor = *s.cursors.entry(reader.to_owned()).or_insert(0);
        Ok(s.log
            .iter()
            .filter(|(q, _)| *q > cursor)
            .take(limit as usize)
            .cloned()
            .collect())
    }

    async fn log_ack(&self, reader: &str, seq: i64) -> Result<(), AuthzError> {
        let mut s = self.lock();
        let c = s.cursors.entry(reader.to_owned()).or_insert(0);
        *c = (*c).max(seq);
        Ok(())
    }

    async fn mirror(&self, objects: Option<&[String]>) -> Result<BTreeSet<Tuple>, AuthzError> {
        let s = self.lock();
        Ok(match objects {
            None => s.mirror.clone(),
            Some(o) => {
                let want: BTreeSet<&String> = o.iter().collect();
                s.mirror
                    .iter()
                    .filter(|t| want.contains(&t.object))
                    .cloned()
                    .collect()
            }
        })
    }

    async fn mirror_apply(&self, add: &[Tuple], remove: &[Tuple]) -> Result<(), AuthzError> {
        let mut s = self.lock();
        for t in remove {
            s.mirror.remove(t);
        }
        s.mirror.extend(add.iter().cloned());
        Ok(())
    }

    async fn mirror_replace(&self, all: &BTreeSet<Tuple>) -> Result<(), AuthzError> {
        self.lock().mirror = all.clone();
        Ok(())
    }

    async fn meta_get(&self, key: &str) -> Result<Option<serde_json::Value>, AuthzError> {
        Ok(self.lock().meta.get(key).cloned())
    }

    async fn meta_set(&self, key: &str, value: &serde_json::Value) -> Result<(), AuthzError> {
        self.lock().meta.insert(key.to_owned(), value.clone());
        Ok(())
    }
}
