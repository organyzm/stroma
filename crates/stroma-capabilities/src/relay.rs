// SPDX-License-Identifier: AGPL-3.0-or-later
//! Changes of the graph relayed to the capabilities that subscribe to them
//! (`subscribe` of the manifest): each capability is a subscriber of the change
//! feed (`capability:<name>`, its own cursor); a change of a subscribed type on
//! a space where the capability is enabled (there or above) is sent as a signed
//! webhook `POST <url>/events` with `{ v, capability, seq, change }`
//! (`Stroma-Signature`, and `Stroma-Call-Id` = `change-<seq>` as idempotency
//! key). At least once: the cursor moves only once the capability answered 2xx;
//! on failure the same change is sent again at the next pass.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use stroma_graph::ports::store::{ChangeFeed, FeedStart};

use crate::registry::Registry;
use crate::resolve;
use crate::sign::{CALL_ID_HEADER, IDEMPOTENCY_HEADER, SIGNATURE_HEADER};
use crate::store::CapStore;

#[derive(Debug, Clone)]
pub struct Relay {
    registry: Arc<Registry>,
    store: Arc<dyn CapStore>,
    feed: Arc<dyn ChangeFeed>,
    client: reqwest::Client,
}

/// The feed subscriber of a capability.
pub fn subscriber(capability: &str) -> String {
    format!("capability:{capability}")
}

impl Relay {
    pub fn new(
        registry: Arc<Registry>,
        store: Arc<dyn CapStore>,
        feed: Arc<dyn ChangeFeed>,
    ) -> Self {
        Self {
            registry,
            store,
            feed,
            client: crate::http_client(),
        }
    }

    /// Whether some capability subscribes to changes.
    pub fn is_needed(&self) -> bool {
        self.registry
            .services()
            .any(|s| !s.manifest.subscribe.is_empty())
    }

    /// One pass: returns the number of webhooks delivered.
    pub async fn tick(&self) -> usize {
        let mut sent = 0;
        for s in self.registry.services() {
            if s.manifest.subscribe.is_empty() {
                continue;
            }
            let cap = &s.manifest.name;
            let sub = subscriber(cap);
            if let Err(e) = self.feed.subscribe(&sub, FeedStart::Now).await {
                tracing::warn!(capability = %cap, error = %e, "relay: cannot subscribe");
                continue;
            }
            let items = match self.feed.poll(&sub, 50).await {
                Ok(i) => i,
                Err(e) => {
                    tracing::warn!(capability = %cap, error = %e, "relay: cannot read the feed");
                    continue;
                }
            };
            for item in items {
                let kind = item.change.event.type_name();
                let wanted = s.manifest.subscribe.iter().any(|t| t == kind)
                    && match self
                        .store
                        .installs_above(item.change.event.key(), Some(cap))
                        .await
                    {
                        Ok(installs) => resolve::effective(&installs, cap)
                            .values()
                            .any(|i| i.enabled),
                        Err(e) => {
                            tracing::warn!(capability = %cap, error = %e, "relay: cannot read installations");
                            break;
                        }
                    };
                if wanted {
                    let body = json!({ "v": 1, "capability": cap, "seq": item.seq, "change": item.change });
                    let bytes = serde_json::to_vec(&body).unwrap_or_default();
                    let ts = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
                    let id = format!("change-{}", item.seq);
                    let res = self
                        .client
                        .post(format!("{}/events", s.url))
                        .timeout(Duration::from_secs(15))
                        .header("content-type", "application/json")
                        .header(SIGNATURE_HEADER, s.signer.sign(ts, &bytes))
                        .header(CALL_ID_HEADER, &id)
                        .header(IDEMPOTENCY_HEADER, &id)
                        .body(bytes)
                        .send()
                        .await;
                    match res {
                        Ok(r) if r.status().is_success() => sent += 1,
                        Ok(r) => {
                            tracing::warn!(capability = %cap, seq = item.seq, status = r.status().as_u16(), "relay: webhook refused, retried later");
                            break;
                        }
                        Err(e) => {
                            tracing::warn!(capability = %cap, seq = item.seq, error = %e, "relay: webhook failed, retried later");
                            break;
                        }
                    }
                }
                if let Err(e) = self.feed.ack(&sub, item.seq).await {
                    tracing::warn!(capability = %cap, error = %e, "relay: cannot move the cursor");
                    break;
                }
            }
        }
        sent
    }
}
