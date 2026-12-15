// SPDX-License-Identifier: AGPL-3.0-or-later
//! Kinds: the developer's vocabulary of spaces (organisation, project,
//! task…), loaded from a YAML kind set (`kinds/*.yaml`).
//!
//! A kind says which room a node gets (`room: space | room`), when
//! (`hydrate: always | on_demand | never`), which kinds may sit under it
//! (`children`, `"*"` for any), whether it may be a root, and whether its
//! room is encrypted (`encrypted`, designed for and not tested yet).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::node::KindName;

/// The Matrix room type of a hydrated node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomType {
    /// A Matrix space (`m.space`): shows children in clients.
    Space,
    /// A plain room.
    Room,
}

/// When a node of this kind gets its room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HydratePolicy {
    /// At creation.
    Always,
    /// When someone opens it (`space.hydrate`).
    OnDemand,
    /// Never: the node only exists in the tree.
    Never,
}

/// Who Stroma invites to the room of a node of this kind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MembersPolicy {
    /// Everyone with a role that holds on the node, given there or above.
    #[default]
    Inherited,
    /// Only those with a role given on the node itself; the others who hold a
    /// role there (from above) may enter on demand (`space.join`).
    Here,
}

impl MembersPolicy {
    pub fn is_inherited(&self) -> bool {
        *self == Self::Inherited
    }
}

/// One kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KindDef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub room: RoomType,
    pub hydrate: HydratePolicy,
    /// May be a root (a node without parent).
    #[serde(default)]
    pub root: bool,
    /// Kinds allowed directly below; `"*"` allows any kind.
    #[serde(default)]
    pub children: Vec<String>,
    /// Encrypted room. Default: true for `room: room`, false for spaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encrypted: Option<bool>,
    /// Who Stroma invites to the room (`inherited` | `here`).
    #[serde(default, skip_serializing_if = "MembersPolicy::is_inherited")]
    pub members: MembersPolicy,
    /// May be archived (default true; `false`: e.g. an organisation's General).
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub archive: bool,
    /// May be moved, given or lose a parent (default true).
    #[serde(rename = "move", default = "yes", skip_serializing_if = "is_true")]
    pub movable: bool,
    /// At most one node of this kind directly under a parent.
    #[serde(default, skip_serializing_if = "is_false")]
    pub unique: bool,
    /// The permission asked on the parent to create a node of this kind (else
    /// the model's for `space.create`, `contribute` in `stroma/default`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create: Option<String>,
    /// A role of the model given on the new node to the person who creates a
    /// node of this kind, when she holds no role given there (e.g. `owner`: a
    /// member who may create a project runs it and sees it below a private
    /// parent; the roots' creators are their owners anyway).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator: Option<String>,
    /// Level needed to redact others' messages in a room Stroma created
    /// (`redact` of its power levels): 0 to 100, default 100 (nobody but
    /// Stroma); 50 lets the space's moderators do it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redact: Option<i64>,
    /// Capabilities enabled on a node of this kind when it is created or
    /// takes this kind (default instance, no account: `capability.enable` sets one).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    /// May be shared (default true). `false`: nobody is given a role, invited
    /// or let in on a node of this kind or below it, and it stays private.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub share: bool,
    /// With `share: false`: the spaces below it may be shared (default false:
    /// `share: false` holds below too). The node itself is still never shared
    /// (e.g. a person's own space, root of her private spaces that she may share).
    #[serde(default, skip_serializing_if = "is_false")]
    pub share_below: bool,
    /// The roles of `scope: here` held on a parent hold on a node of this kind
    /// too (default false): every member of each of its parents works on it,
    /// and so on down through nodes of such kinds (an action shared by the
    /// spaces it belongs to, and its sub-actions).
    #[serde(default, skip_serializing_if = "is_false")]
    pub from_parents: bool,
    /// The permission asked on a node of this kind to give it a parent or take
    /// one away (`space.add_parent`, `space.remove_parent`; default: the model's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// Roles and rights held above reach a node of this kind (default true).
    /// `false`: a **barrier**: on such a node, and so below it, no role given
    /// above it holds, nor any right drawn from them, nor the visibility of the
    /// spaces above; the node is worth only the roles given on it and below it
    /// (a person's own space under an organisation, a private space between a
    /// few people). Its roles do not make anyone a member of the roots above it;
    /// it keeps an owner like a root.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub inherit: bool,
    /// At most one node of this kind per person directly under a parent (the
    /// person: whoever holds owner given on it; default false), e.g. a
    /// person's own space in each organisation.
    #[serde(default, skip_serializing_if = "is_false")]
    pub one_per_person: bool,
}

/// Level needed to redact in a room Stroma created, unless the kind says otherwise.
pub const REDACT_DEFAULT: i64 = 100;

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl KindDef {
    pub fn encrypted(&self) -> bool {
        self.encrypted.unwrap_or(self.room == RoomType::Room)
    }

    /// A barrier (`inherit: false`): nothing held above it holds on it.
    pub fn barrier(&self) -> bool {
        !self.inherit
    }

    /// The `redact` level of the rooms of this kind.
    pub fn redact_level(&self) -> i64 {
        self.redact.unwrap_or(REDACT_DEFAULT)
    }
}

/// A named, versioned set of kinds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KindSet {
    pub name: String,
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub kinds: BTreeMap<KindName, KindDef>,
}

/// A kind set that does not load.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KindsError {
    #[error("kind set does not parse: {0}")]
    Parse(String),
    #[error("kind set is invalid: {0}")]
    Invalid(String),
}

/// Wildcard in `children`.
pub const ANY_KIND: &str = "*";

impl KindSet {
    /// Loads and validates a kind set from YAML.
    pub fn from_yaml(s: &str) -> Result<Self, KindsError> {
        let set: Self = serde_yaml_ng::from_str(s).map_err(|e| KindsError::Parse(e.to_string()))?;
        set.validate()?;
        Ok(set)
    }

    /// Loads and validates a kind set from JSON (as stored or published).
    pub fn from_json(v: serde_json::Value) -> Result<Self, KindsError> {
        let set: Self = serde_json::from_value(v).map_err(|e| KindsError::Parse(e.to_string()))?;
        set.validate()?;
        Ok(set)
    }

    pub fn validate(&self) -> Result<(), KindsError> {
        if self.name.trim().is_empty() {
            return Err(KindsError::Invalid("empty name".into()));
        }
        if self.kinds.is_empty() {
            return Err(KindsError::Invalid("no kind".into()));
        }
        if !self.kinds.values().any(|k| k.root) {
            return Err(KindsError::Invalid("no kind may be a root".into()));
        }
        for (name, def) in &self.kinds {
            if def.share_below && def.share {
                return Err(KindsError::Invalid(format!(
                    "kind {name}: share_below goes with share: false"
                )));
            }
            if def.link.as_deref().is_some_and(|l| l.trim().is_empty()) {
                return Err(KindsError::Invalid(format!("kind {name}: empty link")));
            }
            if let Some(r) = def.redact
                && !(0..=REDACT_DEFAULT).contains(&r)
            {
                return Err(KindsError::Invalid(format!(
                    "kind {name}: redact {r} is not a level from 0 to {REDACT_DEFAULT}"
                )));
            }
            for c in &def.capabilities {
                let ok = c.chars().next().is_some_and(|ch| ch.is_ascii_lowercase())
                    && c.len() <= 40
                    && c.chars()
                        .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_');
                if !ok {
                    return Err(KindsError::Invalid(format!(
                        "kind {name}: capability {c:?} is not a capability name"
                    )));
                }
            }
            for child in &def.children {
                let known = child == ANY_KIND
                    || KindName::parse(child).is_ok_and(|c| self.kinds.contains_key(&c));
                if !known {
                    return Err(KindsError::Invalid(format!(
                        "kind {name}: unknown child kind {child:?}"
                    )));
                }
            }
        }
        Ok(())
    }

    pub fn get(&self, kind: &KindName) -> Option<&KindDef> {
        self.kinds.get(kind)
    }

    pub fn allows_child(&self, parent: &KindName, child: &KindName) -> bool {
        self.get(parent).is_some_and(|d| {
            d.children
                .iter()
                .any(|c| c == ANY_KIND || c == child.as_str())
        })
    }

    pub fn allows_root(&self, kind: &KindName) -> bool {
        self.get(kind).is_some_and(|d| d.root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIMPLE: &str = include_str!("../../../kinds/simple.yaml");
    const ORGANYZM: &str = include_str!("../../../kinds/organyzm.yaml");

    fn k(s: &str) -> KindName {
        KindName::parse(s).unwrap()
    }

    #[test]
    fn shipped_kind_sets_load() {
        let simple = KindSet::from_yaml(SIMPLE).unwrap();
        assert_eq!(simple.name, "simple");
        assert!(simple.allows_root(&k("space")));
        assert!(simple.allows_child(&k("space"), &k("item")));
        assert!(!simple.allows_child(&k("item"), &k("space")));

        let org = KindSet::from_yaml(ORGANYZM).unwrap();
        assert!(org.allows_root(&k("organization")));
        assert!(org.allows_child(&k("folder"), &k("project")));
        assert!(org.allows_child(&k("project"), &k("deliverable")));
        assert!(org.allows_child(&k("deliverable"), &k("task")));
        assert!(!org.allows_child(&k("task"), &k("project")));
        assert_eq!(org.get(&k("folder")).unwrap().hydrate, HydratePolicy::Never);
        assert_eq!(
            org.get(&k("task")).unwrap().hydrate,
            HydratePolicy::OnDemand
        );
    }

    #[test]
    fn encrypted_defaults_and_explicit_values() {
        let set = KindSet::from_yaml(
            "name: t\nversion: 1\nkinds:\n  a: {room: space, hydrate: always, root: true, children: [b, c]}\n  b: {room: room, hydrate: on_demand}\n  c: {room: room, hydrate: on_demand, encrypted: false}\n",
        )
        .unwrap();
        assert!(!set.get(&k("a")).unwrap().encrypted());
        assert!(set.get(&k("b")).unwrap().encrypted());
        assert!(!set.get(&k("c")).unwrap().encrypted());
        // The shipped sets keep v0 rooms unencrypted (D13), explicitly.
        let org = KindSet::from_yaml(ORGANYZM).unwrap();
        assert!(org.kinds.values().all(|d| d.encrypted == Some(false)));
    }

    #[test]
    fn invalid_kind_sets() {
        for bad in [
            "name: t\nversion: 1\nkinds: {}\n",
            "name: t\nversion: 1\nkinds:\n  a: {room: space, hydrate: always}\n",
            "name: t\nversion: 1\nkinds:\n  a: {room: space, hydrate: always, root: true, children: [zz]}\n",
            "name: t\nversion: 1\nkinds:\n  a: {room: space, hydrate: sometimes, root: true}\n",
            "name: t\nversion: 1\nkinds:\n  a: {room: space, hydrate: always, root: true, colour: red}\n",
            "name: t\nversion: 1\nkinds:\n  a: {room: space, hydrate: always, root: true, redact: 101}\n",
            "name: t\nversion: 1\nkinds:\n  a: {room: space, hydrate: always, root: true, capabilities: [Mail]}\n",
        ] {
            assert!(KindSet::from_yaml(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn redact_capabilities_and_share() {
        let set = KindSet::from_yaml(
            "name: t\nversion: 1\nkinds:\n  a: {room: space, hydrate: always, root: true, children: [b], redact: 50, capabilities: [mail, echo]}\n  b: {room: room, hydrate: always, share: false}\n",
        )
        .unwrap();
        let a = set.get(&k("a")).unwrap();
        let b = set.get(&k("b")).unwrap();
        assert_eq!(a.redact_level(), 50);
        assert_eq!(b.redact_level(), REDACT_DEFAULT);
        assert_eq!(a.capabilities, ["mail", "echo"]);
        assert!(a.share && !b.share);
        // Defaults are not written back (kind sets published unchanged).
        let v = serde_json::to_value(&set).unwrap();
        assert!(v["kinds"]["a"].get("share").is_none());
        assert_eq!(v["kinds"]["b"]["share"], false);
        assert_eq!(KindSet::from_json(v).unwrap(), set);
    }

    #[test]
    fn from_parents_link_and_share_below() {
        let s = KindSet::from_yaml(
            "name: t\nversion: 1\nkinds:\n  me: {room: room, hydrate: always, root: true, children: [act], share: false, share_below: true}\n  act: {room: room, hydrate: on_demand, root: true, children: [act], from_parents: true, link: contribute}\n",
        )
        .unwrap();
        let me = s.get(&k("me")).unwrap();
        let act = s.get(&k("act")).unwrap();
        assert!(!me.share && me.share_below && !me.from_parents && me.link.is_none());
        assert!(act.from_parents && act.share && act.link.as_deref() == Some("contribute"));
        let v = serde_json::to_value(&s).unwrap();
        assert!(v["kinds"]["act"].get("share_below").is_none());
        assert_eq!(v["kinds"]["act"]["from_parents"], true);
        assert_eq!(KindSet::from_json(v).unwrap(), s);
        assert!(
            KindSet::from_yaml("name: t\nversion: 1\nkinds:\n  a: {room: room, hydrate: always, root: true, share_below: true}\n")
                .is_err()
        );
    }

    #[test]
    fn inherit_and_one_per_person() {
        let s = KindSet::from_yaml(
            "name: t\nversion: 1\nkinds:\n  org: {room: space, hydrate: always, root: true, children: [me]}\n  me: {room: space, hydrate: always, children: [], inherit: false, one_per_person: true, share: false, share_below: true}\n",
        )
        .unwrap();
        let org = s.get(&k("org")).unwrap();
        let me = s.get(&k("me")).unwrap();
        assert!(org.inherit && !org.barrier() && !org.one_per_person);
        assert!(!me.inherit && me.barrier() && me.one_per_person && !me.root);
        let v = serde_json::to_value(&s).unwrap();
        assert!(v["kinds"]["org"].get("inherit").is_none());
        assert_eq!(v["kinds"]["me"]["inherit"], false);
        assert_eq!(v["kinds"]["me"]["one_per_person"], true);
        assert_eq!(KindSet::from_json(v).unwrap(), s);
    }

    #[test]
    fn wildcard_children_and_json_round_trip() {
        let set = KindSet::from_yaml("name: t\nversion: 2\nkinds:\n  n: {room: space, hydrate: never, root: true, children: [\"*\"]}\n").unwrap();
        assert!(set.allows_child(&k("n"), &k("n")));
        let back = KindSet::from_json(serde_json::to_value(&set).unwrap()).unwrap();
        assert_eq!(back, set);
    }
}
