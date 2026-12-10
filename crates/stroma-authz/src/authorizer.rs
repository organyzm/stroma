// SPDX-License-Identifier: AGPL-3.0-or-later
//! The [`Authorizer`] of the write path, from the model.
//!
//! For each node an action names, the permission the model asks for that
//! target (`actions:` of the model, else the action's schema) must hold.
//! Then the rules no model changes (decision 4):
//!
//! - nobody grants a role they do not hold on that node;
//! - an agent never approves (permission `approve`);
//! - leaving one's own role is always allowed (`role.revoke` of oneself),
//!   except for the last owner of a root (the executor refuses it);
//! - adopting a room also needs level 50 in that room (its admins decide);
//! - entering a room on demand (`space.join`) needs a role that holds on
//!   its node (visibility alone lets one see, not enter).
//!
//! Creating at the top level is open to every signed-in person, who becomes
//! the owner of the new root. Any failure to read refuses (fails closed).

use async_trait::async_trait;
use serde_json::Value;
use stroma_actions::{Authorizer, AuthzDecision, AuthzRequest};
use stroma_graph::actions::SPACE_ADOPT;
use stroma_graph::{RoomId, UserId};

use crate::Authz;
use crate::executor::{
    MEMBER_INVITE, MEMBER_JOIN, ROLE_GRANT, ROLE_REVOKE, SPACE_JOIN, SPACE_SET_VISIBILITY,
};
use crate::model::ANYONE;
use crate::store::AuthzError;

/// Level needed in a room to adopt it.
pub const ADOPT_LEVEL: i64 = 50;

impl Authz {
    /// Permitted, refused (with the reason), or only proposed (`ask`).
    pub async fn decide(&self, req: &AuthzRequest) -> Result<AuthzDecision, AuthzError> {
        let refuse = |reason: String| Ok(AuthzDecision::Refuse { reason });
        let mut proposed: Option<(String, String, Option<String>)> = None;
        match self.decide_checks(req, &mut proposed).await? {
            Some(reason) => refuse(reason),
            None => Ok(match proposed {
                Some((reason, by, on)) => AuthzDecision::Propose { reason, by, on },
                None => AuthzDecision::Permit,
            }),
        }
    }

    /// `None`: permitted (or proposed, then `proposed` says why); `Some(reason)`: refused.
    async fn decide_checks(
        &self,
        req: &AuthzRequest,
        proposed: &mut Option<(String, String, Option<String>)>,
    ) -> Result<Option<String>, AuthzError> {
        self.catch_up_owners().await?;
        let user = &req.actor.user;
        let input_user = req
            .input
            .get("user")
            .and_then(Value::as_str)
            .and_then(|u| UserId::parse(u).ok());
        let self_revoke = req.action == ROLE_REVOKE && input_user.as_ref() == Some(user);
        // A kind may ask its own permission on the parent to be created (`create:`).
        let kind_create = if matches!(req.action.as_str(), "space.create" | "space.adopt") {
            req.input
                .get("kind")
                .and_then(Value::as_str)
                .and_then(|k| stroma_graph::KindName::parse(k).ok())
                .and_then(|k| self.engine.kind_def(&k))
                .and_then(|d| d.create)
        } else {
            None
        };
        if let Some(p) = &kind_create
            && !self.model().permissions.contains_key(p)
        {
            return Ok(Some(format!(
                "the kind asks permission {p} to be created, which the model does not have"
            )));
        }
        // A kind may ask its own permission on a node of it to give it a parent or take one away (`link:`).
        let kind_link = if matches!(
            req.action.as_str(),
            "space.add_parent" | "space.remove_parent"
        ) {
            req.targets
                .iter()
                .find(|t| t.role == "node")
                .and_then(|t| t.kind.as_ref())
                .and_then(|k| self.engine.kind_def(k))
                .and_then(|d| d.link)
        } else {
            None
        };
        if let Some(p) = &kind_link
            && !self.model().permissions.contains_key(p)
        {
            return Ok(Some(format!(
                "the kind asks permission {p} to be linked, which the model does not have"
            )));
        }
        for t in &req.targets {
            let permission = match (&kind_create, &kind_link, t.role.as_str()) {
                (Some(p), _, "parent") => p.clone(),
                (_, Some(p), "node") => p.clone(),
                _ => self
                    .model()
                    .permission_for(&req.action, &t.role)
                    .unwrap_or(&t.permission)
                    .to_owned(),
            };
            if req.actor.is_agent() && permission == "approve" {
                return Ok(Some(format!("{user} is an agent: an agent never approves")));
            }
            let Some(node) = &t.node else {
                continue;
            };
            if self_revoke && t.role == "node" {
                continue;
            }
            if !self.allowed(user, &permission, node).await? {
                let ex = self.engine.explain(user, &permission, node).await?;
                if ex.allowed {
                    // The tuples moved meanwhile: Postgres decides.
                    continue;
                }
                // Ask lower than run: who holds `ask` there may propose it.
                if let Some(spec) = self.model().approval_for(&req.action)
                    && let Some(ask) = &spec.ask
                    && spec.ask_on() == t.role
                    && (ask == ANYONE || self.engine.explain(user, ask, node).await?.allowed)
                {
                    let (on, there) = match spec.ask_on() {
                        "node" => (None, String::new()),
                        on => (Some(on.to_owned()), format!(" on its {on}")),
                    };
                    *proposed = Some((
                        format!(
                            "{} may propose {} ({}); it runs once someone who holds {}{there} approves",
                            user,
                            req.action,
                            if ask == ANYONE { "anyone may" } else { ask },
                            spec.by
                        ),
                        spec.by.clone(),
                        on,
                    ));
                    continue;
                }
                return Ok(Some(format!(
                    "{} ({}: {})",
                    ex.reason,
                    t.role,
                    ex.path.first().cloned().unwrap_or_default()
                )));
            }
        }
        if let Some(reason) = self.share_refusal(req).await? {
            return Ok(Some(reason));
        }
        if req.action == ROLE_GRANT || req.action == MEMBER_INVITE {
            let role = req
                .input
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !self.model().has_role(role) {
                return Ok(Some(format!("unknown role {role}")));
            }
            if let Some(node) = req
                .targets
                .iter()
                .find(|t| t.role == "node")
                .and_then(|t| t.node.clone())
            {
                let mine = self.engine.role_of(user, &node).await?;
                if !mine
                    .as_deref()
                    .is_some_and(|m| self.model().includes(m, role))
                {
                    return Ok(Some(format!(
                        "{user} holds {} there: nobody grants a role they do not hold ({role})",
                        mine.unwrap_or_else(|| "no role".into())
                    )));
                }
            }
        }
        if req.action == MEMBER_JOIN
            && let Some(node) = req
                .targets
                .iter()
                .find(|t| t.role == "node")
                .and_then(|t| t.node.clone())
        {
            // An entry the model opens (`joins:`): a role taken by oneself.
            let role = req
                .input
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(spec) = self.model().joins.get(role) else {
                return Ok(Some(format!(
                    "nobody takes {role} by themselves: the model opens no entry for it (joins:); ask for it (access.request)"
                )));
            };
            if req.actor.is_agent() {
                return Ok(Some(format!(
                    "{user} is an agent: an agent takes no role by itself"
                )));
            }
            let vis = self.engine.effective_visibility(&node).await?;
            if vis < spec.visibility {
                return Ok(Some(format!(
                    "this space is {}: {role} is open to entries on {} spaces only",
                    vis.as_str(),
                    spec.visibility.as_str()
                )));
            }
            if spec.mode == crate::model::JoinMode::Request
                && !self.allowed(user, &spec.by, &node).await?
            {
                *proposed = Some((
                    format!(
                        "{user} asks to join as {role}; it runs once someone who holds {} approves",
                        spec.by
                    ),
                    spec.by.clone(),
                    None,
                ));
            }
        }
        if req.action == SPACE_JOIN
            && let Some(node) = req
                .targets
                .iter()
                .find(|t| t.role == "node")
                .and_then(|t| t.node.clone())
        {
            // Entering a room on demand: only who belongs there (a role that
            // holds on the node), never by visibility alone.
            let audience = self.engine.audience(&node).await?;
            if !audience.members.contains(user) {
                let ex = self.engine.explain(user, "view", &node).await?;
                let why = if ex.allowed {
                    format!("{user} may see it ({}) but has no role there", ex.reason)
                } else {
                    ex.reason
                };
                return Ok(Some(format!(
                    "{why}: entering its room needs a role there or above (ask for one: access.request)"
                )));
            }
        }
        if req.action == SPACE_ADOPT {
            let room = req
                .input
                .get("room")
                .and_then(Value::as_str)
                .and_then(|r| RoomId::parse(r).ok());
            let Some(room) = room else {
                return Ok(Some("no room to adopt".into()));
            };
            let Some(matrix) = self.matrix() else {
                return Ok(Some("no Matrix connection to check the room".into()));
            };
            let level = stroma_matrix::levels::power_of(matrix.as_ref(), &room, user)
                .await
                .map_err(|e| AuthzError::Other(e.to_string()))?;
            if level < ADOPT_LEVEL {
                return Ok(Some(format!(
                    "{user} has level {level} in {room}; adopting it needs {ADOPT_LEVEL}"
                )));
            }
        }
        Ok(None)
    }
}

impl Authz {
    /// `share: false` (a kind that is never shared, e.g. a person's own space):
    /// on such a node or below it, nobody else is given a role, invited or let in,
    /// and its visibility stays private.
    async fn share_refusal(&self, req: &AuthzRequest) -> Result<Option<String>, AuthzError> {
        let shares = match req.action.as_str() {
            ROLE_GRANT => {
                req.input.get("user").and_then(Value::as_str) != Some(req.actor.user.as_str())
            }
            MEMBER_JOIN | MEMBER_INVITE => true,
            SPACE_SET_VISIBILITY => {
                req.input.get("visibility").and_then(Value::as_str) != Some("private")
            }
            _ => false,
        };
        if !shares {
            return Ok(None);
        }
        let Some(node) = req
            .targets
            .iter()
            .find(|t| t.role == "node")
            .and_then(|t| t.node.clone())
        else {
            return Ok(None);
        };
        Ok(self.engine.unshared(&node).await?.map(|n| {
            let place = if n.key == node {
                format!("{} is", n.name)
            } else {
                format!("{} is under {}, which is", node, n.name)
            };
            format!(
                "{place} a {} (share: false): never shared, nobody else is given a role, invited or let in ({})",
                n.kind, req.action
            )
        }))
    }
}

#[async_trait]
impl Authorizer for Authz {
    async fn authorize(&self, request: &AuthzRequest) -> AuthzDecision {
        match self.decide(request).await {
            Ok(d) => d,
            Err(AuthzError::NotFound(what)) => AuthzDecision::Refuse {
                reason: format!("not found: {what}"),
            },
            Err(e) => AuthzDecision::Refuse {
                reason: format!("cannot check permissions: {e}"),
            },
        }
    }
}
