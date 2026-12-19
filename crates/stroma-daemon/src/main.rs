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
    // The installation by actions (stroma-17): the owners named at installation, the setup's state,
    // the settings changed by actions (kinds.set, model.set), the flows.
    let settings = stroma_daemon::instance::Settings::new(db.clone());
    let owners: Vec<UserId> = config
        .setup
        .owners
        .iter()
        .filter_map(|o| UserId::parse(o).ok())
        .collect();
    let setup_status = settings
        .setup(!owners.is_empty())
        .await
        .map_err(std::io::Error::other)?;
    tracing::info!(setup = setup_status.as_str(), owners = %config.setup.owners.join(","), "installation");
    let kinds_yaml = match settings.get("kinds").await.map_err(std::io::Error::other)? {
        Some(v) => {
            let name = v
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            match stroma_daemon::config::BUILTIN_KINDS
                .iter()
                .find(|(n, _)| *n == name)
            {
                Some((_, y)) => {
                    tracing::info!(
                        kinds = name,
                        "kind set chosen by kinds.set (the configuration's is not used)"
                    );
                    (*y).to_owned()
                }
                None => config.graph.kinds_yaml().map_err(std::io::Error::other)?,
            }
        }
        None => config.graph.kinds_yaml().map_err(std::io::Error::other)?,
    };
    let kinds = StaticKinds::from_yaml(&kinds_yaml).map_err(std::io::Error::other)?;
    let me = UserId::parse(&config.matrix.sender_user_id()).map_err(std::io::Error::other)?;
    let matrix = HttpMatrix::new(
        &config.matrix.homeserver_url,
        config.matrix.as_token.expose(),
        me,
        &config.matrix.server_name,
    )
    .map_err(std::io::Error::other)?;
    let model_yaml = match settings.get("model").await.map_err(std::io::Error::other)? {
        Some(v) if v.get("yaml").and_then(serde_json::Value::as_str).is_some() => {
            tracing::info!(
                model = v
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("?"),
                "authorization model chosen by model.set (the configuration's is not used)"
            );
            v["yaml"].as_str().unwrap_or_default().to_owned()
        }
        _ => config.authz.model_yaml().map_err(std::io::Error::other)?,
    };
    let model = stroma_authz::Model::from_yaml(&model_yaml).map_err(std::io::Error::other)?;
    // The kinds of the model when it has some, else the kind set (kinds.set's, or the configuration's).
    let model_kinds = model.kinds.is_some();
    let kinds = match model.kinds.clone() {
        Some(k) => StaticKinds::new(k),
        None => kinds,
    };
    let kinds = Arc::new(stroma_daemon::instance::SwitchKinds::new(
        (*stroma_graph::ports::kinds::KindSource::kind_set(&kinds)).clone(),
    ));
    let fga = match &config.openfga {
        None => None,
        Some(o) => Some(
            stroma_authz::Fga::new(stroma_authz::FgaConfig {
                api_url: o.api_url.clone(),
                store_id: o.store_id.clone(),
                model_id: o.authorization_model_id.clone(),
                token: o.api_token.as_ref().map(|t| t.expose().to_owned()),
            })
            .map_err(std::io::Error::other)?,
        ),
    };
    let matrix: Arc<dyn stroma_matrix::MatrixApi> = Arc::new(matrix);
    let authz_store = Arc::new(stroma_authz::PgAuthzStore::new(store.clone()));
    let cap_registry =
        Arc::new(wiring::registry(&config.capabilities).map_err(std::io::Error::other)?);
    let capabilities = if cap_registry.is_empty() {
        None
    } else {
        let sealer = match &config.capabilities.secrets_key {
            Some(k) => Some(Arc::new(
                stroma_capabilities::Sealer::from_hex(k.expose()).map_err(std::io::Error::other)?,
            )),
            None => None,
        };
        tracing::info!(
            capabilities = %cap_registry.services().map(|s| s.manifest.name.as_str()).collect::<Vec<_>>().join(","),
            "capabilities loaded"
        );
        Some(wiring::CapabilitiesWiring {
            registry: cap_registry.clone(),
            store: Arc::new(stroma_capabilities::PgCapStore::new(store.clone())),
            sealer,
            api_url: config.capabilities.api_url.clone().or_else(|| {
                config
                    .api
                    .public_url
                    .as_ref()
                    .map(|u| format!("{u}{}", stroma_api::API_PREFIX))
            }),
            token_ttl: Duration::from_secs(config.capabilities.token_ttl_secs),
            reads_in_encrypted: config.capabilities.reads_in_encrypted.clone(),
        })
    };
    let mcp_store: Arc<dyn stroma_mcp::McpStore> =
        Arc::new(stroma_mcp::PgMcpStore::new(store.clone()));
    let store = Arc::new(store);
    let authz = Arc::new(
        stroma_authz::Authz::new(
            model,
            store.clone(),
            store.clone(),
            authz_store,
            fga,
            Some(matrix.clone()),
        )
        .with_kinds(kinds.clone())
        .with_node_agent(config.agents.node_agent.clone()),
    );
    tracing::info!(model = %authz.model().name, openfga = authz.fga().is_some(), "authorization model loaded");
    // Remote nodes (stroma-13 part B): the routes the other Stroma calls, and the worker that asks remote parents.
    let transfer_key = match &config.transfer.signing_key {
        Some(s) => Some(Arc::new(
            stroma_daemon::transfer::TransferKey::from_seed_hex(s.expose())
                .map_err(std::io::Error::other)?,
        )),
        None => None,
    };
    let remote = Arc::new(stroma_daemon::remote::Remote {
        store: PgStore::from_pool(db.clone()),
        matrix: matrix.clone(),
        model: Arc::new(authz.model().clone()),
        kinds: (*stroma_graph::ports::kinds::KindSource::kind_set(kinds.as_ref())).clone(),
        key: transfer_key,
        trusted: config.transfer.trusted_keys.clone(),
        server_name: config.matrix.server_name.clone(),
        public_url: config.api.public_url.clone(),
        settings: config.remote,
        peer: Arc::new(
            stroma_daemon::remote::HttpPeer::new(Duration::from_secs(config.remote.timeout_secs))
                .map_err(std::io::Error::other)?,
        ),
    });
    let requests = config.requests.as_ref().map(|r| {
        (
            wiring::RequestsWiring {
                handle: stroma_requests::DeviceHandle::new(),
                links: stroma_requests::SecretLinks::new(config.api.public_url.clone()),
                store: Arc::new(stroma_requests::PgRequestStore::new(db.clone()))
                    as Arc<dyn stroma_requests::RequestStore>,
                mode: r.identity,
                verify_code: r.verify_code.expose().to_owned(),
            },
            stroma_requests::DeviceSettings {
                homeserver_url: config.matrix.homeserver_url.clone(),
                user_id: format!("@{}:{}", r.device_localpart, config.matrix.server_name),
                display_name: r.display_name.clone(),
                as_token: config.matrix.as_token.expose().to_owned(),
                store_path: r.store_path.clone(),
                store_passphrase: r.store_passphrase.as_ref().map(|s| s.expose().to_owned()),
                room_name: r.room_name.clone(),
                impulse_name: r.impulse_name.clone(),
                verify_url: config
                    .api
                    .public_url
                    .as_ref()
                    .map(|u| format!("{u}/_stroma/verify")),
                api_url: config.api.public_url.clone(),
                widgets_origin: config.widgets.origin.clone(),
            },
        )
    });
    if !config.agents.users.is_empty() {
        tracing::warn!(
            agents = %config.agents.users.join(","),
            "[agents] users is the fallback of stroma-06: these accounts are agents; prefer accounts of the agent namespace or agent.register, and delegations sent by people"
        );
    }
    let mcp_oauth = match (&config.api.public_url, config.mcp.enabled) {
        (Some(url), true) => Some(stroma_mcp::OAuthConfig {
            public_url: url.clone(),
            access_ttl: Duration::from_secs(config.mcp.access_ttl_secs),
            refresh_ttl: Duration::from_secs(config.mcp.refresh_ttl_days * 86_400),
            mas: config.mcp.mas.as_ref().map(|m| stroma_mcp::MasConfig {
                issuer: m.issuer.clone(),
                client_id: m.client_id.clone(),
                client_secret: m.client_secret.expose().to_owned(),
                homeserver_url: config.matrix.homeserver_url.clone(),
                internal_url: m.internal_url.clone(),
            }),
            matrix_sso: config.mcp.matrix_sso,
            client_urls: config.mcp.client_urls.clone(),
        }),
        _ => None,
    };
    if let Some(o) = &mcp_oauth {
        tracing::info!(resource = %o.resource(), mas = o.mas.is_some(), "MCP server on /_stroma/mcp");
    }
    let invitations = wiring::InvitationsWiring {
        store: Arc::new(stroma_authz::invitations::PgInvitations(
            PgStore::from_pool(db.clone()),
        )),
        settings: match (&config.invitations.send, &config.invitations.link) {
            (Some(_), Some(link)) => Some(stroma_authz::invitations::InviteSettings {
                link: link.clone(),
                ttl_ms: config.invitations.ttl_ms(),
            }),
            _ => None,
        },
        send: config
            .invitations
            .send
            .clone()
            .map(|a| (a, config.invitations.instance.clone())),
    };
    // The flows of actions: the default ones (on, unless an owner stopped one), and those added by
    // flow.create.
    let registry = Arc::new(stroma_daemon::flows::FlowRegistry::new());
    let overrides = std::collections::BTreeMap::from([(
        "every".to_owned(),
        format!("{}s", config.graph.reconcile_interval_secs),
    )]);
    let fresh = setup_status == stroma_daemon::instance::SetupStatus::Pending;
    for (name, yaml) in stroma_daemon::flows::DEFAULT_FLOWS {
        let flow = stroma_daemon::flows::TriggerFlow::from_yaml(yaml, &overrides)
            .map_err(std::io::Error::other)?;
        let on = settings
            .default_flow(name, true)
            .await
            .map_err(std::io::Error::other)?;
        registry.add(flow, on, "default");
    }
    let mut approval_flows = config
        .approval
        .load_flows()
        .map_err(std::io::Error::other)?;
    for row in settings.flows().await.map_err(std::io::Error::other)? {
        let (Some(doc), "created") = (row.document.as_deref(), row.source.as_str()) else {
            continue;
        };
        if stroma_daemon::flows::is_trigger_flow(doc) {
            match stroma_daemon::flows::TriggerFlow::from_yaml(
                doc,
                &std::collections::BTreeMap::new(),
            ) {
                Ok(f) => registry.add(f, row.enabled, "created"),
                Err(e) => {
                    tracing::warn!(flow = %row.name, error = %e, "a flow added before does not load")
                }
            }
        } else {
            match stroma_approval::flow::Flow::from_yaml(doc) {
                Ok(f) => {
                    if let Err(e) = approval_flows.add(f) {
                        tracing::warn!(flow = %row.name, error = %e, "an approval flow added before is not taken");
                    }
                }
                Err(e) => {
                    tracing::warn!(flow = %row.name, error = %e, "an approval flow added before does not load")
                }
            }
        }
    }
    let approval_flow_names: Vec<String> = approval_flows.names().cloned().collect();
    // Channels (stroma-20): the connector's accounts, the trunk built here, run after the assembly.
    let (channels, channel_events) = match build_channels(&config, &store, &authz, &kinds) {
        Ok(Some((ch, tx, rx))) => (
            Some(wiring::ChannelsWiring {
                channels: ch,
                events: tx,
            }),
            Some(rx),
        ),
        Ok(None) => (None, None),
        Err(e) => return Err(std::io::Error::other(e)),
    };
    let me_user = UserId::parse(&config.matrix.sender_user_id()).map_err(std::io::Error::other)?;
    let components = wiring::Components {
        channels: channels.clone(),
        instance: Some(wiring::InstanceWiring {
            settings: Some(settings.clone()),
            owners: owners.clone(),
            stroma: me_user,
            registry,
            kinds: kinds.clone(),
            model_kinds,
            approval_flows: approval_flow_names,
        }),
        invitations: Some(invitations),
        packages: Some(Arc::new(stroma_store::PgPackages::new(db.clone()))),
        widgets_origin: config.widgets.origin.clone(),
        mcp: Some(wiring::McpWiring {
            store: mcp_store,
            user_prefix: config.matrix.user_prefix.clone(),
            server_name: config.matrix.server_name.clone(),
            oauth: mcp_oauth,
            allowed_origins: config.mcp.allowed_origins.clone(),
            present_acts: config.agents.present_acts.clone(),
            resources: config.mcp.resources.clone(),
            mandate: config.agents.mandate.as_ref().map(|m| m.to_mcp()),
            node_agent: config.agents.node_agent.clone(),
        }),
        store: store.clone(),
        feed: store.clone(),
        kinds: kinds.clone(),
        matrix,
        state: Arc::new(PgMatrixState::new(db.clone())),
        verifier: Arc::new(
            HttpOpenId::new(config.openid.servers.clone()).map_err(std::io::Error::other)?,
        ),
        public_url: config.api.public_url.clone(),
        cors_origins: config.api.cors_origins.clone(),
        session_ttl: Duration::from_secs(config.api.session_ttl_secs),
        authz: authz.clone(),
        requests: requests.as_ref().map(|(w, _)| w.clone()),
        capabilities,
        approval: Some(wiring::ApprovalWiring {
            policy: Arc::new(
                wiring::approval_policy_with(
                    authz.model(),
                    &cap_registry.approvals(),
                    approval_flows,
                    config.approval.params.clone(),
                )
                .map_err(std::io::Error::other)?
                .with_owners(owners.clone()),
            ),
            agents: config
                .agents
                .users
                .iter()
                .filter_map(|u| UserId::parse(u).ok())
                .collect(),
            decision_identity: config
                .approval
                .decision_identity()
                .map_err(std::io::Error::other)?,
            standings: Some(Arc::new(stroma_store::PgStandings::new(db.clone()))),
            agent_enters: config.approval.agent_enters.clone(),
            agent_role: config.approval.agent_role.clone(),
        }),
    };
    let assembled = wiring::assemble(&components, wiring::authorizer(&components))
        .map_err(std::io::Error::other)?;
    if let Some(r) = &assembled.received {
        match r.load().await {
            Ok(warnings) => {
                for w in warnings {
                    tracing::warn!("{w}");
                }
            }
            Err(e) => tracing::error!(error = %e, "received actions not loaded"),
        }
    }
    let setup_task = match (&requests, fresh && !owners.is_empty()) {
        (Some((w, s)), true) => Some(tokio::spawn(
            stroma_daemon::setup::SetupWorker {
                settings: settings.clone(),
                owners: owners.clone(),
                device: w.handle.clone(),
                pipeline: assembled.pipeline.clone(),
                verify_url: s.verify_url.clone(),
                flows: stroma_daemon::flows::DEFAULT_FLOWS
                    .iter()
                    .map(|(n, _)| (*n).to_owned())
                    .collect(),
                model_kinds,
            }
            .run(),
        )),
        _ => None,
    };
    let device_task = match (requests, assembled.processor.clone()) {
        (Some((w, device_settings)), Some(processor)) => {
            tracing::info!(device = %device_settings.user_id, identity = w.mode.as_str(), "requests from devices enabled");
            Some(tokio::spawn(stroma_requests::run(
                device_settings,
                w.handle,
                processor,
                w.store,
            )))
        }
        _ => None,
    };
    let channels_task = match (channels, channel_events) {
        (Some(cw), Some(rx)) => {
            tracing::info!(accounts = %cw.channels.accounts.keys().cloned().collect::<Vec<_>>().join(","), "channels: the connector runs");
            let feed: Arc<dyn stroma_graph::ports::store::ChangeFeed> = store.clone();
            Some(tokio::spawn(stroma_channels::connector::run(
                cw.channels.clone(),
                rx,
                feed,
            )))
        }
        _ => None,
    };
    let wake = Arc::new(Notify::new());
    let reconcile_every = Duration::from_secs(config.graph.reconcile_interval_secs);
    let approval_every = Duration::from_secs(config.approval.tick_secs);
    let relay_every = Duration::from_secs(config.capabilities.relay_tick_secs);
    let authz_config = config.authz.clone();
    let state = wiring::AppState {
        config: Arc::new(config),
        db: db.clone(),
    };
    let tasks = workers::spawn(
        &assembled,
        authz,
        authz_config,
        db,
        wake.clone(),
        workers::Every {
            reconcile: reconcile_every,
            approval: approval_every,
            relay: relay_every,
        },
    );
    let remote_task = remote
        .key
        .is_some()
        .then(|| tokio::spawn(stroma_daemon::remote::run(remote.clone())));
    let listener = tokio::net::TcpListener::bind(&bind).await?;
    axum::serve(
        listener,
        wiring::router_with(
            state,
            Some(wake),
            assembled
                .api
                .clone()
                .merge(stroma_daemon::remote::router(remote)),
        ),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    for t in tasks
        .into_iter()
        .chain(device_task)
        .chain(remote_task)
        .chain(setup_task)
        .chain(channels_task)
    {
        t.abort();
    }
    // A room being created is still attached (its task outlives the
    // projection's), else a replay would create it twice; well within a
    // container's stop timeout.
    if !stroma_matrix::projection::hydrate::settle(std::time::Duration::from_secs(5)).await {
        tracing::warn!("stopped while a room was still being created");
    }
    tracing::info!("stopped");
    Ok(())
}

type ChannelsBuilt = (
    Arc<stroma_channels::Channels>,
    tokio::sync::mpsc::Sender<serde_json::Value>,
    tokio::sync::mpsc::Receiver<serde_json::Value>,
);

/// The trunk of channels, when accounts are configured.
fn build_channels(
    config: &Config,
    store: &Arc<PgStore>,
    authz: &Arc<stroma_authz::Authz>,
    kinds: &Arc<stroma_daemon::instance::SwitchKinds>,
) -> Result<Option<ChannelsBuilt>, String> {
    let c = &config.channels;
    if !c.enabled {
        return Ok(None);
    }
    let public_url = config
        .api
        .public_url
        .clone()
        .ok_or("channels need api.public_url")?;
    let key = c
        .secrets_key
        .as_ref()
        .map(|k| stroma_channels::seal::Sealer::from_hex(k.expose()))
        .or_else(|| {
            config.capabilities.secrets_key.as_ref().map(|k| stroma_channels::seal::Sealer::derived(k.expose(), "channels"))
        })
        .ok_or("channels need a key for the sessions they keep: [channels] secrets_key_file, or [capabilities] secrets_key_file")?
        .map_err(|e| e.to_string())?;
    let stroma = UserId::parse(&config.matrix.sender_user_id()).map_err(|e| e.to_string())?;
    let cfg = stroma_channels::ChannelsConfig {
        public_url: public_url.clone(),
        stroma,
        guest_prefix: config.matrix.user_prefix.clone(),
        server_name: config.matrix.server_name.clone(),
        agent: c.agent.clone(),
        node_agent: config.agents.node_agent.clone(),
        agent_name: c.agent_name.clone(),
        agent_commands: c.agent_commands.clone(),
        prefix: c.prefix.clone(),
        language: stroma_channels::commands::Lang::parse(&c.language),
        private_kind: c.private_kind.clone(),
        link_page: c.link_page.clone(),
        connect_page: c.connect_page.clone(),
        done_page: c.done_page.clone(),
        unlinked: if c.refuse_unlinked {
            stroma_channels::Unlinked::Refuse
        } else {
            stroma_channels::Unlinked::Guest
        },
        manager_roles: c.manager_roles.clone(),
        manage_permission: c.manage_permission.clone(),
        guest_role: c.guest_role.clone(),
        link_private_only: c.link_private_only,
        app_name: c.app_name.clone(),
        language_account_data: c.language_account_data.clone(),
        language_key: c.language_key.clone(),
        private_space: c.private_space.clone(),
        texts: c.texts.clone(),
        typing: c.typing,
        typing_max_secs: c.typing_max_secs,
        read_receipts: c.read_receipts,
        private_mirror: c.private_mirror,
        asks: c.asks.clone(),
    };
    let mas = match &config.mcp.mas {
        Some(m) => Some(stroma_channels::matrix::Mas::new(
            &m.issuer,
            m.internal_url.clone(),
            &m.client_id,
            m.client_secret.expose(),
        )?),
        None => {
            tracing::warn!(
                "channels: no [mcp.mas]: people cannot link their outside accounts (no sign-in)"
            );
            None
        }
    };
    let hs = stroma_channels::matrix::Hs::new(
        &config.matrix.homeserver_url,
        config.matrix.as_token.expose(),
    )?;
    let accounts = c.accounts(&public_url)?;
    let pg: PgStore = (**store).clone();
    let ch = Arc::new(stroma_channels::Channels::new(
        cfg,
        accounts,
        Arc::new(stroma_channels::PgChannelStore::new(pg.clone())),
        store.clone(),
        kinds.clone(),
        authz.clone(),
        Arc::new(stroma_channels::PgGraphQueries::new(pg)),
        hs,
        mas,
        Arc::new(key),
    ));
    let (tx, rx) = tokio::sync::mpsc::channel(4096);
    Ok(Some((ch, tx, rx)))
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
