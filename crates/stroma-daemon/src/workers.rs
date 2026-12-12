// SPDX-License-Identifier: AGPL-3.0-or-later
//! Background workers:
//!
//! - **inbox**: events pushed by the homeserver, in order (woken at each
//!   recorded transaction, else every 2 s);
//! - **projection**: the `projection` subscriber of the change outbox (every
//!   300 ms when idle), resumed at its cursor after a restart;
//! - **flows of actions** (stroma-17): the default flows and those added, on
//!   their times (every 5 s a look), as Stroma; among them
//!   `stroma/default/reconcile`: every room against the graph, 15 s after
//!   start-up, every `graph.reconcile_interval_secs` and every night (without
//!   the flows: the reconciliation worker of before);
//! - **authz tuples**: the `tuples` subscriber (OpenFGA written by difference,
//!   root owners), woken by role writes, else every 300 ms; first the
//!   one-time import of v0 power levels as roles;
//! - **authz rooms**: invitations and removals of the people whose role
//!   changed (log and outbox reader `rooms`);
//! - **authz comparison**: every night at `authz.compare_hour_utc` (UTC), the
//!   tuples rebuilt from Postgres and compared with OpenFGA (with OpenFGA);
//! - **approval**: the flows of held calls (asks, reminders, expiry, approved
//!   calls not run yet), every `approval.tick_secs`;
//! - **capabilities relay**: changes sent to the capabilities that subscribe to
//!   them (signed webhooks), every `capabilities.relay_tick_secs`.

use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::config::AuthzConfig;
use crate::inbox;
use crate::wiring::Assembled;

/// Seconds from `now` (Unix seconds) to the next `hour`:00 UTC (never 0).
pub fn secs_until_hour(now: u64, hour: u32) -> u64 {
    let day = 86_400;
    let target = u64::from(hour) * 3600;
    let wait = (target + day - now % day) % day;
    if wait == 0 { day } else { wait }
}

/// One pass of a periodic worker, run as its own task: a panic in it (an
/// assertion of a library: matrix-sdk-crypto's "Session expired" stopped the
/// approval flows for good) is logged, and the worker goes on with its next
/// pass instead of ending without a word.
pub async fn pass<T, F>(worker: &'static str, work: F) -> Option<T>
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    match tokio::spawn(work).await {
        Ok(v) => Some(v),
        Err(e) => {
            tracing::error!(worker, error = %e, "a pass of the worker panicked; the next pass runs as usual");
            None
        }
    }
}

/// How often the periodic workers run.
#[derive(Debug, Clone, Copy)]
pub struct Every {
    /// Reconciliation of every room (`graph.reconcile_interval_secs`).
    pub reconcile: Duration,
    /// Approval flows (`approval.tick_secs`).
    pub approval: Duration,
    /// Webhooks to capabilities (`capabilities.relay_tick_secs`).
    pub relay: Duration,
}

pub fn spawn(
    a: &Assembled,
    authz: Arc<stroma_authz::Authz>,
    authz_config: AuthzConfig,
    db: PgPool,
    wake: Arc<Notify>,
    every: Every,
) -> Vec<JoinHandle<()>> {
    let inbound = a.inbound.clone();
    let inbox_db = db.clone();
    let inbox_task = tokio::spawn(async move {
        loop {
            match inbox::process_batch(&inbound, &inbox_db, 50).await {
                Ok(n) if n > 0 => continue,
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "inbox worker: database error"),
            }
            tokio::select! {
                () = wake.notified() => {}
                () = tokio::time::sleep(Duration::from_secs(2)) => {}
            }
        }
    });
    let projection = a.projection.clone();
    let projection_task = tokio::spawn(async move {
        loop {
            match projection.start().await {
                Ok(cursor) => {
                    tracing::info!(cursor, "projection subscriber resumed at its cursor");
                    break;
                }
                Err(e) => {
                    tracing::warn!(error = %e, "projection: cannot subscribe yet");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
        loop {
            match projection.run_once(100).await {
                Ok(0) => tokio::time::sleep(Duration::from_millis(300)).await,
                Ok(_) => {}
                Err(_) => tokio::time::sleep(Duration::from_secs(2)).await,
            }
        }
    });
    let reconcile_task = match a.flows.clone() {
        // stroma-17: the flows of actions (stroma/default/reconcile among them), on their times.
        Some(flows) => tokio::spawn(async move {
            loop {
                let one = flows.clone();
                let _ = pass("flows", async move { one.tick().await }).await;
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }),
        None => {
            let ctx = a.ctx.clone();
            let pipeline = a.pipeline.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(15)).await;
                loop {
                    match stroma_matrix::projection::reconcile::reconcile_all(&ctx, Some(&pipeline))
                        .await
                    {
                        Ok((rooms, findings)) => {
                            tracing::info!(rooms, findings, "reconciliation done");
                        }
                        Err(e) => tracing::warn!(error = %e, "reconciliation interrupted"),
                    }
                    tokio::time::sleep(every.reconcile).await;
                }
            })
        }
    };
    let tuples_authz = authz.clone();
    let import = authz_config.import_v0_levels;
    let tuples_task = tokio::spawn(async move {
        let a = tuples_authz;
        loop {
            match a.start().await {
                Ok(()) => break,
                Err(e) => {
                    tracing::warn!(error = %e, "authz: cannot start yet");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
        if import {
            loop {
                match a.import_v0().await {
                    Ok(_) => break,
                    Err(e) => {
                        tracing::warn!(error = %e, "authz: v0 import, retrying");
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                }
            }
        }
        loop {
            match a.tuples_once(200).await {
                Ok(n) if n > 0 => continue,
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "authz tuples: retrying later");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
            tokio::select! {
                () = a.wake.notified() => {}
                () = tokio::time::sleep(Duration::from_millis(300)) => {}
            }
        }
    });
    let rooms = a.rooms.clone();
    let rooms_wake = authz.wake.clone();
    let rooms_task = tokio::spawn(async move {
        // Subscribed by the tuples task (Authz::start).
        tokio::time::sleep(Duration::from_secs(3)).await;
        loop {
            match rooms.run_once(100).await {
                Ok(r) if r.changes > 0 => {
                    tracing::info!(
                        changes = r.changes,
                        invited = r.invited,
                        removed = r.removed,
                        levels = r.levels,
                        "authz rooms: membership from roles"
                    );
                    continue;
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "authz rooms: retrying later");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
            tokio::select! {
                () = rooms_wake.notified() => {}
                () = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
        }
    });
    let runner = a.runner.clone();
    let approval_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        loop {
            let one = runner.clone();
            let r = pass("approval", async move { one.tick().await })
                .await
                .unwrap_or_default();
            if r != stroma_approval::Report::default() {
                tracing::info!(
                    sent = r.sent,
                    expired = r.expired,
                    cancelled = r.cancelled,
                    resumed = r.resumed,
                    settled = r.settled,
                    refused = r.refused,
                    errors = r.errors,
                    "approval: flows"
                );
            }
            tokio::time::sleep(every.approval).await;
        }
    });
    let mut tasks = vec![
        inbox_task,
        projection_task,
        reconcile_task,
        tuples_task,
        rooms_task,
        approval_task,
    ];
    if authz_config.compare_nightly && authz.fga().is_some() {
        let hour = authz_config.compare_hour_utc;
        let fix = authz_config.compare_fix;
        tasks.push(tokio::spawn(async move {
            loop {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                tokio::time::sleep(Duration::from_secs(secs_until_hour(now, hour))).await;
                match authz.compare(fix).await {
                    Ok(r) => tracing::info!(
                        missing = r.missing,
                        extra = r.extra,
                        fixed = r.fixed,
                        "authz: nightly comparison"
                    ),
                    Err(e) => tracing::warn!(error = %e, "authz: nightly comparison failed"),
                }
            }
        }));
    }
    if let Some(kc) = a.kind_capabilities.clone() {
        tasks.push(tokio::spawn(async move {
            loop {
                match kc.catch_up().await {
                    Ok(0) => {}
                    Ok(n) => tracing::info!(enabled = n, "capabilities: enabled by kind"),
                    Err(e) => tracing::warn!(error = %e, "capabilities: kinds not caught up"),
                }
                tokio::time::sleep(every.relay).await;
            }
        }));
    }
    if let Some(relay) = a.relay.clone() {
        tasks.push(tokio::spawn(async move {
            loop {
                let one = relay.clone();
                let n = pass("capabilities relay", async move { one.tick().await })
                    .await
                    .unwrap_or_default();
                if n > 0 {
                    tracing::info!(webhooks = n, "capabilities: changes relayed");
                }
                tokio::time::sleep(every.relay).await;
            }
        }));
    }
    tasks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_pass_that_panics_leaves_the_worker_running() {
        assert_eq!(pass("test", async { 3 }).await, Some(3));
        let failed: Option<u32> = pass("test", async { panic!("Session expired") }).await;
        assert_eq!(failed, None);
        assert_eq!(pass("test", async { 4 }).await, Some(4));
    }

    #[test]
    fn next_hour() {
        assert_eq!(secs_until_hour(0, 2), 7200);
        assert_eq!(secs_until_hour(7200, 2), 86_400);
        assert_eq!(secs_until_hour(7201, 2), 86_399);
        assert_eq!(secs_until_hour(86_400 * 3 + 3 * 3600, 2), 23 * 3600);
    }
}
