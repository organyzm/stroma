// SPDX-License-Identifier: AGPL-3.0-or-later
//! Measure: 10 000 nodes, depth 20, 4.5 % of nodes with a second parent.
//! Run by the CI (`--ignored --nocapture`); prints `MEASURE` lines.
//! Criterion: ancestry checked in under 10 ms (p95) in the database.

mod common;

use std::time::{Duration, Instant};

use common::{Keys, alice, any_kinds, assert_ancestors_consistent, fresh_store};
use serde_json::json;
use stroma_graph::actions::{ExecCtx, SpaceAction, execute};
use stroma_graph::ports::store::GraphTx;
use stroma_graph::{ChangeEvent, Hydration, KindName, Node, NodeKey, Slug};

const LAYERS: usize = 20;
const WIDTH: usize = 500;

fn node(key: &NodeKey, name: &str) -> Node {
    Node {
        key: key.clone(),
        slug: Slug::from_name(name),
        name: name.to_owned(),
        kind: KindName::parse("n").unwrap(),
        parents: vec![],
        archived: false,
        hydration: Hydration::Dormant,
        version: 1,
        description: None,
    }
}

fn stats(mut v: Vec<Duration>) -> (f64, f64, f64) {
    v.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let p = |q: f64| ms(v[((v.len() as f64 - 1.0) * q).round() as usize]);
    (p(0.5), p(0.95), ms(*v.last().unwrap()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "measure: run by the CI with --ignored --nocapture"]
async fn measure_10k_nodes_depth_20() {
    let Some(store) = fresh_store().await else {
        return;
    };
    let mut seq = 0u64;
    let mut next_key = || {
        seq += 1;
        NodeKey::from_entropy(seq)
    };

    // Build: a root, 20 layers of 500; each node under a node of the layer
    // above; 1 in 22 also under that node's neighbour (about 4.5 %).
    let t0 = Instant::now();
    let root = next_key();
    let mut layers: Vec<Vec<NodeKey>> = vec![vec![root.clone()]];
    {
        let mut tx = store.begin_pg().await.unwrap();
        tx.insert_node(&node(&root, "root")).await.unwrap();
        tx.commit_pg().await.unwrap();
    }
    let mut second_parents = 0;
    for l in 1..=LAYERS {
        let mut tx = store.begin_pg().await.unwrap();
        let above = layers[l - 1].clone();
        let mut layer = Vec::with_capacity(WIDTH);
        for i in 0..WIDTH {
            let k = next_key();
            tx.insert_node(&node(&k, &format!("n{l}-{i}")))
                .await
                .unwrap();
            let p = (i * 7 + l) % above.len();
            tx.add_edge(&above[p], &k).await.unwrap();
            if above.len() > 1 && i % 22 == 0 {
                tx.add_edge(&above[(p + 1) % above.len()], &k)
                    .await
                    .unwrap();
                second_parents += 1;
            }
            layer.push(k);
        }
        tx.commit_pg().await.unwrap();
        layers.push(layer);
    }
    let build = t0.elapsed();
    let pairs: i64 = sqlx::query_scalar("SELECT count(*) FROM ancestors")
        .fetch_one(store.pool())
        .await
        .unwrap();
    let max_anc: i64 = sqlx::query_scalar(
        "SELECT max(c) FROM (SELECT count(*) AS c FROM ancestors GROUP BY node) s",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    println!(
        "MEASURE build: {} nodes, {second_parents} second parents, {pairs} ancestor pairs (max {max_anc} per node), {:.1} s",
        1 + LAYERS * WIDTH,
        build.as_secs_f64()
    );

    // Ancestry at depth 20: yes (root) and no (a node of another branch).
    let deepest = layers[LAYERS][123].clone();
    let stranger = layers[LAYERS][124].clone();
    let mut tx = store.begin_pg().await.unwrap();
    for _ in 0..20 {
        tx.is_ancestor(&root, &deepest).await.unwrap();
    }
    let (mut yes, mut no, mut list) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..300 {
        let t = Instant::now();
        assert!(tx.is_ancestor(&root, &deepest).await.unwrap());
        yes.push(t.elapsed());
        let t = Instant::now();
        assert!(!tx.is_ancestor(&stranger, &deepest).await.unwrap());
        no.push(t.elapsed());
        let t = Instant::now();
        let a = tx.ancestors(&deepest).await.unwrap();
        list.push(t.elapsed());
        assert!(a.len() >= LAYERS);
    }
    let (y50, y95, ymax) = stats(yes);
    let (n50, n95, nmax) = stats(no);
    let (l50, l95, lmax) = stats(list);
    println!(
        "MEASURE is_ancestor depth 20 (yes): median {y50:.3} ms, p95 {y95:.3} ms, max {ymax:.3} ms"
    );
    println!(
        "MEASURE is_ancestor depth 20 (no): median {n50:.3} ms, p95 {n95:.3} ms, max {nmax:.3} ms"
    );
    println!("MEASURE ancestors(depth 20): median {l50:.3} ms, p95 {l95:.3} ms, max {lmax:.3} ms");
    tx.rollback_pg().await.unwrap();
    assert!(
        y95 < 10.0 && n95 < 10.0,
        "ancestry p95 must stay under 10 ms"
    );

    // A branch of 1 000 nodes (1 + 9 + 90 + 900) under the root, moved under
    // a node at depth 10 by the space.move action, in one transaction.
    let branch = next_key();
    {
        let mut tx = store.begin_pg().await.unwrap();
        tx.insert_node(&node(&branch, "branch")).await.unwrap();
        tx.add_edge(&root, &branch).await.unwrap();
        let mut frontier = vec![branch.clone()];
        for fan in [9usize, 10, 10] {
            let mut nextf = Vec::new();
            for parent in &frontier {
                for j in 0..fan {
                    let k = next_key();
                    tx.insert_node(&node(&k, &format!("b{j}"))).await.unwrap();
                    tx.add_edge(parent, &k).await.unwrap();
                    nextf.push(k);
                }
            }
            frontier = nextf;
        }
        tx.commit_pg().await.unwrap();
    }
    let target = layers[10][42].clone();
    let kinds = any_kinds();
    let actor = alice();
    let mut keys = Keys(10_000_000);
    let action = SpaceAction::parse(
        "space.move",
        &json!({"node": branch.as_str(), "to": target.as_str()}),
    )
    .unwrap()
    .unwrap();
    let t = Instant::now();
    let mut tx = store.begin_pg().await.unwrap();
    let mut ctx = ExecCtx {
        actor: &actor,
        call_id: Some("measure"),
        now_ms: 0,
        kinds: &kinds,
        keys: &mut keys,
    };
    let done = execute(&mut tx, &mut ctx, &action).await.unwrap();
    tx.commit_pg().await.unwrap();
    let moved = t.elapsed();
    match &done.changes[..] {
        [
            ChangeEvent::NodeMoved {
                subtree, gained, ..
            },
        ] => {
            assert_eq!(*subtree, 999);
            println!(
                "MEASURE move a branch of 1000 nodes under depth 10: {:.1} ms (one transaction, {} ancestors gained)",
                moved.as_secs_f64() * 1000.0,
                gained.len()
            );
        }
        other => panic!("{other:?}"),
    }

    // A cycle is refused at depth 20.
    let back = SpaceAction::parse(
        "space.move",
        &json!({"node": root.as_str(), "to": deepest.as_str()}),
    )
    .unwrap()
    .unwrap();
    let mut tx = store.begin_pg().await.unwrap();
    let mut ctx = ExecCtx {
        actor: &actor,
        call_id: Some("measure"),
        now_ms: 0,
        kinds: &kinds,
        keys: &mut keys,
    };
    let t = Instant::now();
    let refused = execute(&mut tx, &mut ctx, &back).await.unwrap_err();
    println!(
        "MEASURE cycle refused at depth 20: {:.2} ms ({refused})",
        t.elapsed().as_secs_f64() * 1000.0
    );
    tx.rollback_pg().await.unwrap();

    let t = Instant::now();
    assert_ancestors_consistent(&store).await;
    println!(
        "MEASURE full ancestors table equals its recomputation ({:.1} s to check)",
        t.elapsed().as_secs_f64()
    );
}
