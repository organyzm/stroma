// SPDX-License-Identifier: AGPL-3.0-or-later
//! Capabilities of a kind (`capabilities:` in the kind set, oz-stroma-02b):
//! enabled on a node when it is created with that kind or takes it
//! (`space.set_kind`), as if its creator had called `capability.enable` (default
//! instance, no settings, no account: `capability.enable` or `account.set` gives
//! one). A subscriber of the change feed (`kind-capabilities`); the capability
//! Gate catches up before each decision, so a call right after the creation
//! finds the capability enabled.
//!
//! Nothing is written when the capability already holds there (enabled above)
//! or when the node has a row of its own for it (someone enabled or disabled it
//! on purpose); an unknown capability (not in the daemon's configuration) is
//! skipped with a warning. Each installation is journaled as a
//! `capability.enable` of the change's actor, output `by_kind`.

use std::sync::Arc;

use serde_json::json;
use stroma_graph::ports::kinds::KindSource;
use stroma_graph::ports::store::{CallStatus, ChangeFeed, FeedStart, JournalEntry, StoreError};
use stroma_graph::{CHANGE_FORMAT_VERSION, Change, ChangeEvent, KindName, NodeKey};

use crate::DEFAULT_INSTANCE;
use crate::mgmt::CAPABILITY_ENABLE;
use crate::registry::Registry;
use crate::resolve;
use crate::store::{CapStore, CapWrite, Install};

/// The feed subscriber of the kinds' capabilities.
pub const SUBSCRIBER: &str = "kind-capabilities";

#[derive(Debug)]
pub struct KindCapabilities {
    registry: Arc<Registry>,
    store: Arc<dyn CapStore>,
    feed: Arc<dyn ChangeFeed>,
    kinds: Arc<dyn KindSource>,
    /// One pass at a time (the Gate and the worker both catch up).
    pass: tokio::sync::Mutex<()>,
}

impl KindCapabilities {
    pub fn new(
        registry: Arc<Registry>,
        store: Arc<dyn CapStore>,
        feed: Arc<dyn ChangeFeed>,
        kinds: Arc<dyn KindSource>,
    ) -> Self {
        Self {
            registry,
            store,
            feed,
            kinds,
            pass: tokio::sync::Mutex::new(()),
        }
    }

    /// Whether some kind lists capabilities.
    pub fn is_needed(&self) -> bool {
        self.kinds
            .kind_set()
            .kinds
            .values()
            .any(|d| !d.capabilities.is_empty())
    }

    /// Reads the feed up to its end; returns the number of installations written.
    pub async fn catch_up(&self) -> Result<usize, StoreError> {
        if !self.is_needed() {
            return Ok(0);
        }
        let _one = self.pass.lock().await;
        self.feed.subscribe(SUBSCRIBER, FeedStart::Now).await?;
        let mut done = 0;
        loop {
            let items = self.feed.poll(SUBSCRIBER, 200).await?;
            let Some(last) = items.last().map(|i| i.seq) else {
                return Ok(done);
            };
            for item in &items {
                let (key, kind) = match &item.change.event {
                    ChangeEvent::NodeCreated { node } => (node.key.clone(), node.kind.clone()),
                    ChangeEvent::KindChanged { key, to, .. } => (key.clone(), to.clone()),
                    _ => continue,
                };
                done += self.enable_for(&key, &kind, &item.change, item.seq).await?;
            }
            self.feed.ack(SUBSCRIBER, last).await?;
        }
    }

    async fn enable_for(
        &self,
        key: &NodeKey,
        kind: &KindName,
        change: &Change,
        seq: i64,
    ) -> Result<usize, StoreError> {
        let set = self.kinds.kind_set();
        let Some(def) = set.get(kind) else {
            return Ok(0);
        };
        let Some(actor) = change.actor.clone() else {
            return Ok(0);
        };
        let mut done = 0;
        for cap in &def.capabilities {
            if self.registry.get(cap).is_none() {
                tracing::warn!(capability = %cap, kind = %kind, "kind capabilities: not configured, skipped");
                continue;
            }
            let installs = match self.store.installs_above(key, Some(cap)).await {
                Ok(i) => i,
                Err(StoreError::NotFound(_)) => return Ok(done),
                Err(e) => return Err(e),
            };
            let own = installs.iter().any(|i| &i.node == key);
            let holds = resolve::effective(&installs, cap)
                .values()
                .any(|i| i.enabled);
            if own || holds {
                continue;
            }
            let call_id = format!("kind-{seq}-{cap}");
            let at_ms = change.at_ms;
            let w = CapWrite {
                install: Some(Install {
                    node: key.clone(),
                    capability: cap.clone(),
                    instance: DEFAULT_INSTANCE.to_owned(),
                    enabled: true,
                    settings: json!({}),
                    by: Some(actor.user.to_string()),
                    updated_at_ms: at_ms,
                }),
                account: None,
                change: Some(Change {
                    v: CHANGE_FORMAT_VERSION,
                    at_ms,
                    call_id: Some(call_id.clone()),
                    actor: Some(actor.clone()),
                    imported: false,
                    event: ChangeEvent::CapabilityChanged {
                        key: key.clone(),
                        capability: cap.clone(),
                        instance: DEFAULT_INSTANCE.to_owned(),
                        enabled: true,
                    },
                }),
                remove_account: None,
            };
            let entry = JournalEntry {
                call_id,
                action: CAPABILITY_ENABLE.to_owned(),
                actor: actor.clone(),
                input: json!({ "node": key.as_str(), "capability": cap, "instance": DEFAULT_INSTANCE }),
                status: CallStatus::Done,
                reason: None,
                output: Some(json!({
                    "capability": cap, "instance": DEFAULT_INSTANCE, "node": key.as_str(),
                    "enabled": true, "by_kind": kind.as_str(),
                })),
                at_ms,
                parent_call: None,
            };
            match self.store.write(&w, &entry).await {
                Ok(()) => {
                    tracing::info!(node = %key, capability = %cap, kind = %kind, "kind capabilities: enabled");
                    done += 1;
                }
                // Written already (a pass interrupted after its write): the journal says so.
                Err(StoreError::Conflict(_)) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(done)
    }
}
