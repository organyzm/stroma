// SPDX-License-Identifier: AGPL-3.0-or-later
//! Names for messages (stroma-18): a space by its name in the graph, a person
//! by their display name on their own homeserver (asked once, kept ten minutes).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use stroma_actions::Names;
use stroma_graph::ports::store::GraphStore;
use stroma_graph::{NodeRef, UserId};

use crate::transport::client::MatrixApi;

const KEEP: Duration = Duration::from_secs(600);
const MAX_KEPT: usize = 2000;

#[derive(Debug)]
pub struct MatrixNames {
    store: Arc<dyn GraphStore>,
    matrix: Arc<dyn MatrixApi>,
    people: Mutex<HashMap<String, (Option<String>, Instant)>>,
}

impl MatrixNames {
    pub fn new(store: Arc<dyn GraphStore>, matrix: Arc<dyn MatrixApi>) -> Self {
        Self {
            store,
            matrix,
            people: Mutex::new(HashMap::new()),
        }
    }
}

#[async_trait]
impl Names for MatrixNames {
    async fn space(&self, reference: &str) -> Option<String> {
        let r = NodeRef::parse(reference).ok()?;
        let mut tx = self.store.begin().await.ok()?;
        let node = match tx.resolve(&r).await.ok().flatten() {
            Some(res) => tx.node(&res.key).await.ok().flatten(),
            None => None,
        };
        let _ = tx.rollback().await;
        node.map(|n| n.name)
    }

    async fn person(&self, user: &UserId) -> Option<String> {
        if let Some((name, at)) = self.people.lock().unwrap().get(user.as_str())
            && at.elapsed() < KEEP
        {
            return name.clone();
        }
        let name = match self.matrix.display_name(user).await {
            Ok(n) => n.filter(|n| !n.trim().is_empty()),
            Err(e) => {
                tracing::debug!(user = %user, error = %e, "no display name");
                None
            }
        };
        let mut people = self.people.lock().unwrap();
        if people.len() >= MAX_KEPT {
            people.clear();
        }
        people.insert(user.to_string(), (name.clone(), Instant::now()));
        name
    }
}
