// SPDX-License-Identifier: AGPL-3.0-or-later
//! `stroma-daemon --config <file>` (or `STROMA_CONFIG`).
//! `--check-config` validates the configuration and exits.

use std::{path::PathBuf, process::ExitCode, sync::Arc};

use stroma_daemon::{config::Config, inbox, telemetry, wiring};

const USAGE: &str = "usage: stroma-daemon [--config <file>] [--check-config] [--version]";

fn main() -> ExitCode {
    let mut path = std::env::var_os("STROMA_CONFIG").map(PathBuf::from);
    let mut check_only = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" | "-c" => path = args.next().map(PathBuf::from),
            "--check-config" => check_only = true,
            "--version" | "-V" => {
                println!("stroma-daemon {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(path) = path else {
        eprintln!("no configuration: pass --config <file> or set STROMA_CONFIG\n{USAGE}");
        return ExitCode::from(2);
    };
    let config = match Config::load(&path) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("invalid configuration {}: {err}", path.display());
            return ExitCode::from(78);
        }
    };
    if check_only {
        println!("configuration ok");
        return ExitCode::SUCCESS;
    }
    telemetry::init(&config.log);
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("cannot start the async runtime: {err}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(serve(config)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!(error = %err, "daemon stopped");
            ExitCode::FAILURE
        }
    }
}

async fn serve(config: Config) -> std::io::Result<()> {
    let bind = config.http.bind.clone();
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        bind = %bind,
        homeserver_url = %config.matrix.homeserver_url,
        server_name = %config.matrix.server_name,
        sender = %config.matrix.sender_user_id(),
        openfga = config.openfga.is_some(),
        "starting stroma-daemon"
    );
    let db = inbox::lazy_pool(&config.database).map_err(std::io::Error::other)?;
    inbox::ensure_schema(&db, 30)
        .await
        .map_err(std::io::Error::other)?;
    tracing::info!("application-service inbox ready");
    let state = wiring::AppState {
        config: Arc::new(config),
        db,
    };
    let listener = tokio::net::TcpListener::bind(&bind).await?;
    axum::serve(listener, wiring::router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    tracing::info!("stopped");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("shutdown requested");
}
