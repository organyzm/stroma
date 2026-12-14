// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a structure change does to people, shown in its preview: who gains
//! or loses the roles inherited from above (`access.*`), and who is invited
//! to or removed from the rooms that move (`members.*`). Computed before the
//! change (the preview is rolled back), from the ancestors it gains and loses.

use std::collections::BTreeSet;

use async_trait::async_trait;
use stroma_graph::ports::impacts::{Impact, ImpactProvider};
use stroma_graph::preview::StructurePreview;
use stroma_graph::{Actor, ChangeEvent, Hydration, NodeKey, RoomOrigin, UserId};

use crate::Authz;
use crate::store::AuthzError;

fn names(people: &BTreeSet<UserId>) -> String {
    let mut v: Vec<&str> = people.iter().map(UserId::as_str).take(5).collect();
    if people.len() > 5 {
        v.push("…");
    }
    v.join(", ")
}

impl Authz {
    async fn impacts_of(
        &self,
        key: &NodeKey,
        gained: &[NodeKey],
        lost: &[NodeKey],
    ) -> Result<Vec<Impact>, AuthzError> {
        let Some(path) = self.engine.path(key).await? else {
            return Ok(Vec::new());
        };
        let keys = path.keys();
        // A barrier (`inherit: false`) takes nothing from the ancestors it gains.
        let gained: &[NodeKey] = if path.barriers.contains(key) {
            &[]
        } else {
            gained
        };
        let lost_set: BTreeSet<&NodeKey> = lost.iter().collect();
        // A role of `scope: here` given above never reaches the moved node.
        let reaches =
            |g: &crate::store::Grant| g.node == *key || self.model().scope_of(&g.role).is_below();
        let before: BTreeSet<UserId> = self
            .store()
            .grants_on(&keys)
            .await?
            .into_iter()
            .filter(|g| reaches(g))
            .map(|g| g.user)
            .collect();
        let kept: Vec<NodeKey> = keys
            .iter()
            .filter(|k| !lost_set.contains(k))
            .cloned()
            .chain(gained.iter().cloned())
            .collect();
        let after: BTreeSet<UserId> = self
            .store()
            .grants_on(&kept)
            .await?
            .into_iter()
            .filter(|g| reaches(g))
            .map(|g| g.user)
            .collect();
        let losing: BTreeSet<UserId> = before.difference(&after).cloned().collect();
        let gaining: BTreeSet<UserId> = after.difference(&before).cloned().collect();
        let rooms = {
            let mut tx = self.engine.graph.begin().await?;
            let mut nodes = tx.nodes_below(key).await?;
            nodes.push(path.node.clone());
            tx.rollback().await?;
            nodes
                .iter()
                .filter(|n| {
                    matches!(
                        n.hydration,
                        Hydration::Ready {
                            origin: RoomOrigin::Created,
                            ..
                        }
                    )
                })
                .count()
        };
        let name = &path.node.name;
        let mut out = Vec::new();
        if !losing.is_empty() {
            out.push(Impact {
                kind: "access.lost".into(),
                summary: format!(
                    "{} lose the role they had above {name}: {}",
                    losing.len(),
                    names(&losing)
                ),
                subjects: losing.iter().map(ToString::to_string).collect(),
            });
            if rooms > 0 {
                out.push(Impact {
                    kind: "members.removed".into(),
                    summary: format!("removed from {rooms} room(s) at and below {name} unless another role keeps them"),
                    subjects: losing.iter().map(ToString::to_string).collect(),
                });
            }
        }
        if !gaining.is_empty() {
            out.push(Impact {
                kind: "access.gained".into(),
                summary: format!(
                    "{} gain a role on {name} from its new place: {}",
                    gaining.len(),
                    names(&gaining)
                ),
                subjects: gaining.iter().map(ToString::to_string).collect(),
            });
            if rooms > 0 {
                out.push(Impact {
                    kind: "members.invited".into(),
                    summary: format!("invited to {rooms} room(s) at and below {name}"),
                    subjects: gaining.iter().map(ToString::to_string).collect(),
                });
            }
        }
        Ok(out)
    }
}

#[async_trait]
impl ImpactProvider for Authz {
    async fn impacts(&self, _actor: &Actor, structure: &StructurePreview) -> Vec<Impact> {
        let mut out = Vec::new();
        for c in &structure.changes {
            let r = match c {
                ChangeEvent::ParentAdded { key, gained, .. } => {
                    self.impacts_of(key, gained, &[]).await
                }
                ChangeEvent::ParentRemoved { key, lost, .. } => {
                    self.impacts_of(key, &[], lost).await
                }
                ChangeEvent::NodeMoved {
                    key, gained, lost, ..
                } => self.impacts_of(key, gained, lost).await,
                _ => continue,
            };
            match r {
                Ok(v) => out.extend(v),
                Err(e) => out.push(Impact {
                    kind: "access.unknown".into(),
                    summary: format!("cannot compute who gains or loses access: {e}"),
                    subjects: Vec::new(),
                }),
            }
        }
        out
    }
}
