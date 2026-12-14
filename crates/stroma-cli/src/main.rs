// SPDX-License-Identifier: AGPL-3.0-or-later
//! `stroma`: command-line tool (registration file, model tests, admin calls).
//!
//! - `stroma init --homeserver … --owner …`: the installation (secrets, registration, configuration,
//!   compose file; Synapse's `app_service_config_files`), `init.rs` (stroma-17).
//! - `stroma register`: writes the application-service registration file.
//! - `stroma init | nodes | search | grant | can | enable | approvals | calls | call …`: the HTTP API
//!   (`/_stroma/v1`, `api.rs`).
//! - `stroma install <capability.toml>`, `stroma rebuild`, `stroma import`: next to the daemon (`ops.rs`).
//! - `stroma authz compare | model`: the authorization model (`authz.rs`).

use std::{path::PathBuf, process::ExitCode};

mod api;
mod authz;
mod init;
mod ops;
mod register;
mod remote;
mod transfer;

use register::Registration;

const USAGE: &str = "usage: stroma [--version | --help]
       stroma register --server-name <name> --url <daemon-url>
                       [--id stroma] [--sender-localpart stroma] [--user-prefix stroma_]
                       [--as-token-file <file>] [--hs-token-file <file>] [--output <file>]
       tokens: STROMA_AS_TOKEN / STROMA_HS_TOKEN, else the token files";

fn api_command(args: &[String]) -> ExitCode {
    let (opts, rest) = match api::parse(args) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("stroma: {e}\n{}", api::USAGE);
            return ExitCode::from(2);
        }
    };
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("stroma: {e}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(api::run(&opts, &rest)) {
        Ok(0) => ExitCode::SUCCESS,
        Ok(_) => ExitCode::from(1),
        Err(e) => {
            eprintln!("stroma: {e}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => {
            println!("stroma {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        None | Some("--help" | "-h") => {
            println!(
                "{USAGE}\n{}\n{}\n{}\n{}\n{}\n{}",
                init::USAGE,
                api::USAGE,
                ops::USAGE,
                transfer::USAGE,
                remote::USAGE,
                authz::USAGE
            );
            println!("event namespace: {}", stroma_graph::ns::EVENT_NS);
            ExitCode::SUCCESS
        }
        Some("register") => match register_command(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("stroma register: {err}");
                ExitCode::from(2)
            }
        },
        Some("authz") => authz::command(&args[1..]),
        // The installation (stroma-17); `init <name>` without these options: the API command of before.
        Some("init") if init::is_installation(&args[1..]) => init::command(&args[1..]),
        Some("install") => ops::install(&args[1..]),
        Some("rebuild") => ops::rebuild(&args[1..]),
        Some("import") => ops::import(&args[1..]),
        Some("owner") => ops::owner(&args[1..]),
        Some("place") => ops::place(&args[1..]),
        Some("export") => transfer::export(&args[1..]),
        Some("transfer") => transfer::command(&args[1..]),
        Some("remote") => remote::command(&args[1..]),
        Some(_) => api_command(&args),
    }
}

fn token(env: &str, file: Option<&PathBuf>, name: &str) -> Result<String, String> {
    if let Some(v) = std::env::var(env).ok().filter(|v| !v.is_empty()) {
        return Ok(v);
    }
    let Some(path) = file else {
        return Err(format!(
            "{name}: set {env} or pass --{}-file",
            name.replace('_', "-")
        ));
    };
    std::fs::read_to_string(path)
        .map(|v| v.trim().to_owned())
        .map_err(|e| format!("cannot read {}: {e}", path.display()))
}

fn register_command(args: &[String]) -> Result<(), String> {
    let mut opts = std::collections::HashMap::new();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let known = [
            "--server-name",
            "--url",
            "--id",
            "--sender-localpart",
            "--user-prefix",
            "--as-token-file",
            "--hs-token-file",
            "--output",
        ];
        if !known.contains(&flag.as_str()) {
            return Err(format!("unknown option {flag}\n{USAGE}"));
        }
        let value = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
        opts.insert(flag.as_str(), value.clone());
    }
    let get = |k: &str, default: Option<&str>| {
        opts.get(k)
            .cloned()
            .or(default.map(str::to_owned))
            .ok_or_else(|| format!("{k} is required\n{USAGE}"))
    };
    let as_file = opts.get("--as-token-file").map(PathBuf::from);
    let hs_file = opts.get("--hs-token-file").map(PathBuf::from);
    let registration = Registration {
        id: get("--id", Some("stroma"))?,
        url: get("--url", None)?,
        server_name: get("--server-name", None)?,
        sender_localpart: get("--sender-localpart", Some("stroma"))?,
        user_prefix: get("--user-prefix", Some("stroma_"))?,
        as_token: token("STROMA_AS_TOKEN", as_file.as_ref(), "as_token")?,
        hs_token: token("STROMA_HS_TOKEN", hs_file.as_ref(), "hs_token")?,
    };
    let yaml = registration.to_yaml()?;
    match opts.get("--output") {
        None => print!("{yaml}"),
        Some(path) => write_private(path, &yaml)?,
    }
    Ok(())
}

/// Writes the file readable by its owner only (it holds both tokens).
fn write_private(path: &str, text: &str) -> Result<(), String> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("cannot write {path}: {e}"))?;
    file.write_all(text.as_bytes())
        .map_err(|e| format!("cannot write {path}: {e}"))
}
