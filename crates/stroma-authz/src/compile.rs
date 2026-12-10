// SPDX-License-Identifier: AGPL-3.0-or-later
//! Compilation of a [`Model`] into an OpenFGA authorization model (schema
//! 1.1, JSON form) over **flattened ancestors** (D7, graphe.md G2): a node
//! has one `ancestor` tuple per ancestor at any depth, so a role given above
//! is one lookup away (`<role>_here from ancestor`), never a walk up the
//! parents.
//!
//! ```text
//! type user
//! type node
//!   relations
//!     define ancestor: [node]
//!     define owner_here: [user]
//!     define owner: owner_here or owner_here from ancestor
//!     define member_here: [user]
//!     define member: member_here or member_here from ancestor or owner
//!     define shared_by: [node]          # the parents of a node of a kind `from_parents`
//!     define guest: guest_here or guest from shared_by or member   # a role of `scope: here`
//!     …
//!     define insider: [user]            # roots: anyone with a role in the tree
//!     define public: [user:*]
//!     define internal_in: [node]        # the roots, when the node is internal
//!     define view: guest or public or insider from internal_in
//!     define contribute: member
//! ```

use serde_json::{Value, json};

use crate::model::Model;

/// The relation from a node of a kind `from_parents` to each of its parents.
pub const SHARED_BY: &str = "shared_by";

fn computed(rel: &str) -> Value {
    json!({ "computedUserset": { "relation": rel } })
}

fn from(tupleset: &str, rel: &str) -> Value {
    json!({ "tupleToUserset": { "tupleset": { "relation": tupleset }, "computedUserset": { "relation": rel } } })
}

fn union(children: Vec<Value>) -> Value {
    if children.len() == 1 {
        return children.into_iter().next().unwrap_or(Value::Null);
    }
    json!({ "union": { "child": children } })
}

/// The OpenFGA model: `{ schema_version, type_definitions }`.
pub fn compile(model: &Model) -> Value {
    let mut relations = serde_json::Map::new();
    let mut meta = serde_json::Map::new();
    let direct = |t: &str| json!({ "directly_related_user_types": [{ "type": t }] });
    relations.insert("ancestor".into(), json!({ "this": {} }));
    meta.insert("ancestor".into(), direct("node"));
    relations.insert(SHARED_BY.into(), json!({ "this": {} }));
    meta.insert(SHARED_BY.into(), direct("node"));
    for role in model.roles.keys() {
        let here = format!("{role}_here");
        relations.insert(here.clone(), json!({ "this": {} }));
        meta.insert(here.clone(), direct("user"));
        // `scope: here`: given on this node only, never from an ancestor.
        let mut children = vec![computed(&here)];
        if model.scope_of(role).is_below() {
            children.push(from("ancestor", &here));
        } else {
            // Held on a parent of a node of a kind `from_parents` (that parent's own, recursively).
            children.push(from(SHARED_BY, role));
        }
        // Roles that directly include this one hold it too.
        for (other, def) in &model.roles {
            if def.includes.contains(role) {
                children.push(computed(other));
            }
        }
        relations.insert(role.clone(), union(children));
    }
    relations.insert("insider".into(), json!({ "this": {} }));
    meta.insert("insider".into(), direct("user"));
    relations.insert("public".into(), json!({ "this": {} }));
    meta.insert(
        "public".into(),
        json!({ "directly_related_user_types": [{ "type": "user", "wildcard": {} }] }),
    );
    relations.insert("internal_in".into(), json!({ "this": {} }));
    meta.insert("internal_in".into(), direct("node"));
    for (p, roles) in &model.permissions {
        let mut children: Vec<Value> = roles.iter().map(|r| computed(r)).collect();
        if model.visibility.grants.contains(p) {
            children.push(computed("public"));
            children.push(from("internal_in", "insider"));
        }
        relations.insert(p.clone(), union(children));
    }
    let mut types = vec![
        json!({ "type": "user" }),
        json!({ "type": "node", "relations": relations, "metadata": { "relations": meta } }),
    ];
    types.extend(model.openfga_types.iter().cloned());
    json!({ "schema_version": "1.1", "type_definitions": types })
}

/// A short stable fingerprint of a compiled model (FNV-1a over its JSON):
/// the daemon writes a new model to OpenFGA only when this changes.
pub fn fingerprint(compiled: &Value) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in compiled.to_string().bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_model_compiles_to_flattened_ancestors() {
        let c = compile(&Model::default_model());
        let node = &c["type_definitions"][1];
        assert_eq!(node["type"], "node");
        let r = &node["relations"];
        assert_eq!(
            r["owner"],
            json!({ "union": { "child": [
                { "computedUserset": { "relation": "owner_here" } },
                { "tupleToUserset": { "tupleset": { "relation": "ancestor" }, "computedUserset": { "relation": "owner_here" } } }
            ] } })
        );
        // member: here, from an ancestor, or owner.
        assert_eq!(r["member"]["union"]["child"].as_array().unwrap().len(), 3);
        // A permission held by one role is that role, not a union of one.
        assert_eq!(
            r["contribute"],
            json!({ "computedUserset": { "relation": "member" } })
        );
        // view is opened by visibility.
        assert_eq!(r["view"]["union"]["child"].as_array().unwrap().len(), 3);
        assert_eq!(
            node["metadata"]["relations"]["public"],
            json!({ "directly_related_user_types": [{ "type": "user", "wildcard": {} }] })
        );
        assert_eq!(
            fingerprint(&c),
            fingerprint(&compile(&Model::default_model()))
        );
    }

    #[test]
    fn a_role_of_scope_here_is_not_inherited() {
        let m =
            Model::from_yaml("name: x\nextends: stroma/default\nroles:\n  member: {scope: here}\n")
                .unwrap();
        let c = compile(&m);
        let r = &c["type_definitions"][1]["relations"];
        // member: here, from a parent of a node shared by its parents (from_parents), or owner (which is
        // inherited); never from an ancestor.
        assert_eq!(
            r["member"],
            json!({ "union": { "child": [
                { "computedUserset": { "relation": "member_here" } },
                { "tupleToUserset": { "tupleset": { "relation": "shared_by" }, "computedUserset": { "relation": "member" } } },
                { "computedUserset": { "relation": "owner" } }
            ] } })
        );
        assert_eq!(
            c["type_definitions"][1]["metadata"]["relations"]["shared_by"],
            json!({ "directly_related_user_types": [{ "type": "node" }] })
        );
        assert_eq!(r["owner"]["union"]["child"].as_array().unwrap().len(), 2);
        assert_ne!(
            fingerprint(&c),
            fingerprint(&compile(&Model::default_model()))
        );
    }
}
