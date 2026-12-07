// SPDX-License-Identifier: AGPL-3.0-or-later
//! Structured logs with `tracing`. JSON by default; `STROMA_LOG` overrides the
//! filter (same syntax as `RUST_LOG`). Secrets are never logged.

use tracing_subscriber::EnvFilter;

use crate::config::{LogConfig, LogFormat};

/// Installs the global subscriber. Call once, before anything logs.
pub fn init(log: &LogConfig) {
    let filter =
        EnvFilter::try_from_env("STROMA_LOG").unwrap_or_else(|_| EnvFilter::new(&log.filter));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    match log.format {
        LogFormat::Json => builder.json().with_current_span(false).init(),
        LogFormat::Pretty => builder.init(),
    }
}
