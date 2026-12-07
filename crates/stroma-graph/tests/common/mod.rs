// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(dead_code)]

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use serde_json::{Value, json};
use stroma_graph::actions::{ActionError, ExecCtx, Executed, SeqKeys, SpaceAction, execute};
use stroma_graph::mem::MemStore;
use stroma_graph::ports::store::GraphStore;
use stroma_graph::{Actor, KindSet, NodeKey, UserId};

/// The in-memory store never waits: poll once more until ready.
pub fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

pub fn org_kinds() -> KindSet {
    KindSet::from_yaml(include_str!("../../../../kinds/organyzm.yaml")).unwrap()
}

pub fn any_kinds() -> KindSet {
    KindSet::from_yaml("name: any\nversion: 1\nkinds:\n  n: {room: space, hydrate: on_demand, root: true, children: [\"*\"]}\n").unwrap()
}

#[derive(Debug)]
pub struct World {
    pub store: MemStore,
    pub kinds: KindSet,
    pub keys: SeqKeys,
    pub actor: Actor,
}

impl World {
    pub fn new(kinds: KindSet) -> Self {
        Self {
            store: MemStore::new(),
            kinds,
            keys: SeqKeys::default(),
            actor: Actor::person(UserId::parse("@alice:acme.example").unwrap()),
        }
    }

    pub fn run(&mut self, name: &str, input: Value) -> Result<Executed, ActionError> {
        let action = SpaceAction::parse(name, &input)
            .expect("input parses")
            .expect("built-in action");
        block_on(async {
            let mut tx = self.store.begin().await?;
            let mut ctx = ExecCtx {
                actor: &self.actor,
                call_id: Some("test"),
                now_ms: 0,
                kinds: &self.kinds,
                keys: &mut self.keys,
            };
            match execute(tx.as_mut(), &mut ctx, &action).await {
                Ok(done) => {
                    tx.commit().await?;
                    Ok(done)
                }
                Err(e) => {
                    tx.rollback().await?;
                    Err(e)
                }
            }
        })
    }

    pub fn create(&mut self, name: &str, kind: &str, parent: Option<&NodeKey>) -> NodeKey {
        let mut input = json!({"name": name, "kind": kind});
        if let Some(p) = parent {
            input["parent"] = json!(p.as_str());
        }
        self.run("space.create", input).unwrap().node.key
    }
}
