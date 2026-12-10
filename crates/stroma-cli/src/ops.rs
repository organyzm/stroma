// SPDX-License-Identifier: AGPL-3.0-or-later
//! Operator commands, next to the daemon (no sign-in):
//!
//! - `stroma install <capability.toml> --url <service url> [--secret-file <file>] [--public-url <url>]`:
//!   checks the manifest as the daemon will load it, writes a signing secret (if the file does not exist,
//!   readable by its owner only) and prints the `[[capabilities.services]]` entry to add to the daemon's
//!   configuration (the daemon loads manifests from files: restart it).
//! - `stroma rebuild --config <daemon.toml> [--fix]`: recomputes what Postgres derives (the ancestors
//!   table from the edges; the OpenFGA tuples when OpenFGA is configured) and compares; `--fix` writes the
//!   difference. Exit 0 when nothing differs (or once fixed).
//! - `stroma import --config <daemon.toml> --file <import.json | -> [--apply] [--as <@operator:server>]`:
//!   brings an existing graph into Stroma (`stroma.import.v1`, docs/migration.md). A dry run by default (a report,
//!   nothing written); `--apply` writes one transaction per root, journaled `graph.import` as the operator
//!   (Stroma's account unless `--as`). Exit 0 when the file is right (and, with --apply, written), 1 otherwise.

use std::path::PathBuf;
use std::process::ExitCode;

use stroma_capabilities::Manifest;
use stroma_daemon::config::Config;
use stroma_store::PgStore;

pub const USAGE: &str = "       stroma install <capability.toml> --url <service url> [--secret-file <file>] [--public-url <url>]
       stroma rebuild --config <daemon.toml> [--fix]
       stroma import --config <daemon.toml> --file <import.json | package.json | -> [--apply] [--as <@operator:server>]
                     [--trust <key>] [--under <ref>]   (a transfer package, docs/transfer.md)";

/// Positional arguments, `--name value` options and `--fix` (or `--apply`).
type Parsed = (Vec<String>, std::collections::HashMap<String, String>, bool);

fn opts(args: &[String]) -> Result<Parsed, String> {
    let mut pos = Vec::new();
    let mut named = std::collections::HashMap::new();
    let mut fix = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--fix" | "--apply" => fix = true,
            s if s.starts_with("--") => {
                let v = it.next().ok_or_else(|| format!("{s} needs a value"))?;
                named.insert(s.trim_start_matches('-').to_owned(), v.clone());
            }
            _ => pos.push(a.clone()),
        }
    }
    Ok((pos, named, fix))
}

/// A new signing secret: 64 hexadecimal characters.
pub fn new_secret() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

/// The `[[capabilities.services]]` entry of a manifest.
pub fn service_entry(
    manifest: &str,
    url: &str,
    secret_file: &str,
    public_url: Option<&str>,
) -> String {
    let q = |s: &str| format!("{s:?}");
    let mut out = format!(
        "[[capabilities.services]]\nmanifest = {}\nurl = {}\nsigning_secret_file = {}\n",
        q(manifest),
        q(url),
        q(secret_file)
    );
    if let Some(p) = public_url {
        out.push_str(&format!("public_url = {}\n", q(p)));
    }
    out
}

pub fn install(args: &[String]) -> ExitCode {
    match install_inner(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("stroma install: {e}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn install_inner(args: &[String]) -> Result<(), String> {
    let (pos, named, _) = opts(args)?;
    let path = pos.first().ok_or("the manifest file is required")?;
    let url = named.get("url").ok_or("--url <service url> is required")?;
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let m = Manifest::from_toml(&text).map_err(|e| format!("{path}: {e}"))?;
    let abs = std::fs::canonicalize(path)
        .unwrap_or_else(|_| PathBuf::from(path))
        .display()
        .to_string();
    let secret_file = named
        .get("secret-file")
        .cloned()
        .unwrap_or_else(|| format!("{}_signing", m.name));
    if std::path::Path::new(&secret_file).exists() {
        eprintln!("{secret_file}: kept (give the same secret to the service)");
    } else {
        crate::write_private(&secret_file, &new_secret())?;
        eprintln!("{secret_file}: a new signing secret (give the same to the service)");
    }
    // The manifest's actions are already named with their prefix (`quotes.draft`).
    let actions: Vec<String> = m.actions.keys().cloned().collect();
    eprintln!(
        "{}: {} action(s): {}; account: {}",
        m.name,
        actions.len(),
        actions.join(", "),
        m.account.as_str()
    );
    print!(
        "{}",
        service_entry(
            &abs,
            url,
            &secret_file,
            named.get("public-url").map(String::as_str)
        )
    );
    Ok(())
}

pub fn rebuild(args: &[String]) -> ExitCode {
    let run = || -> Result<ExitCode, String> {
        let (_, named, fix) = opts(args)?;
        let path = named
            .get("config")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("STROMA_CONFIG").map(PathBuf::from))
            .ok_or("--config <daemon.toml> (or STROMA_CONFIG) is required")?;
        let config = Config::load(&path).map_err(|e| e.to_string())?;
        let runtime = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
        runtime.block_on(async {
            let store = PgStore::connect(config.database.url.expose())
                .await
                .map_err(|e| e.to_string())?;
            let report = stroma_store::rebuild::ancestors_table(&store, fix)
                .await
                .map_err(|e| e.to_string())?;
            let mut ok = report.differences() == 0 || report.fixed;
            let mut out = serde_json::json!({ "ancestors": report });
            if config.openfga.is_some() {
                let (tuples, same) = crate::authz::compare_with(&config, fix).await?;
                out["tuples"] = tuples;
                ok &= same;
            }
            println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
            Ok(if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        })
    };
    match run() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("stroma rebuild: {e}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

pub fn import(args: &[String]) -> ExitCode {
    let run = || -> Result<ExitCode, String> {
        let (_, named, apply) = opts(args)?;
        let path = named
            .get("config")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("STROMA_CONFIG").map(PathBuf::from))
            .ok_or("--config <daemon.toml> (or STROMA_CONFIG) is required")?;
        let file_arg = named
            .get("file")
            .ok_or("--file <import.json | -> is required")?;
        let text = if file_arg == "-" {
            let mut s = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut s)
                .map_err(|e| format!("stdin: {e}"))?;
            s
        } else {
            std::fs::read_to_string(file_arg).map_err(|e| format!("{file_arg}: {e}"))?
        };
        // A transfer package (stroma-13): checked, then imported by the same path.
        if crate::transfer::is_package(&text) {
            return crate::transfer::import_package(&named, apply, &text);
        }
        // Never echo the file: it may hold the accounts' values.
        let file: stroma_graph::import::ImportFile = serde_json::from_str(&text).map_err(|e| {
            format!(
                "{file_arg}: not an import file (line {}, column {}): {}",
                e.line(),
                e.column(),
                format!("{:?}", e.classify()).to_lowercase()
            )
        })?;
        drop(text);
        let config = Config::load(&path).map_err(|e| e.to_string())?;
        let model =
            stroma_authz::Model::from_yaml(&config.authz.model_yaml().map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        let kinds = match model.kinds.clone() {
            Some(k) => k,
            None => stroma_graph::KindSet::from_yaml(
                &config.graph.kinds_yaml().map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?,
        };
        let registry = stroma_daemon::wiring::registry(&config.capabilities)?;
        let sealer = match &config.capabilities.secrets_key {
            Some(k) => {
                Some(stroma_capabilities::Sealer::from_hex(k.expose()).map_err(|e| e.to_string())?)
            }
            None => None,
        };
        let me = stroma_graph::UserId::parse(&config.matrix.sender_user_id())
            .map_err(|e| e.to_string())?;
        let operator = match named.get("as") {
            Some(u) => stroma_graph::UserId::parse(u).map_err(|e| format!("--as: {e}"))?,
            None => me.clone(),
        };
        let matrix = stroma_matrix::HttpMatrix::new(
            &config.matrix.homeserver_url,
            config.matrix.as_token.expose(),
            me,
            &config.matrix.server_name,
        )
        .map_err(|e| e.to_string())?;
        let runtime = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
        runtime.block_on(async {
            let store = PgStore::connect(config.database.url.expose())
                .await
                .map_err(|e| e.to_string())?;
            store.migrate().await.map_err(|e| e.to_string())?;
            let importer = stroma_daemon::import::Importer {
                store: &store,
                matrix: &matrix,
                kinds,
                model: &model,
                registry: &registry,
                sealer: sealer.as_ref(),
                actor: stroma_graph::Actor::person(operator),
            };
            let report = importer.run(&file, apply).await;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
            Ok(if report.ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        })
    };
    match run() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("stroma import: {e}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_long_and_entries_name_the_files() {
        let s = new_secret();
        assert_eq!(s.len(), 64);
        assert!(s.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(s, new_secret());
        let e = service_entry(
            "/etc/stroma/tickets.toml",
            "http://tickets:8090",
            "/run/secrets/t",
            Some("https://t.example"),
        );
        assert!(
            e.starts_with("[[capabilities.services]]\nmanifest = \"/etc/stroma/tickets.toml\"\n")
        );
        assert!(e.contains("public_url = \"https://t.example\""));
        let parsed: toml::Value = toml::from_str(&e).unwrap();
        assert_eq!(
            parsed["capabilities"]["services"][0]["url"].as_str(),
            Some("http://tickets:8090")
        );
    }
}
