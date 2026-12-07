// SPDX-License-Identifier: AGPL-3.0-or-later
//! The ancestors table (closure of the parent relation), with path counts.
//!
//! For every node and each of its ancestors, the table keeps the number of
//! distinct paths from the node up to that ancestor. Adding the edge
//! `parent -> child` adds `P(d, child) * P(parent, a)` paths for every
//! descendant-or-self `d` of the child and ancestor-or-self `a` of the
//! parent (with `P(x, x) = 1`); removing it subtracts the same amount, and an
//! ancestor reached by no path any more disappears. Nothing is recomputed:
//! only the difference is written. stroma-store runs the same arithmetic in
//! SQL; [`Closure`] is the in-memory version and [`Closure::recompute`] the
//! independent reference used by the property tests.

use std::collections::{BTreeMap, BTreeSet};

use crate::ids::NodeKey;

/// In-memory ancestors table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Closure {
    /// node -> ancestor -> paths
    up: BTreeMap<NodeKey, BTreeMap<NodeKey, u64>>,
    /// ancestor -> node -> paths
    down: BTreeMap<NodeKey, BTreeMap<NodeKey, u64>>,
}

impl Closure {
    pub fn new() -> Self {
        Self::default()
    }

    /// Ancestors of `node`, at any depth, through any parent.
    pub fn ancestors(&self, node: &NodeKey) -> BTreeSet<NodeKey> {
        self.up
            .get(node)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Descendants of `node`, at any depth.
    pub fn descendants(&self, node: &NodeKey) -> BTreeSet<NodeKey> {
        self.down
            .get(node)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub fn is_ancestor(&self, ancestor: &NodeKey, node: &NodeKey) -> bool {
        self.up.get(node).is_some_and(|m| m.contains_key(ancestor))
    }

    /// Number of distinct paths from `node` up to `ancestor` (0 if none).
    pub fn paths(&self, node: &NodeKey, ancestor: &NodeKey) -> u64 {
        self.up
            .get(node)
            .and_then(|m| m.get(ancestor))
            .copied()
            .unwrap_or(0)
    }

    /// Number of (node, ancestor) pairs.
    pub fn len(&self) -> usize {
        self.up.values().map(BTreeMap::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.up.is_empty()
    }

    /// All (node, ancestor, paths) rows, ordered.
    pub fn rows(&self) -> Vec<(NodeKey, NodeKey, u64)> {
        self.up
            .iter()
            .flat_map(|(n, m)| m.iter().map(move |(a, p)| (n.clone(), a.clone(), *p)))
            .collect()
    }

    /// Records the edge `parent -> child`. The caller checked it creates no cycle.
    pub fn link(&mut self, parent: &NodeKey, child: &NodeKey) {
        self.apply(parent, child, true);
    }

    /// Forgets the edge `parent -> child`.
    pub fn unlink(&mut self, parent: &NodeKey, child: &NodeKey) {
        self.apply(parent, child, false);
    }

    fn apply(&mut self, parent: &NodeKey, child: &NodeKey, add: bool) {
        let mut below: Vec<(NodeKey, u64)> = vec![(child.clone(), 1)];
        below.extend(
            self.down
                .get(child)
                .into_iter()
                .flatten()
                .map(|(k, p)| (k.clone(), *p)),
        );
        let mut above: Vec<(NodeKey, u64)> = vec![(parent.clone(), 1)];
        above.extend(
            self.up
                .get(parent)
                .into_iter()
                .flatten()
                .map(|(k, p)| (k.clone(), *p)),
        );
        for (d, pd) in &below {
            for (a, pa) in &above {
                self.bump(d, a, pd.saturating_mul(*pa), add);
            }
        }
    }

    fn bump(&mut self, node: &NodeKey, ancestor: &NodeKey, n: u64, add: bool) {
        bump_map(&mut self.up, node, ancestor, n, add);
        bump_map(&mut self.down, ancestor, node, n, add);
    }

    /// Recomputes the table from the parent lists, by counting paths
    /// recursively. Independent of [`Closure::link`]; assumes no cycle.
    pub fn recompute(parents: &BTreeMap<NodeKey, Vec<NodeKey>>) -> Self {
        fn up_of(
            n: &NodeKey,
            parents: &BTreeMap<NodeKey, Vec<NodeKey>>,
            memo: &mut BTreeMap<NodeKey, BTreeMap<NodeKey, u64>>,
        ) -> BTreeMap<NodeKey, u64> {
            if let Some(m) = memo.get(n) {
                return m.clone();
            }
            let mut acc: BTreeMap<NodeKey, u64> = BTreeMap::new();
            for p in parents.get(n).into_iter().flatten() {
                *acc.entry(p.clone()).or_insert(0) += 1;
                for (a, k) in up_of(p, parents, memo) {
                    *acc.entry(a).or_insert(0) += k;
                }
            }
            memo.insert(n.clone(), acc.clone());
            acc
        }
        let mut memo = BTreeMap::new();
        let mut out = Self::new();
        for n in parents.keys() {
            for (a, k) in up_of(n, parents, &mut memo) {
                out.up.entry(n.clone()).or_default().insert(a.clone(), k);
                out.down.entry(a).or_default().insert(n.clone(), k);
            }
        }
        out
    }
}

fn bump_map(
    map: &mut BTreeMap<NodeKey, BTreeMap<NodeKey, u64>>,
    outer: &NodeKey,
    inner: &NodeKey,
    n: u64,
    add: bool,
) {
    let row = map.entry(outer.clone()).or_default();
    let cur = row.entry(inner.clone()).or_insert(0);
    *cur = if add {
        cur.saturating_add(n)
    } else {
        cur.saturating_sub(n)
    };
    if *cur == 0 {
        row.remove(inner);
        if row.is_empty() {
            map.remove(outer);
        }
    }
}

/// True when the parent lists contain a cycle.
pub fn has_cycle(parents: &BTreeMap<NodeKey, Vec<NodeKey>>) -> bool {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Visiting,
        Done,
    }
    fn visit(
        n: &NodeKey,
        parents: &BTreeMap<NodeKey, Vec<NodeKey>>,
        marks: &mut BTreeMap<NodeKey, Mark>,
    ) -> bool {
        match marks.get(n) {
            Some(Mark::Visiting) => return true,
            Some(Mark::Done) => return false,
            None => {}
        }
        marks.insert(n.clone(), Mark::Visiting);
        for p in parents.get(n).into_iter().flatten() {
            if visit(p, parents, marks) {
                return true;
            }
        }
        marks.insert(n.clone(), Mark::Done);
        false
    }
    let mut marks = BTreeMap::new();
    parents.keys().any(|n| visit(n, parents, &mut marks))
}

/// Ancestors gained and lost between two ancestor sets.
pub fn delta(
    before: &BTreeSet<NodeKey>,
    after: &BTreeSet<NodeKey>,
) -> (Vec<NodeKey>, Vec<NodeKey>) {
    (
        after.difference(before).cloned().collect(),
        before.difference(after).cloned().collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(i: u64) -> NodeKey {
        NodeKey::from_entropy(i)
    }

    #[test]
    fn diamond_counts_paths_and_survives_one_unlink() {
        // r <- a, r <- b, a <- c, b <- c, c <- d
        let (r, a, b, c, d) = (k(1), k(2), k(3), k(4), k(5));
        let mut cl = Closure::new();
        cl.link(&r, &a);
        cl.link(&r, &b);
        cl.link(&a, &c);
        cl.link(&b, &c);
        cl.link(&c, &d);
        assert_eq!(cl.paths(&d, &r), 2);
        assert_eq!(cl.paths(&d, &c), 1);
        cl.unlink(&a, &c);
        assert_eq!(cl.paths(&d, &r), 1);
        assert!(!cl.is_ancestor(&a, &d));
        assert!(cl.is_ancestor(&b, &d));
        let mut parents = BTreeMap::new();
        parents.insert(r.clone(), vec![]);
        parents.insert(a.clone(), vec![r.clone()]);
        parents.insert(b.clone(), vec![r.clone()]);
        parents.insert(c.clone(), vec![b.clone()]);
        parents.insert(d.clone(), vec![c.clone()]);
        assert_eq!(Closure::recompute(&parents), cl);
        assert!(!has_cycle(&parents));
        parents.insert(r.clone(), vec![d.clone()]);
        assert!(has_cycle(&parents));
    }

    #[test]
    fn delta_of_sets() {
        let before: BTreeSet<_> = [k(1), k(2)].into();
        let after: BTreeSet<_> = [k(2), k(3)].into();
        assert_eq!(delta(&before, &after), (vec![k(3)], vec![k(1)]));
    }
}
