// SPDX-License-Identifier: AGPL-3.0-or-later
//! Background workers:
//!
//! - **inbox**: events pushed by the homeserver, in order (woken at each
//!   recorded transaction, else every 2 s);
//! - **projection**: the `projection` subscriber of the change outbox (every
//!   300 ms when idle), resumed at its cursor after a restart;
//! - **reconciliation**: every room against the graph, 15 s after start-up then
//!   every `graph.reconcile_interval_secs`.

use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::inbox;
use crate::wiring::Assembled;

pub fn spawn(
    a: &Assembled,
    db: PgPool,
    reconcile_every: Duration,
    wake: Arc<Notify>,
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
    let ctx = a.ctx.clone();
    let pipeline = a.pipeline.clone();
    let reconcile_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(15)).await;
        loop {
            match stroma_matrix::projection::reconcile::reconcile_all(&ctx, Some(&pipeline)).await {
                Ok((rooms, findings)) => tracing::info!(rooms, findings, "reconciliation done"),
                Err(e) => tracing::warn!(error = %e, "reconciliation interrupted"),
            }
            tokio::time::sleep(reconcile_every).await;
        }
    });
    vec![inbox_task, projection_task, reconcile_task]
}
