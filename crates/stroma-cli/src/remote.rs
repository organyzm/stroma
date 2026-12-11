// SPDX-License-Identifier: AGPL-3.0-or-later
//! Remote nodes (stroma-13 part B, docs/remote.md), next to the daemon (no sign-in), each side driven by its operator
//! for a person (`--as`):
//!
//! - `stroma remote servers --node <root> [--add <server> --key <hex> | --remove <server>] [--as <@owner>]`
//! - `stroma remote offer --parent <ref> --server <name> --as <@owner> [--node <child key>] [--ttl <secs>] [--out <file>]`
//! - `stroma remote accept --offer <file|-> --as <@person> (--name <n> --kind <k> | --node <ref>) [--trust <key>]`
//! - `stroma remote list`, `stroma remote sync`, `stroma remote unlink --link <id> --as <@owner>`

use std::collections::HashMap;
use std::io::Read;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use stroma_daemon::remote::{HttpPeer, Placement, Remote, ServersEdit};
use stroma_store::PgStore;

use crate::transfer::{Ctx, parse};

pub const USAGE: &str = "       stroma remote servers --config <daemon.toml> --node <root> [--add <server> --key <hex> | --remove <server>] [--as <@owner>]
       stroma remote offer --config <daemon.toml> --parent <ref> --server <name> --as <@owner> [--node <child key>] [--ttl <secs>] [--out <file>]
       stroma remote accept --config <daemon.toml> --offer <file | -> --as <@person> (--name <name> --kind <kind> | --node <ref>) [--trust <key>]
       stroma remote list|sync --config <daemon.toml>
       stroma remote unlink --config <daemon.toml> --link <id> --as <@owner>";

fn print(v: &serde_json::Value) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

fn remote(ctx: &Ctx, store: PgStore, named: &HashMap<String, String>) -> Result<Remote, String> {
    let mut trusted = ctx.config.transfer.trusted_keys.clone();
    if let Some(t) = named.get("trust") {
        trusted.extend(
            t.split(',')
                .map(|k| k.trim().to_ascii_lowercase())
                .filter(|k| !k.is_empty()),
        );
    }
    let key = match &ctx.config.transfer.signing_key {
        Some(s) => Some(Arc::new(
            stroma_daemon::transfer::TransferKey::from_seed_hex(s.expose())?,
        )),
        None => None,
    };
    Ok(Remote {
        store,
        matrix: Arc::new(ctx.matrix.clone()),
        model: Arc::new(ctx.model.clone()),
        kinds: ctx.kinds.clone(),
        key,
        trusted,
        server_name: ctx.config.matrix.server_name.clone(),
        public_url: ctx.config.api.public_url.clone(),
        settings: ctx.config.remote,
        peer: Arc::new(HttpPeer::new(Duration::from_secs(
            ctx.config.remote.timeout_secs,
        ))?),
    })
}

fn person(
    named: &HashMap<String, String>,
    required: bool,
    me: &stroma_graph::UserId,
) -> Result<stroma_graph::UserId, String> {
    match named.get("as") {
        Some(u) => stroma_graph::UserId::parse(u).map_err(|e| format!("--as: {e}")),
        None if required => Err("--as <@person:server> is required".into()),
        None => Ok(me.clone()),
    }
}

/// `stroma remote …`.
pub fn command(args: &[String]) -> ExitCode {
    let run = || -> Result<ExitCode, String> {
        let sub = args
            .first()
            .map(String::as_str)
            .ok_or("a subcommand is required")?;
        let (_, named, _) = parse(&args[1..])?;
        let ctx = Ctx::load(&named)?;
        let runtime = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
        runtime.block_on(async {
            let store = PgStore::connect(ctx.config.database.url.expose())
                .await
                .map_err(|e| e.to_string())?;
            store.migrate().await.map_err(|e| e.to_string())?;
            let r = remote(&ctx, store, &named)?;
            let done = |res: Result<serde_json::Value, String>| match res {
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
                "servers" => {
                    let node = named.get("node").ok_or("--node <root> is required")?;
                    let edit = match (named.get("add"), named.get("remove")) {
                        (Some(s), None) => ServersEdit::Add {
                            server: s.clone(),
                            key: named
                                .get("key")
                                .ok_or("--add needs --key <the server's transfer key>")?
                                .clone(),
                        },
                        (None, Some(s)) => ServersEdit::Remove { server: s.clone() },
                        (None, None) => ServersEdit::None,
                        (Some(_), Some(_)) => return Err("--add or --remove, not both".into()),
                    };
                    let by = person(&named, edit != ServersEdit::None, &ctx.me)?;
                    done(r.servers(node, &by, edit).await)
                }
                "offer" => {
                    let parent = named.get("parent").ok_or("--parent <ref> is required")?;
                    let server = named.get("server").ok_or("--server <name> is required")?;
                    let by = person(&named, true, &ctx.me)?;
                    let ttl = match named.get("ttl") {
                        Some(t) => t.parse::<u64>().map_err(|_| "--ttl <seconds>")?,
                        None => 3600,
                    };
                    match r
                        .offer(
                            parent,
                            server,
                            &by,
                            named.get("node").map(String::as_str),
                            ttl,
                        )
                        .await
                    {
                        Ok(doc) => {
                            let text = serde_json::to_string(&doc).unwrap_or_default();
                            match named.get("out").map(String::as_str) {
                                Some(out) if out != "-" => {
                                    crate::write_private(out, &text)?;
                                    print(&serde_json::json!({ "offer": doc["id"], "out": out }));
                                }
                                _ => println!("{text}"),
                            }
                            ExitCode::SUCCESS
                        }
                        Err(e) => done(Err(e)),
                    }
                }
                "accept" => {
                    let file = named.get("offer").ok_or("--offer <file | -> is required")?;
                    let text = if file == "-" {
                        let mut s = String::new();
                        std::io::stdin()
                            .read_to_string(&mut s)
                            .map_err(|e| e.to_string())?;
                        s
                    } else {
                        std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?
                    };
                    let by = person(&named, true, &ctx.me)?;
                    let placement = match (named.get("node"), named.get("name"), named.get("kind"))
                    {
                        (Some(n), None, None) => Placement::Move { node: n.clone() },
                        (None, Some(name), Some(kind)) => Placement::Create {
                            name: name.clone(),
                            kind: kind.clone(),
                        },
                        _ => {
                            return Err(
                                "--name <name> --kind <kind> (create) or --node <ref> (move)"
                                    .into(),
                            );
                        }
                    };
                    let v = r.accept(&text, &by, &placement).await;
                    print(&v);
                    if v.get("status").and_then(serde_json::Value::as_str) == Some("done") {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                "list" => done(r.list().await),
                "sync" => done(r.sync_once().await),
                "unlink" => {
                    let link = named.get("link").ok_or("--link <id> is required")?;
                    let by = person(&named, true, &ctx.me)?;
                    done(r.unlink(link, &by).await)
                }
                other => return Err(format!("unknown subcommand {other}")),
            })
        })
    };
    match run() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("stroma remote: {e}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}
