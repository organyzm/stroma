// SPDX-License-Identifier: AGPL-3.0-or-later
//! Kinds allowed under their parents, at the top level, and on a change of kind.

use super::RuleViolation;
use crate::kinds::{HydratePolicy, KindDef, KindSet};
use crate::node::KindName;

pub fn kind_def<'a>(kinds: &'a KindSet, kind: &KindName) -> Result<&'a KindDef, RuleViolation> {
    kinds
        .get(kind)
        .ok_or_else(|| RuleViolation::UnknownKind(kind.clone()))
}

/// A node of kind `child` placed under parents of the given kinds (none: at
/// the top level).
pub fn check_placement(
    kinds: &KindSet,
    child: &KindName,
    parent_kinds: &[&KindName],
) -> Result<(), RuleViolation> {
    kind_def(kinds, child)?;
    if parent_kinds.is_empty() {
        return if kinds.allows_root(child) {
            Ok(())
        } else {
            Err(RuleViolation::NotRootKind(child.clone()))
        };
    }
    for parent in parent_kinds {
        if !kinds.allows_child(parent, child) {
            return Err(RuleViolation::KindNotAllowed {
                parent: (*parent).clone(),
                child: child.clone(),
            });
        }
    }
    Ok(())
}

/// A node changes to kind `new`: every parent must allow it, and it must
/// allow every existing child.
pub fn check_kind_change(
    kinds: &KindSet,
    new: &KindName,
    parent_kinds: &[&KindName],
    child_kinds: &[&KindName],
) -> Result<(), RuleViolation> {
    check_placement(kinds, new, parent_kinds)?;
    for child in child_kinds {
        if !kinds.allows_child(new, child) {
            return Err(RuleViolation::KindNotAllowed {
                parent: new.clone(),
                child: (*child).clone(),
            });
        }
    }
    Ok(())
}

/// A node of this kind may get a room.
pub fn check_hydratable<'a>(
    kinds: &'a KindSet,
    kind: &KindName,
) -> Result<&'a KindDef, RuleViolation> {
    let def = kind_def(kinds, kind)?;
    if def.hydrate == HydratePolicy::Never {
        Err(RuleViolation::NotHydratable(kind.clone()))
    } else {
        Ok(def)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(s: &str) -> KindName {
        KindName::parse(s).unwrap()
    }

    fn org() -> KindSet {
        KindSet::from_yaml(include_str!("../../../../kinds/organyzm.yaml")).unwrap()
    }

    #[test]
    fn placement() {
        let set = org();
        assert!(check_placement(&set, &k("organization"), &[]).is_ok());
        assert_eq!(
            check_placement(&set, &k("task"), &[]).unwrap_err().code(),
            "not_root_kind"
        );
        assert!(check_placement(&set, &k("task"), &[&k("project"), &k("deliverable")]).is_ok());
        assert_eq!(
            check_placement(&set, &k("project"), &[&k("task")])
                .unwrap_err()
                .code(),
            "kind_not_allowed"
        );
        assert_eq!(
            check_placement(&set, &k("nope"), &[]).unwrap_err().code(),
            "unknown_kind"
        );
    }

    #[test]
    fn kind_change_checks_parents_and_children() {
        let set = org();
        // A task under a project, with a sub-task, becomes a deliverable: allowed.
        assert!(
            check_kind_change(&set, &k("deliverable"), &[&k("project")], &[&k("task")]).is_ok()
        );
        // A project with a deliverable below cannot become a task.
        assert!(
            check_kind_change(&set, &k("task"), &[&k("project")], &[&k("deliverable")]).is_err()
        );
        // A deliverable under a project cannot become an organization (parent refuses it).
        assert!(check_kind_change(&set, &k("organization"), &[&k("project")], &[]).is_err());
    }

    #[test]
    fn hydratable() {
        let set = org();
        assert!(check_hydratable(&set, &k("task")).is_ok());
        assert_eq!(
            check_hydratable(&set, &k("folder")).unwrap_err().code(),
            "not_hydratable"
        );
    }
}
