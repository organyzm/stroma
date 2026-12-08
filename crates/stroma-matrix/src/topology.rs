// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where a node's room sits among the rooms of the tree.
//!
//! A node that has no room is invisible in Matrix: the room of a node is
//! attached under the **nearest ancestor that has a space** on each of its
//! paths (several parents can give several spaces); rooms of nodes below a
//! roomless node are attached higher up.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use stroma_graph::ports::store::{GraphTx, StoreError};
use stroma_graph::{KindSet, Node, NodeKey, RoomType};

/// The node has a room and its kind is a space.
pub fn is_space(kinds: &KindSet, node: &Node) -> bool {
    kinds
        .get(&node.kind)
        .is_some_and(|d| d.room == RoomType::Space)
}

fn counts(kinds: &KindSet, node: &Node, spaces_only: bool) -> bool {
    node.hydration.room_id().is_some() && (!spaces_only || is_space(kinds, node))
}

/// The nearest ancestors that have a room (a space when `spaces_only`), one
/// per path, in the order of the node's parents (the carrier's first).
pub async fn nearest_rooms(
    tx: &mut dyn GraphTx,
    kinds: &KindSet,
    key: &NodeKey,
    spaces_only: bool,
) -> Result<Vec<Node>, StoreError> {
    let Some(node) = tx.node(key).await? else {
        return Ok(Vec::new());
    };
    let mut out: Vec<Node> = Vec::new();
    let mut seen: BTreeSet<NodeKey> = BTreeSet::new();
    // Parent by parent, so that the carrier's path comes first.
    for parent in &node.parents {
        let mut queue: VecDeque<NodeKey> = VecDeque::from([parent.clone()]);
        while let Some(k) = queue.pop_front() {
            if !seen.insert(k.clone()) {
                continue;
            }
            let Some(a) = tx.node(&k).await? else {
                continue;
            };
            if counts(kinds, &a, spaces_only) {
                if !out.iter().any(|o| o.key == a.key) {
                    out.push(a);
                }
            } else {
                queue.extend(a.parents.iter().cloned());
            }
        }
    }
    Ok(out)
}

/// The nodes with a room whose nearest space, on the way up, is `key` or
/// above it: `key` itself (when `include_self` and it has a room) and the
/// rooms below it not hidden by a space in between. These are the rooms whose
/// links change when `key` moves, or that hang directly under `key`'s space.
pub async fn top_hydrated(
    tx: &mut dyn GraphTx,
    kinds: &KindSet,
    key: &NodeKey,
    include_self: bool,
) -> Result<Vec<Node>, StoreError> {
    let Some(top) = tx.node(key).await? else {
        return Ok(Vec::new());
    };
    let below = tx.nodes_below(key).await?;
    let mut children: BTreeMap<NodeKey, Vec<Node>> = BTreeMap::new();
    for n in &below {
        for p in &n.parents {
            children.entry(p.clone()).or_default().push(n.clone());
        }
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut stack: Vec<Node> = Vec::new();
    if include_self {
        stack.push(top);
    } else {
        stack.extend(children.get(key).cloned().unwrap_or_default());
    }
    while let Some(n) = stack.pop() {
        if !seen.insert(n.key.clone()) {
            continue;
        }
        if n.hydration.room_id().is_some() {
            out.push(n.clone());
            if is_space(kinds, &n) {
                continue;
            }
        }
        stack.extend(children.get(&n.key).cloned().unwrap_or_default());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use stroma_graph::mem::MemStore;
    use stroma_graph::ports::store::GraphStore;
    use stroma_graph::{Hydration, KindName, RoomId, RoomOrigin, Slug};

    const KINDS: &str = "
name: t
version: 1
kinds:
  org: { room: space, hydrate: always, root: true, children: ['*'] }
  folder: { room: space, hydrate: never, children: ['*'] }
  task: { room: room, hydrate: on_demand, children: ['*'] }
";

    fn node(k: u64, kind: &str, room: Option<&str>) -> Node {
        Node {
            key: NodeKey::from_entropy(k),
            slug: Slug::parse("n").unwrap(),
            name: format!("n{k}"),
            kind: KindName::parse(kind).unwrap(),
            parents: vec![],
            archived: false,
            hydration: room.map_or(Hydration::Dormant, |r| Hydration::Ready {
                room_id: RoomId::parse(r).unwrap(),
                origin: RoomOrigin::Created,
            }),
            version: 1,
            description: None,
        }
    }

    #[tokio::test]
    async fn rooms_hang_under_the_nearest_space() {
        let kinds = KindSet::from_yaml(KINDS).unwrap();
        let store = MemStore::new();
        let mut tx = store.begin().await.unwrap();
        // org(!a) > folder > task(!t) > task(!u) ; org(!b) > task(!u) too
        let org = node(1, "org", Some("!a"));
        let folder = node(2, "folder", None);
        let t = node(3, "task", Some("!t"));
        let u = node(4, "task", Some("!u"));
        let org2 = node(5, "org", Some("!b"));
        for n in [&org, &folder, &t, &u, &org2] {
            tx.insert_node(n).await.unwrap();
        }
        tx.add_edge(&org.key, &folder.key).await.unwrap();
        tx.add_edge(&folder.key, &t.key).await.unwrap();
        tx.add_edge(&t.key, &u.key).await.unwrap();
        tx.add_edge(&org2.key, &u.key).await.unwrap();
        let near = nearest_rooms(tx.as_mut(), &kinds, &u.key, true)
            .await
            .unwrap();
        let keys: Vec<_> = near.iter().map(|n| n.key.clone()).collect();
        assert_eq!(
            keys,
            vec![org.key.clone(), org2.key.clone()],
            "task rooms are not spaces"
        );
        let near_any = nearest_rooms(tx.as_mut(), &kinds, &u.key, false)
            .await
            .unwrap();
        assert_eq!(near_any[0].key, t.key);
        let top = top_hydrated(tx.as_mut(), &kinds, &folder.key, true)
            .await
            .unwrap();
        let mut keys: Vec<_> = top.iter().map(|n| n.key.clone()).collect();
        keys.sort();
        let mut want = vec![t.key.clone(), u.key.clone()];
        want.sort();
        assert_eq!(
            keys, want,
            "rooms below a roomless folder and below a task room"
        );
        let top = top_hydrated(tx.as_mut(), &kinds, &org.key, true)
            .await
            .unwrap();
        assert_eq!(top.len(), 1, "a space hides what is below it");
        let below = top_hydrated(tx.as_mut(), &kinds, &org.key, false)
            .await
            .unwrap();
        assert_eq!(below.len(), 2);
    }
}
