// SPDX-License-Identifier: AGPL-3.0-or-later
//! Transfer of a branch to another Stroma (stroma-13, docs/transfer.md), next to the daemon (no sign-in):
//!
//! - `stroma export --config <daemon.toml> --node <ref> --as <@owner> --out <package.json> [--no-freeze]`: the signed
//!   package of the branch; the branch is frozen (archived, read-only) unless `--no-freeze`. Refused (exit 1) when
//!   `--as` is not an owner of the node.
//! - `stroma import --file <package.json> [--trust <key>] [--under <ref>] [--apply]`: see `ops.rs` (same command as a
//!   `stroma.import.v1` file).
//! - `stroma transfer keygen --out <file>`, `key`, `list`, `history`, `receipt`, `close`, `rollback`, `purge`.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::process::ExitCode;

use stroma_daemon::config::Config;
use stroma_daemon::transfer::{TransferKey, Transfers};
use stroma_store::PgStore;

pub const USAGE: &str = "       stroma export --config <daemon.toml> --node <ref> --as <@owner:server> --out <package.json | -> [--no-freeze]
       stroma transfer keygen --out <file>                      (prints the public key)
       stroma transfer key|list --config <daemon.toml>
       stroma transfer history|receipt|rollback --config <daemon.toml> --package <id> [--out <receipt.json>]
       stroma transfer close --config <daemon.toml> --receipt <receipt.json> [--trust <key>]
       stroma transfer purge --config <daemon.toml> --package <id> [--now]";

const FLAGS: [&str; 4] = ["--apply", "--fix", "--now", "--no-freeze"];

/// Positional arguments, options and flags.
type Parsed = (Vec<String>, HashMap<String, String>, BTreeSet<String>);

/// `--name value` options and flags.
pub fn parse(args: &[String]) -> Result<Parsed, String> {
    let mut pos = Vec::new();
    let mut named = HashMap::new();
    let mut flags = BTreeSet::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if FLAGS.contains(&a.as_str()) {
            flags.insert(a.trim_start_matches('-').to_owned());
        } else if let Some(name) = a.strip_prefix("--") {
            let v = it.next().ok_or_else(|| format!("{a} needs a value"))?;
            named.insert(name.to_owned(), v.clone());
        } else {
            pos.push(a.clone());
        }
    }
    Ok((pos, named, flags))
}

/// What the commands next to the daemon read from its configuration.
pub struct Ctx {
    pub config: Config,
    pub model: stroma_authz::Model,
    pub kinds: stroma_graph::KindSet,
    pub registry: stroma_capabilities::Registry,
    pub sealer: Option<stroma_capabilities::Sealer>,
    pub matrix: stroma_matrix::HttpMatrix,
    pub me: stroma_graph::UserId,
    pub key: Option<TransferKey>,
}

impl std::fmt::Debug for Ctx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ctx")
            .field("me", &self.me)
            .finish_non_exhaustive()
    }
}

impl Ctx {
    pub fn load(named: &HashMap<String, String>) -> Result<Self, String> {
        let path = named
            .get("config")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("STROMA_CONFIG").map(PathBuf::from))
            .ok_or("--config <daemon.toml> (or STROMA_CONFIG) is required")?;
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
        let matrix = stroma_matrix::HttpMatrix::new(
            &config.matrix.homeserver_url,
            config.matrix.as_token.expose(),
            me.clone(),
            &config.matrix.server_name,
        )
        .map_err(|e| e.to_string())?;
        let key = match &config.transfer.signing_key {
            Some(s) => Some(TransferKey::from_seed_hex(s.expose())?),
            None => None,
        };
        Ok(Self {
            config,
            model,
            kinds,
            registry,
            sealer,
            matrix,
            me,
            key,
        })
    }

    /// The keys trusted: the configuration's and `--trust` (comma-separated).
    pub fn transfers<'a>(
        &'a self,
        store: &'a PgStore,
        named: &HashMap<String, String>,
    ) -> Transfers<'a> {
        let mut trusted = self.config.transfer.trusted_keys.clone();
        if let Some(t) = named.get("trust") {
            trusted.extend(
                t.split(',')
                    .map(|k| k.trim().to_ascii_lowercase())
                    .filter(|k| !k.is_empty()),
            );
        }
        Transfers {
            store,
            matrix: &self.matrix,
            model: &self.model,
            registry: &self.registry,
            key: self.key.as_ref(),
            trusted,
            server_name: self.config.matrix.server_name.clone(),
            retention_days: self.config.transfer.retention_days,
        }
    }
}

fn print(v: &impl serde::Serialize) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

fn finish(name: &str, r: Result<ExitCode, String>) -> ExitCode {
    match r {
        Ok(c) => c,
        Err(e) => {
            eprintln!("stroma {name}: {e}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// `stroma export`.
pub fn export(args: &[String]) -> ExitCode {
    let run = || -> Result<ExitCode, String> {
        let (_, named, flags) = parse(args)?;
        let node = named.get("node").ok_or("--node <ref> is required")?;
        let out = named.get("out").ok_or("--out <package.json> is required")?;
        let by =
            stroma_graph::UserId::parse(named.get("as").ok_or("--as <@owner:server> is required")?)
                .map_err(|e| format!("--as: {e}"))?;
        let ctx = Ctx::load(&named)?;
        let runtime = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
        runtime.block_on(async {
            let store = PgStore::connect(ctx.config.database.url.expose())
                .await
                .map_err(|e| e.to_string())?;
            store.migrate().await.map_err(|e| e.to_string())?;
            let t = ctx.transfers(&store, &named);
            let (report, text) = t.export(node, &by, !flags.contains("no-freeze")).await;
            // `--out -`: the package on stdout, the report on stderr.
            if out == "-" {
                if let Some(text) = text {
                    println!("{text}");
                }
                eprintln!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_default()
                );
            } else {
                if let Some(text) = text {
                    crate::write_private(out, &text)?;
                }
                print(&report);
            }
            Ok(if report.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        })
    };
    finish("export", run())
}

/// `stroma transfer …`.
pub fn command(args: &[String]) -> ExitCode {
    let run = || -> Result<ExitCode, String> {
        let sub = args
            .first()
            .map(String::as_str)
            .ok_or("a subcommand is required")?;
        let (_, named, flags) = parse(&args[1..])?;
        if sub == "keygen" {
            let out = named.get("out").ok_or("--out <file> is required")?;
            if std::path::Path::new(out).exists() {
                return Err(format!(
                    "{out} exists: kept (a key is never replaced by keygen)"
                ));
            }
            let (seed, key) = TransferKey::generate()?;
            crate::write_private(out, &seed)?;
            println!("{}", key.public_hex());
            return Ok(ExitCode::SUCCESS);
        }
        let ctx = Ctx::load(&named)?;
        if sub == "key" {
            let key = ctx.key.as_ref().ok_or("no [transfer] signing_key here")?;
            println!("{}", key.public_hex());
            return Ok(ExitCode::SUCCESS);
        }
        let runtime = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
        runtime.block_on(async {
            let store = PgStore::connect(ctx.config.database.url.expose())
                .await
                .map_err(|e| e.to_string())?;
            store.migrate().await.map_err(|e| e.to_string())?;
            let t = ctx.transfers(&store, &named);
            let package = || named.get("package").ok_or("--package <id> is required");
            let done = |r: Result<serde_json::Value, String>| match r {
                Ok(v) => {
                    print(&v);
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    print(&serde_json::json!({ "refused": e }));
                    ExitCode::from(1)
                }
            };
            Ok(match sub {
                "list" => {
                    print(&t.list().await?);
                    ExitCode::SUCCESS
                }
                "history" => done(t.history(package()?).await.map(serde_json::Value::from)),
                "receipt" => match t.receipt(package()?).await {
                    Ok(text) => {
                        match named.get("out") {
                            Some(out) => crate::write_private(out, &text)?,
                            None => println!("{text}"),
                        }
                        ExitCode::SUCCESS
                    }
                    Err(e) => done(Err(e)),
                },
                "close" => {
                    let file = named
                        .get("receipt")
                        .ok_or("--receipt <receipt.json> is required")?;
                    let text = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
                    done(t.close(&text).await)
                }
                "rollback" => done(t.rollback(package()?).await),
                "purge" => done(t.purge(package()?, flags.contains("now")).await),
                other => return Err(format!("unknown subcommand {other}")),
            })
        })
    };
    finish("transfer", run())
}

/// Whether a file is a transfer package (`stroma.package.v1`) rather than an import file.
pub fn is_package(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v.get("format").and_then(|f| f.as_str()).map(str::to_owned))
        .as_deref()
        == Some(stroma_daemon::transfer::PACKAGE_FORMAT)
}

/// `stroma import` of a package: checked, imported by the same path as an import file.
pub fn import_package(
    named: &HashMap<String, String>,
    apply: bool,
    text: &str,
) -> Result<ExitCode, String> {
    let ctx = Ctx::load(named)?;
    let operator = match named.get("as") {
        Some(u) => stroma_graph::UserId::parse(u).map_err(|e| format!("--as: {e}"))?,
        None => ctx.me.clone(),
    };
    let runtime = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let store = PgStore::connect(ctx.config.database.url.expose())
            .await
            .map_err(|e| e.to_string())?;
        store.migrate().await.map_err(|e| e.to_string())?;
        let importer = stroma_daemon::import::Importer {
            store: &store,
            matrix: &ctx.matrix,
            kinds: ctx.kinds.clone(),
            model: &ctx.model,
            registry: &ctx.registry,
            sealer: ctx.sealer.as_ref(),
            actor: stroma_graph::Actor::person(operator),
        };
        let t = ctx.transfers(&store, named);
        let report = t
            .import_package(
                &importer,
                text,
                named.get("under").map(String::as_str),
                apply,
            )
            .await;
        print(&report);
        Ok(if report.ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        })
    })
}
