// SPDX-License-Identifier: AGPL-3.0-or-later
//! Presence in the outside service: a read receipt for each message the connector took in, and
//! "writing…" while the node's agent answers it. Each where the adapter's sheet says the service has it
//! (`typing`, `read_receipts`) and the configuration wants it (`[channels] typing`, `read_receipts`).
//!
//! "Writing…" is kept per room: it starts when a message that calls the agent is written into the
//! room, is renewed while the agent works, and stops when the agent's answer goes back outside (or
//! after `[channels] typing_max_secs`, whatever happens: an agent that never answers never leaves it on).

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::adapter::AdapterError;
use crate::{Account, Channels};

/// How often "writing…" is said again (services let it fade after about ten seconds).
pub const RENEW: Duration = Duration::from_secs(8);

/// "Writing…" shown in a place (or a private conversation) for the answer that will come from a room.
#[derive(Debug, Clone)]
pub struct Typing {
    /// The account of the channel.
    pub channel: String,
    /// The place; `None`: the private conversation with `user`.
    pub place: Option<String>,
    /// The person whose message is answered.
    pub user: String,
    /// Since when (a new call while it runs starts it again).
    pub since: Instant,
    /// The task that keeps it alive.
    pub task: u64,
}

fn quiet(e: &AdapterError) -> bool {
    matches!(e, AdapterError::Unsupported(_))
}

/// Tells the author her message (`id`) was read, once the connector took it in.
pub async fn read(ch: &Channels, acc: &Account, place: Option<&str>, author: &str, id: &str) {
    if !ch.cfg.read_receipts || !acc.adapter.caps().read_receipts {
        return;
    }
    if let Err(e) = acc.adapter.read(place, author, id).await
        && !quiet(&e)
    {
        tracing::info!(channel = %acc.id, error = %e, "a read receipt could not be sent");
    }
}

/// Starts "writing…" for the agent's answer coming from `room` (or keeps it on a while longer).
pub fn start(ch: &Arc<Channels>, acc: &Account, room: &str, place: Option<&str>, user: &str) {
    if !ch.cfg.typing || !acc.adapter.caps().typing {
        return;
    }
    let task = {
        let mut m = ch.typing.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = m.get_mut(room) {
            // Already on: the same task keeps it, for the newest message.
            t.since = Instant::now();
            t.place = place.map(str::to_owned);
            user.clone_into(&mut t.user);
            acc.id.clone_into(&mut t.channel);
            return;
        }
        let task = ch.typing_tasks.fetch_add(1, Ordering::Relaxed) + 1;
        m.insert(
            room.to_owned(),
            Typing {
                channel: acc.id.clone(),
                place: place.map(str::to_owned),
                user: user.to_owned(),
                since: Instant::now(),
                task,
            },
        );
        task
    };
    let max = Duration::from_secs(ch.cfg.typing_max_secs.max(1));
    let (c, room) = (ch.clone(), room.to_owned());
    tokio::spawn(async move {
        loop {
            // (what to say, on, last time)
            let step = {
                let mut m = c.typing.lock().unwrap_or_else(|e| e.into_inner());
                match m.get(&room) {
                    Some(t) if t.task == task => {
                        if t.since.elapsed() >= max {
                            m.remove(&room).map(|t| (t, false, true, Duration::ZERO))
                        } else {
                            let left = max.saturating_sub(t.since.elapsed());
                            Some((t.clone(), true, false, RENEW.min(left)))
                        }
                    }
                    // Stopped (the answer went out), or taken by another task.
                    _ => None,
                }
            };
            let Some((t, on, last, pause)) = step else {
                return;
            };
            if let Some(acc) = c.account(&t.channel)
                && let Err(e) = acc.adapter.typing(t.place.as_deref(), &t.user, on).await
                && !quiet(&e)
            {
                tracing::info!(channel = %t.channel, error = %e, "typing could not be shown");
            }
            if last {
                tracing::info!(room, "typing stopped: no answer in time");
                return;
            }
            tokio::time::sleep(pause.max(Duration::from_millis(20))).await;
        }
    });
}

/// Stops "writing…" for `room` (the agent's answer went out).
pub async fn stop(ch: &Channels, room: &str) {
    let t = ch
        .typing
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(room);
    let Some(t) = t else {
        return;
    };
    if let Some(acc) = ch.account(&t.channel)
        && let Err(e) = acc.adapter.typing(t.place.as_deref(), &t.user, false).await
        && !quiet(&e)
    {
        tracing::info!(channel = %t.channel, error = %e, "typing could not be stopped");
    }
}

/// Is "writing…" on for this room?
pub fn is_on(ch: &Channels, room: &str) -> bool {
    ch.typing
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(room)
}
