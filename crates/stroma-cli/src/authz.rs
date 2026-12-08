// SPDX-License-Identifier: AGPL-3.0-or-later
//! `stroma authz …`: the authorization model, next to the daemon.
//!
//! - `stroma authz compare --config <daemon.toml> [--fix]`: rebuilds every
//!   OpenFGA tuple from Postgres (the source of truth) and compares; `--fix`
//!   writes the difference. Exit 0 when nothing differs (or once fixed).
//! - `stroma authz model [--file <model.yaml>]`: the compiled OpenFGA model
//!   (JSON) of `stroma/default` or of a model file.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use stroma_authz::{Authz, Fga, FgaConfig, Model, PgAuthzStore};
use stroma_daemon::config::Config;
use stroma_store::PgStore;

pub const USAGE: &str = "       stroma authz compare --config <daemon.toml> [--fix]
       stroma authz model [--file <model.yaml>]";

pub fn command(args: &[String]) -> ExitCode {
    match run(args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("stroma authz: {e}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn run(args: &[String]) -> Result<ExitCode, String> {
    let mut config: Option<PathBuf> = std::env::var_os("STROMA_CONFIG").map(PathBuf::from);
    let mut file: Option<String> = None;
    let mut fix = false;
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--config" | "-c" => config = it.next().map(PathBuf::from),
            "--file" => file = it.next().cloned(),
            "--fix" => fix = true,
            other => return Err(format!("unknown option {other}")),
        }
    }
    match args.first().map(String::as_str) {
        Some("model") => {
            let model = match file {
                None => Model::default_model(),
                Some(f) => {
                    let text = std::fs::read_to_string(&f).map_err(|e| format!("{f}: {e}"))?;
                    Model::from_yaml(&text).map_err(|e| e.to_string())?
                }
            };
            let compiled = stroma_authz::compile::compile(&model);
            println!(
                "{}",
                serde_json::to_string_pretty(&compiled).unwrap_or_default()
            );
            Ok(ExitCode::SUCCESS)
        }
        Some("compare") => {
            let path = config.ok_or("--config <daemon.toml> (or STROMA_CONFIG) is required")?;
            let config = Config::load(&path).map_err(|e| e.to_string())?;
            let runtime = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
            runtime.block_on(compare(&config, fix))
        }
        _ => Err("unknown command".into()),
    }
}

async fn compare(config: &Config, fix: bool) -> Result<ExitCode, String> {
    let (report, ok) = compare_with(config, fix).await?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).unwrap_or_default()
    );
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

/// Compares (and with `fix`, repairs) the OpenFGA tuples: the report, and whether nothing differs (or was fixed).
pub async fn compare_with(config: &Config, fix: bool) -> Result<(serde_json::Value, bool), String> {
    let o = config
        .openfga
        .as_ref()
        .ok_or("no [openfga] in the configuration: nothing to compare")?;
    let store = PgStore::connect(config.database.url.expose())
        .await
        .map_err(|e| e.to_string())?;
    let model = Model::from_yaml(&config.authz.model_yaml().map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let fga = Fga::new(FgaConfig {
        api_url: o.api_url.clone(),
        store_id: o.store_id.clone(),
        model_id: o.authorization_model_id.clone(),
        token: o.api_token.as_ref().map(|t| t.expose().to_owned()),
    })
    .map_err(|e| e.to_string())?;
    let authz = Authz::new(
        model,
        Arc::new(store.clone()),
        Arc::new(store.clone()),
        Arc::new(PgAuthzStore::new(store)),
        Some(fga),
        None,
    );
    let report = authz.compare(fix).await.map_err(|e| e.to_string())?;
    let ok = report.differences() == 0 || report.fixed;
    Ok((serde_json::to_value(&report).unwrap_or_default(), ok))
}
