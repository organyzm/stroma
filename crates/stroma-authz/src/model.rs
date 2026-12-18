// SPDX-License-Identifier: AGPL-3.0-or-later
//! The authorization model: roles, permissions, visibility and the permission
//! each action asks, written in YAML (`models/default.yaml` is
//! `stroma/default`). A model may `extends` another and only adds to it;
//! the invariants of decision 4 hold whatever the model says (see
//! [`Model::validate`] and the executor of `role.*`).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use stroma_graph::KindSet;

/// The default model, embedded.
pub const DEFAULT_MODEL_YAML: &str = include_str!("../../../models/default.yaml");
/// Its name, for `extends`.
pub const DEFAULT_MODEL: &str = "stroma/default";

/// The role every root always has.
pub const OWNER: &str = "owner";

/// `ask: "*"` of an approval: anyone signed in may propose it on that target (e.g. put a space they do not see
/// in a RACI: its own people accept).
pub const ANYONE: &str = "*";
/// Permissions the core relies on; every model has them.
pub const CORE_PERMISSIONS: [&str; 5] = ["view", "contribute", "grant", "manage", "moderate"];
/// Relation names the compiled OpenFGA model uses for itself.
pub const RESERVED: [&str; 5] = ["ancestor", "insider", "public", "internal_in", "shared_by"];

/// private < internal < public.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    Private,
    Internal,
    Public,
}

impl Visibility {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Internal => "internal",
            Self::Public => "public",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "private" => Some(Self::Private),
            "internal" => Some(Self::Internal),
            "public" => Some(Self::Public),
            _ => None,
        }
    }
}

/// Where a role given on a node holds (`roles.<r>.scope`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// On the node and everything below it (the default).
    #[default]
    Below,
    /// On that node only: a member of a team is not a member of its projects.
    Here,
}

impl Scope {
    pub fn is_below(&self) -> bool {
        *self == Self::Below
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Below => "below",
            Self::Here => "here",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleDef {
    #[serde(default)]
    pub summary: String,
    /// Roles this one includes (an owner is also a member…).
    #[serde(default)]
    pub includes: Vec<String>,
    /// `below` (default): the role holds on the node and everything below
    /// it; `here`: on that node only. The owner is always `below`.
    #[serde(default, skip_serializing_if = "Scope::is_below")]
    pub scope: Scope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisibilityDef {
    #[serde(default = "default_visibility")]
    pub default: Visibility,
    /// Permissions that visibility opens (`view`).
    #[serde(default = "default_visibility_grants")]
    pub grants: Vec<String>,
}

fn default_visibility() -> Visibility {
    Visibility::Private
}

fn default_visibility_grants() -> Vec<String> {
    vec!["view".to_owned()]
}

impl Default for VisibilityDef {
    fn default() -> Self {
        Self {
            default: default_visibility(),
            grants: default_visibility_grants(),
        }
    }
}

/// When an action needs an approval.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalWhen {
    /// Every call, unless the caller already holds `by` (and is a person).
    #[default]
    Always,
    /// Only calls by an agent (an agent never approves, even for itself).
    Agent,
}

/// `approvals:` of a model (stroma-06): the action waits for someone holding
/// `by` on its node (`by: self`: the person an agent acts for).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalSpec {
    /// A permission of the model, or `self`.
    pub by: String,
    #[serde(default)]
    pub when: ApprovalWhen,
    /// The flow that orchestrates the wait (default: `stroma/default/approval`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<String>,
    /// Values of the flow's parameters for this action (`remind_after: 48h`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, String>,
    /// Ask lower than run (oz-stroma-02): who holds this permission on the
    /// target `on` may *propose* the action without holding what it asks;
    /// the call then waits for someone who holds `by`, and runs with the
    /// authority of who approved it (recorded). E.g. `role.grant: {by: grant,
    /// ask: contribute}`: a member proposes a person, an owner accepts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<String>,
    /// The target (its role in the call) `ask` replaces the permission of
    /// (default `node`); the other targets keep theirs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    /// What a decision needs (oz-confirmations): `device` (default: the person's verified device,
    /// rule R3) or `server` (her session is enough: an application without a verified device, a
    /// linked channel answering for her). Never `server` for an action of `device:`: such a call
    /// stays at the device level whatever this says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<ApprovalConfirm>,
}

/// `approvals.<a>.confirm`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalConfirm {
    #[default]
    Device,
    Server,
}

impl ApprovalSpec {
    /// The target `ask` applies to.
    pub fn ask_on(&self) -> &str {
        self.on.as_deref().unwrap_or("node")
    }
}

/// How an entry of `joins:` is taken.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JoinMode {
    /// The person asks; someone who holds `by` approves (default).
    #[default]
    Request,
    /// The person takes the role at once.
    Open,
}

/// `joins.<role>` of a model (oz-stroma-02): a role a person may take by
/// themselves (`member.join`) on a space they see by its visibility.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JoinSpec {
    #[serde(default)]
    pub mode: JoinMode,
    /// The least effective visibility of the space (`internal`, default, or
    /// `public`): a private space has no free entry.
    #[serde(default = "default_join_visibility")]
    pub visibility: Visibility,
    /// Who approves a request (a permission; default `grant`).
    #[serde(default = "default_join_by")]
    pub by: String,
}

fn default_join_visibility() -> Visibility {
    Visibility::Internal
}

fn default_join_by() -> String {
    "grant".into()
}

/// The model as written.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawModel {
    name: String,
    #[serde(default)]
    version: u32,
    #[serde(default)]
    extends: Option<String>,
    #[serde(default)]
    roles: BTreeMap<String, RoleDef>,
    #[serde(default)]
    permissions: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    visibility: Option<VisibilityDef>,
    #[serde(default)]
    actions: BTreeMap<String, BTreeMap<String, String>>,
    /// A kind set (as in `kinds/*.yaml`): the graph's kinds come from the model.
    #[serde(default)]
    kinds: Option<serde_yaml_ng::Value>,
    /// Raw OpenFGA type definitions added to the compiled model (JSON form).
    #[serde(default)]
    openfga_types: Vec<serde_json::Value>,
    /// Actions that only run from a checked device (stroma-requests): an
    /// encrypted request in the person's command center, rule R3. Patterns
    /// `role.*` allowed.
    #[serde(default)]
    device: Vec<String>,
    /// Actions that wait for an approval (stroma-approval).
    #[serde(default)]
    approvals: BTreeMap<String, ApprovalSpec>,
    /// Roles a person may take by themselves (`member.join`).
    #[serde(default)]
    joins: BTreeMap<String, JoinSpec>,
}

/// A model, merged with what it extends and validated.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub name: String,
    pub version: u32,
    pub roles: BTreeMap<String, RoleDef>,
    pub permissions: BTreeMap<String, Vec<String>>,
    pub visibility: VisibilityDef,
    pub actions: BTreeMap<String, BTreeMap<String, String>>,
    pub kinds: Option<KindSet>,
    pub openfga_types: Vec<serde_json::Value>,
    /// Actions that need a request from a checked device (`device:`); a
    /// model adds to the list it extends, never removes.
    pub device: Vec<String>,
    /// Actions that wait for an approval (`approvals:`), by action name or
    /// `prefix.*`; a model adds or replaces entries, never removes one.
    pub approvals: BTreeMap<String, ApprovalSpec>,
    /// Roles a person may take by themselves (`joins:`); none in
    /// `stroma/default`.
    pub joins: BTreeMap<String, JoinSpec>,
}

impl Model {
    /// Whether `action` must come from a checked device (exact name or
    /// `prefix.*`).
    pub fn needs_device(&self, action: &str) -> bool {
        self.device.iter().any(|p| match p.strip_suffix(".*") {
            Some(prefix) => action
                .strip_prefix(prefix)
                .is_some_and(|r| r.starts_with('.')),
            None => p == action,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("model {model}: {message}")]
pub struct ModelError {
    pub model: String,
    pub message: String,
}

fn valid_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && s.len() <= 40
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

impl Model {
    /// `stroma/default`.
    pub fn default_model() -> Self {
        Self::from_yaml(DEFAULT_MODEL_YAML).unwrap_or_else(|e| panic!("default model: {e}"))
    }

    /// Parses, merges with what it extends (only `stroma/default` is known),
    /// and validates.
    pub fn from_yaml(text: &str) -> Result<Self, ModelError> {
        let raw: RawModel = serde_yaml_ng::from_str(text).map_err(|e| ModelError {
            model: "?".into(),
            message: e.to_string(),
        })?;
        let name = raw.name.clone();
        let err = |message: String| ModelError {
            model: name.clone(),
            message,
        };
        let base = match raw.extends.as_deref() {
            None => None,
            Some(DEFAULT_MODEL) if name != DEFAULT_MODEL => Some(Self::default_model()),
            Some(other) => return Err(err(format!("cannot extend {other}: unknown model"))),
        };
        let kinds = match &raw.kinds {
            None => None,
            Some(v) => {
                let text = serde_yaml_ng::to_string(v).map_err(|e| err(e.to_string()))?;
                Some(KindSet::from_yaml(&text).map_err(|e| err(format!("kinds: {e}")))?)
            }
        };
        let mut m = match base {
            Some(b) => b,
            None => Self {
                name: name.clone(),
                version: raw.version,
                roles: BTreeMap::new(),
                permissions: BTreeMap::new(),
                visibility: VisibilityDef::default(),
                actions: BTreeMap::new(),
                kinds: None,
                openfga_types: Vec::new(),
                device: Vec::new(),
                approvals: BTreeMap::new(),
                joins: BTreeMap::new(),
            },
        };
        m.name = name.clone();
        m.version = raw.version;
        // Additive merge: a model never removes what it extends.
        for (role, def) in raw.roles {
            let e = m.roles.entry(role).or_default();
            if !def.summary.is_empty() {
                e.summary = def.summary;
            }
            // A model may narrow where a role holds (`scope: here`).
            if !def.scope.is_below() {
                e.scope = def.scope;
            }
            for i in def.includes {
                if !e.includes.contains(&i) {
                    e.includes.push(i);
                }
            }
        }
        for (p, roles) in raw.permissions {
            let e = m.permissions.entry(p).or_default();
            for r in roles {
                if !e.contains(&r) {
                    e.push(r);
                }
            }
        }
        if let Some(v) = raw.visibility {
            m.visibility.default = v.default;
            for g in v.grants {
                if !m.visibility.grants.contains(&g) {
                    m.visibility.grants.push(g);
                }
            }
        }
        for (action, targets) in raw.actions {
            m.actions.entry(action).or_default().extend(targets);
        }
        if kinds.is_some() {
            m.kinds = kinds;
        }
        m.openfga_types.extend(raw.openfga_types);
        for a in raw.device {
            if !m.device.contains(&a) {
                m.device.push(a);
            }
        }
        m.approvals.extend(raw.approvals);
        m.joins.extend(raw.joins);
        m.validate()?;
        Ok(m)
    }

    /// The invariants a model cannot change.
    pub fn validate(&self) -> Result<(), ModelError> {
        let err = |message: String| {
            Err(ModelError {
                model: self.name.clone(),
                message,
            })
        };
        if !self.roles.contains_key(OWNER) {
            return err("no owner role: every root always has an owner".into());
        }
        for (r, def) in &self.roles {
            if !valid_name(r) || RESERVED.contains(&r.as_str()) || r.ends_with("_here") {
                return err(format!("bad role name {r}"));
            }
            for i in &def.includes {
                if !self.roles.contains_key(i) {
                    return err(format!("role {r} includes unknown role {i}"));
                }
            }
        }
        if self.roles.get(OWNER).is_some_and(|d| !d.scope.is_below()) {
            return err(
                "the owner role holds below (scope: below): every node keeps an owner".into(),
            );
        }
        for r in self.roles.keys() {
            if self.includes_strictly(r, r) {
                return err(format!("role {r} includes itself"));
            }
            if !self.includes(OWNER, r) {
                return err(format!("owner must include every role ({r})"));
            }
        }
        for p in CORE_PERMISSIONS {
            if !self.permissions.contains_key(p) {
                return err(format!("permission {p} is missing"));
            }
        }
        for (p, roles) in &self.permissions {
            if !valid_name(p) || RESERVED.contains(&p.as_str()) || p.ends_with("_here") {
                return err(format!("bad permission name {p}"));
            }
            if self.roles.contains_key(p) {
                return err(format!("{p} is both a role and a permission"));
            }
            if roles.is_empty() {
                return err(format!("permission {p} has no role"));
            }
            for r in roles {
                if !self.roles.contains_key(r) {
                    return err(format!("permission {p} names unknown role {r}"));
                }
            }
        }
        for g in &self.visibility.grants {
            if !self.permissions.contains_key(g) {
                return err(format!("visibility opens unknown permission {g}"));
            }
        }
        for (a, targets) in &self.actions {
            for (role, p) in targets {
                if !self.permissions.contains_key(p) {
                    return err(format!("action {a} ({role}) asks unknown permission {p}"));
                }
            }
        }
        for a in &self.device {
            let name = a.strip_suffix(".*").unwrap_or(a);
            let ok = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_');
            if !ok {
                return err(format!("device: bad action name or pattern {a:?}"));
            }
        }
        for (a, spec) in &self.approvals {
            let name = a.strip_suffix(".*").unwrap_or(a);
            let ok = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_');
            if !ok {
                return err(format!("approvals: bad action name or pattern {a:?}"));
            }
            if spec.by != "self" && !self.permissions.contains_key(&spec.by) {
                return err(format!(
                    "approvals: {a} by unknown permission {} (a permission or self)",
                    spec.by
                ));
            }
            if let Some(ask) = &spec.ask {
                if ask != ANYONE && !self.permissions.contains_key(ask) {
                    return err(format!(
                        "approvals: {a}: ask names unknown permission {ask}"
                    ));
                }
                if spec.by == "self" {
                    return err(format!(
                        "approvals: {a}: ask needs someone who holds a permission (by), not self"
                    ));
                }
            }
            if let Some(on) = &spec.on
                && (spec.ask.is_none() || !valid_name(on))
            {
                return err(format!(
                    "approvals: {a}: on {on:?} needs ask and a target name"
                ));
            }
            if spec.flow.as_deref().is_some_and(|f| f.trim().is_empty()) {
                return err(format!("approvals: {a}: empty flow name"));
            }
            for k in spec.params.keys() {
                if !valid_name(k) {
                    return err(format!("approvals: {a}: bad parameter name {k:?}"));
                }
            }
        }
        for (role, spec) in &self.joins {
            if !self.roles.contains_key(role) {
                return err(format!("joins: unknown role {role}"));
            }
            if role == OWNER {
                return err("joins: nobody takes the owner role by themselves".into());
            }
            if spec.visibility == Visibility::Private {
                return err(format!(
                    "joins: {role}: a private space has no free entry (internal or public)"
                ));
            }
            if !self.permissions.contains_key(&spec.by) {
                return err(format!(
                    "joins: {role}: by names unknown permission {}",
                    spec.by
                ));
            }
        }
        for t in &self.openfga_types {
            let name = t.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if name.is_empty() || name == "user" || name == "node" {
                return err(format!("openfga_types: type {name:?} is not allowed"));
            }
        }
        Ok(())
    }

    /// `a` includes `b` (or is `b`).
    pub fn includes(&self, a: &str, b: &str) -> bool {
        a == b || self.includes_strictly(a, b)
    }

    fn includes_strictly(&self, a: &str, b: &str) -> bool {
        let mut seen = BTreeSet::new();
        let mut stack: Vec<&str> = self
            .roles
            .get(a)
            .map(|d| d.includes.iter().map(String::as_str).collect())
            .unwrap_or_default();
        while let Some(r) = stack.pop() {
            if r == b {
                return true;
            }
            if seen.insert(r)
                && let Some(d) = self.roles.get(r)
            {
                stack.extend(d.includes.iter().map(String::as_str));
            }
        }
        false
    }

    pub fn has_role(&self, r: &str) -> bool {
        self.roles.contains_key(r)
    }

    /// Where a role holds (`below` for an unknown role: it holds nowhere anyway).
    pub fn scope_of(&self, role: &str) -> Scope {
        self.roles.get(role).map(|d| d.scope).unwrap_or_default()
    }

    /// Whether a role given `distance` levels above a node (0: on it) holds there.
    pub fn reaches(&self, role: &str, distance: usize) -> bool {
        distance == 0 || self.scope_of(role).is_below()
    }

    /// Every role that holds `permission` (directly or by including a role that does).
    pub fn roles_with(&self, permission: &str) -> BTreeSet<String> {
        let Some(direct) = self.permissions.get(permission) else {
            return BTreeSet::new();
        };
        self.roles
            .keys()
            .filter(|r| direct.iter().any(|d| self.includes(r, d)))
            .cloned()
            .collect()
    }

    /// Whether `role` holds `permission`.
    pub fn role_has(&self, role: &str, permission: &str) -> bool {
        self.permissions
            .get(permission)
            .is_some_and(|direct| direct.iter().any(|d| self.includes(role, d)))
    }

    /// The approval rule of `action`: its exact name first, then the longest
    /// matching `prefix.*` (as the approval Gate finds it).
    pub fn approval_for(&self, action: &str) -> Option<&ApprovalSpec> {
        if let Some(s) = self.approvals.get(action) {
            return Some(s);
        }
        if let Some(s) = stroma_actions::former_names(action).find_map(|f| self.approvals.get(f)) {
            return Some(s);
        }
        self.approvals
            .iter()
            .filter_map(|(p, s)| {
                let prefix = p.strip_suffix(".*")?;
                let rest = action.strip_prefix(prefix)?;
                rest.starts_with('.').then_some((prefix.len(), s))
            })
            .max_by_key(|(n, _)| *n)
            .map(|(_, s)| s)
    }

    /// The permission asked on the target `role` of `action`, if the model says.
    pub fn permission_for(&self, action: &str, target_role: &str) -> Option<&str> {
        self.actions
            .get(action)
            .and_then(|t| t.get(target_role))
            .or_else(|| {
                stroma_actions::former_names(action)
                    .find_map(|f| self.actions.get(f).and_then(|t| t.get(target_role)))
            })
            .map(String::as_str)
    }

    /// Roles from the highest (owner) down: a role comes after every role
    /// that includes it.
    pub fn roles_by_rank(&self) -> Vec<String> {
        let mut out: Vec<String> = self.roles.keys().cloned().collect();
        out.sort_by_key(|r| {
            (
                std::cmp::Reverse(self.roles.keys().filter(|o| self.includes(r, o)).count()),
                r.clone(),
            )
        });
        out
    }

    /// The minimal roles holding `permission`, for messages (`member or owner`).
    pub fn describe_need(&self, permission: &str) -> String {
        let mut roles: Vec<String> = self.roles_with(permission).into_iter().collect();
        let rank = self.roles_by_rank();
        roles.sort_by_key(|r| std::cmp::Reverse(rank.iter().position(|x| x == r)));
        if roles.is_empty() {
            return format!("{permission} (no role holds it)");
        }
        roles.join(" or ")
    }

    /// `delegated` permissions never exceed what `delegator` holds
    /// (decision 4: a delegation is at most the rights of who delegates).
    pub fn delegation_allowed(&self, delegator_roles: &[&str], delegated: &[&str]) -> bool {
        delegated
            .iter()
            .all(|p| delegator_roles.iter().any(|r| self.role_has(r, p)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_model_holds_the_invariants() {
        let m = Model::default_model();
        assert_eq!(m.name, DEFAULT_MODEL);
        assert!(m.includes("owner", "guest"));
        assert!(!m.includes("guest", "member"));
        assert!(m.role_has("member", "contribute"));
        assert!(!m.role_has("guest", "contribute"));
        assert!(m.role_has("owner", "manage"));
        assert_eq!(m.roles_by_rank(), vec!["owner", "member", "guest"]);
        assert_eq!(m.describe_need("contribute"), "member or owner");
        assert_eq!(m.permission_for("space.move", "to"), Some("contribute"));
    }

    #[test]
    fn extends_only_adds() {
        let m = Model::from_yaml(
            "name: acme/model\nversion: 2\nextends: stroma/default\nroles:\n  reviewer: {includes: [guest]}\n  owner: {includes: [reviewer]}\npermissions:\n  review: [reviewer]\nactions:\n  github.merge: {node: review}\n",
        )
        .unwrap();
        assert!(m.includes("owner", "reviewer"));
        assert!(m.includes("owner", "member"));
        assert!(m.role_has("owner", "review"));
        assert!(!m.role_has("member", "review"));
        assert_eq!(m.permission_for("space.move", "node"), Some("manage"));
        assert_eq!(m.permission_for("github.merge", "node"), Some("review"));
    }

    #[test]
    fn invariants_are_not_modifiable() {
        // A role the owner does not include.
        let e = Model::from_yaml("name: x\nextends: stroma/default\nroles:\n  auditor: {}\n")
            .unwrap_err();
        assert!(e.message.contains("owner must include"), "{e}");
        // No owner at all.
        let e = Model::from_yaml("name: x\nroles:\n  boss: {}\npermissions:\n  view: [boss]\n")
            .unwrap_err();
        assert!(e.message.contains("owner"), "{e}");
        // A cycle.
        let e = Model::from_yaml(
            "name: x\nextends: stroma/default\nroles:\n  guest: {includes: [owner]}\n",
        )
        .unwrap_err();
        assert!(e.message.contains("includes itself"), "{e}");
        // Unknown model, unknown role, reserved name.
        assert!(Model::from_yaml("name: x\nextends: acme/other\n").is_err());
        assert!(
            Model::from_yaml("name: x\nextends: stroma/default\npermissions:\n  view: [ghost]\n")
                .is_err()
        );
        assert!(
            Model::from_yaml(
                "name: x\nextends: stroma/default\npermissions:\n  ancestor: [owner]\n"
            )
            .is_err()
        );
    }

    #[test]
    fn delegation_never_exceeds_rights() {
        let m = Model::default_model();
        assert!(m.delegation_allowed(&["member"], &["contribute", "view"]));
        assert!(!m.delegation_allowed(&["member"], &["manage"]));
        assert!(m.delegation_allowed(&["owner"], &["manage"]));
    }

    #[test]
    fn kinds_can_come_from_the_model() {
        let m = Model::from_yaml(
            "name: x\nextends: stroma/default\nkinds:\n  name: k\n  version: 1\n  kinds:\n    org: {room: space, hydrate: always, root: true, children: [\"*\"]}\n",
        )
        .unwrap();
        assert!(m.kinds.is_some());
    }

    #[test]
    fn device_actions_are_added_never_removed() {
        let d = Model::default_model();
        assert!(d.needs_device("member.vouch"));
        assert!(!d.needs_device("space.create"));
        assert!(!d.needs_device("role.grant"));
        let m = Model::from_yaml(
            "name: x\nextends: stroma/default\ndevice: [role.*, space.set_visibility]\n",
        )
        .unwrap();
        assert!(m.needs_device("member.vouch"));
        assert!(m.needs_device("role.grant") && m.needs_device("role.revoke"));
        assert!(!m.needs_device("roles.grant") && !m.needs_device("role"));
        assert!(m.needs_device("space.set_visibility"));
        assert!(
            Model::from_yaml("name: x\nextends: stroma/default\ndevice: [\"role grant\"]\n")
                .is_err()
        );
    }
}
