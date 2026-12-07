// SPDX-License-Identifier: AGPL-3.0-or-later
//! No cycle: a node never goes under itself or one of its descendants.
//! One read of the ancestors table: the child must not be the parent or one
//! of the parent's ancestors.

use std::collections::BTreeSet;

use super::RuleViolation;
use crate::ids::NodeKey;

/// Checks that the edge `parent -> child` creates no cycle, given the
/// ancestors of `parent`.
pub fn check_link(
    parent: &NodeKey,
    child: &NodeKey,
    parent_ancestors: &BTreeSet<NodeKey>,
) -> Result<(), RuleViolation> {
    if parent == child || parent_ancestors.contains(child) {
        Err(RuleViolation::Cycle {
            parent: parent.clone(),
            child: child.clone(),
        })
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_and_descendant_are_refused() {
        let (a, b, c) = (
            NodeKey::from_entropy(1),
            NodeKey::from_entropy(2),
            NodeKey::from_entropy(3),
        );
        assert!(check_link(&a, &a, &BTreeSet::new()).is_err());
        // b is under a: a cannot go under b.
        assert_eq!(
            check_link(&b, &a, &[a.clone()].into()).unwrap_err().code(),
            "cycle"
        );
        assert!(check_link(&b, &c, &[a.clone()].into()).is_ok());
    }
}
