// SPDX-License-Identifier: AGPL-3.0-or-later
//! Archive: archiving a node archives its whole subtree (a node is
//! effectively archived when it or any ancestor is). Nothing is written in an
//! archived subtree except a restore of the archived node itself.

use super::RuleViolation;
use crate::node::Node;

/// Writes on `node` (or under it) are allowed.
pub fn check_writable(node: &Node, has_archived_ancestor: bool) -> Result<(), RuleViolation> {
    if node.archived {
        Err(RuleViolation::Archived(node.key.clone()))
    } else if has_archived_ancestor {
        Err(RuleViolation::AncestorArchived(node.key.clone()))
    } else {
        Ok(())
    }
}

/// What restoring `node` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restore {
    /// Clear the node's own flag.
    Clear,
    /// Not archived by itself and no archived ancestor: nothing to do.
    Nothing,
}

pub fn check_restore(node: &Node, has_archived_ancestor: bool) -> Result<Restore, RuleViolation> {
    if has_archived_ancestor {
        Err(RuleViolation::AncestorArchived(node.key.clone()))
    } else if node.archived {
        Ok(Restore::Clear)
    } else {
        Ok(Restore::Nothing)
    }
}
