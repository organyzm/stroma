// SPDX-License-Identifier: AGPL-3.0-or-later
//! `stroma-daemon --config <file>` (or `STROMA_CONFIG`).
//! `--check-config` validates the configuration and exits.

use std::{path::PathBuf, process::ExitCode, sync::Arc, time::Duration};

use stroma_api::HttpOpenId;
use stroma_daemon::matrix_state::PgMatrixState;
use stroma_daemon::{config::Config, inbox, telemetry, wiring, workers};
use stroma_graph::UserId;
use stroma_graph::ports::kinds::StaticKinds;
use stroma_matrix::HttpMatrix;
use stroma_store::PgStore;
use tokio::sync::Notify;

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
        kinds = %config.graph.kinds,
        public_url = config.api.public_url.as_deref().unwrap_or(""),
        "starting stroma-daemon"
    );
    let db = inbox::lazy_pool(&config.database).map_err(std::io::Error::other)?;
    let store = PgStore::from_pool(db.clone());
    inbox::migrate(&store, 30)
        .await
        .map_err(std::io::Error::other)?;
    tracing::info!("database migrated (graph, outbox, journal, inbox)");
    let kinds = StaticKinds::from_yaml(&config.graph.kinds_yaml().map_err(std::io::Error::other)?)
        .map_err(std::io::Error::other)?;
    let me = UserId::parse(&config.matrix.sender_user_id()).map_err(std::io::Error::other)?;
    let matrix = HttpMatrix::new(
        &config.matrix.homeserver_url,
        config.matrix.as_token.expose(),
        me,
        &config.matrix.server_name,
    )
    .map_err(std::io::Error::other)?;
    let store = Arc::new(store);
    let components = wiring::Components {
        store: store.clone(),
        feed: store,
        kinds: Arc::new(kinds),
        matrix: Arc::new(matrix),
        state: Arc::new(PgMatrixState::new(db.clone())),
        verifier: Arc::new(
            HttpOpenId::new(config.openid.servers.clone()).map_err(std::io::Error::other)?,
        ),
        public_url: config.api.public_url.clone(),
        session_ttl: Duration::from_secs(config.api.session_ttl_secs),
    };
    let assembled = wiring::assemble(&components, wiring::authorizer(&components))
        .map_err(std::io::Error::other)?;
    let wake = Arc::new(Notify::new());
    let reconcile_every = Duration::from_secs(config.graph.reconcile_interval_secs);
    let state = wiring::AppState {
        config: Arc::new(config),
        db: db.clone(),
    };
    let tasks = workers::spawn(&assembled, db, reconcile_every, wake.clone());
    let listener = tokio::net::TcpListener::bind(&bind).await?;
    axum::serve(
        listener,
        wiring::router_with(state, Some(wake), assembled.api.clone()),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    for t in tasks {
        t.abort();
    }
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
