// SPDX-License-Identifier: AGPL-3.0-or-later
//! `stroma init` (stroma-17): the installation in one gesture of the administrator.
//!
//! ```text
//! stroma init --homeserver https://matrix.acme.example --owner @lea:acme.example [--owner @tom:acme.example]
//!             [--synapse /etc/synapse/homeserver.yaml [--synapse-path /data/stroma-registration.yaml]]
//!             [--public-url https://stroma.acme.example] [--dir .] [--server-name acme.example]
//!             [--homeserver-internal http://synapse:8008] [--daemon-url http://stroma:8009]
//!             [--network <docker network of the homeserver>] [--image ghcr.io/organyzm/stroma:0.1.0]
//!             [--no-compose] [--force]
//! ```
//!
//! It writes, in `--dir`: `secrets/` (every secret of the instance, generated, readable by their
//! owner only), `stroma-registration.yaml` (the application service's registration), `stroma.toml`
//! (the configuration, with `[setup] owners`) and `compose.yaml` (Postgres and the daemon). With
//! `--synapse`, it adds the registration to Synapse's `app_service_config_files` (a copy of
//! `homeserver.yaml` is kept first); on the Conduit family (Conduit, conduwuit, continuwuity,
//! tuwunel), it prints the admin-room command to paste. Then `docker compose up -d`: at its first
//! start, Stroma asks each owner, in Element, to set the organisation up.
//!
//! An instance already configured (a `stroma.toml` in `--dir`) is never touched (`--force` to
//! write again, which makes new secrets).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::register::Registration;

pub const USAGE: &str = "       stroma init --homeserver <url> --owner <@user:server> [--owner …]
                   [--synapse <homeserver.yaml> [--synapse-path <path seen by Synapse>]]
                   [--public-url <https://…>] [--dir <dir>] [--server-name <name>]
                   [--homeserver-internal <url>] [--daemon-url <url>] [--network <docker network>]
                   [--image <image>] [--no-compose] [--force]
       (the installation: secrets, registration, stroma.toml, compose.yaml; one gesture of the administrator)";

/// The options of `stroma init`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InitOptions {
    pub homeserver: String,
    pub homeserver_internal: Option<String>,
    pub owners: Vec<String>,
    pub server_name: Option<String>,
    pub synapse: Option<PathBuf>,
    pub synapse_path: Option<String>,
    pub public_url: Option<String>,
    pub dir: PathBuf,
    pub daemon_url: Option<String>,
    pub network: Option<String>,
    pub image: Option<String>,
    pub compose: bool,
    pub force: bool,
}

/// Whether `stroma init`'s arguments are the installation (not the API command `init <name>` of before).
pub fn is_installation(args: &[String]) -> bool {
    args.iter()
        .any(|a| matches!(a.as_str(), "--homeserver" | "--owner" | "--synapse"))
}

pub fn parse(args: &[String]) -> Result<InitOptions, String> {
    let mut o = InitOptions {
        dir: PathBuf::from("."),
        compose: true,
        ..InitOptions::default()
    };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--homeserver" => o.homeserver = value()?,
            "--homeserver-internal" => o.homeserver_internal = Some(value()?),
            "--owner" => o.owners.push(value()?),
            "--server-name" => o.server_name = Some(value()?),
            "--synapse" => o.synapse = Some(PathBuf::from(value()?)),
            "--synapse-path" => o.synapse_path = Some(value()?),
            "--public-url" => o.public_url = Some(value()?.trim_end_matches('/').to_owned()),
            "--dir" => o.dir = PathBuf::from(value()?),
            "--daemon-url" => o.daemon_url = Some(value()?),
            "--network" => o.network = Some(value()?),
            "--image" => o.image = Some(value()?),
            "--no-compose" => o.compose = false,
            "--force" => o.force = true,
            other => return Err(format!("unknown option {other}")),
        }
    }
    if o.homeserver.is_empty() {
        return Err("--homeserver is required (where your homeserver's client API answers)".into());
    }
    for u in [
        Some(&o.homeserver),
        o.homeserver_internal.as_ref(),
        o.public_url.as_ref(),
        o.daemon_url.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        if !(u.starts_with("http://") || u.starts_with("https://")) {
            return Err(format!("{u}: an http(s) URL"));
        }
    }
    if o.owners.is_empty() {
        return Err("--owner is required: who will own the organisation (a Matrix ID, repeat it for several)".into());
    }
    for w in &o.owners {
        stroma_graph::UserId::parse(w).map_err(|e| format!("--owner {w}: {e}"))?;
    }
    if o.synapse_path.is_some() && o.synapse.is_none() {
        return Err("--synapse-path goes with --synapse".into());
    }
    Ok(o)
}

/// The homeserver software, as its federation version endpoint names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Homeserver {
    Synapse,
    /// Conduit itself: `@conduit:<server>: register-appservice`.
    Conduit,
    /// conduwuit, continuwuity, tuwunel: `!admin appservices register`.
    ConduitFork(String),
    Dendrite,
    Other(String),
    Unknown,
}

impl Homeserver {
    pub fn from_name(name: &str) -> Self {
        let n = name.to_lowercase();
        if n.contains("synapse") {
            Self::Synapse
        } else if n.contains("conduwuit") || n.contains("continuwuity") || n.contains("tuwunel") {
            Self::ConduitFork(name.to_owned())
        } else if n.contains("conduit") {
            Self::Conduit
        } else if n.contains("dendrite") {
            Self::Dendrite
        } else {
            Self::Other(name.to_owned())
        }
    }
}

async fn detect(homeserver: &str) -> Homeserver {
    let url = format!(
        "{}/_matrix/federation/v1/version",
        homeserver.trim_end_matches('/')
    );
    let Ok(client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build()
    else {
        return Homeserver::Unknown;
    };
    match client.get(&url).send().await {
        Ok(r) => match r.json::<serde_json::Value>().await {
            Ok(v) => v
                .pointer("/server/name")
                .and_then(serde_json::Value::as_str)
                .map_or(Homeserver::Unknown, Homeserver::from_name),
            Err(_) => Homeserver::Unknown,
        },
        Err(_) => Homeserver::Unknown,
    }
}

/// 64 hexadecimal characters of the system's randomness (two v4 UUIDs).
fn random_hex(bytes: usize) -> String {
    let mut out = String::new();
    while out.len() < bytes * 2 {
        out.push_str(&uuid::Uuid::new_v4().simple().to_string());
    }
    out.truncate(bytes * 2);
    out
}

/// A code to type on the verification page: 20 characters, no ambiguous ones.
fn random_code() -> String {
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let hex = random_hex(20);
    hex.as_bytes()
        .chunks(2)
        .map(|c| {
            let v = u8::from_str_radix(std::str::from_utf8(c).unwrap_or("00"), 16).unwrap_or(0);
            ALPHABET[usize::from(v) % ALPHABET.len()] as char
        })
        .collect()
}

fn write_file(path: &Path, text: &str, private: bool) -> Result<(), String> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(if private { 0o600 } else { 0o644 });
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut f = options
        .open(path)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    f.write_all(text.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Adds `path` to Synapse's `app_service_config_files` (a YAML document as text: comments kept).
/// `None`: already there.
pub fn add_app_service(yaml: &str, path: &str) -> Option<String> {
    let key = "app_service_config_files:";
    let lines: Vec<&str> = yaml.lines().collect();
    let Some(i) = lines.iter().position(|l| l.starts_with(key)) else {
        let mut out = yaml.to_owned();
        if !out.ends_with('\n') {
            out.push('\n');
        }
        let _ = write!(out, "\n# Stroma (stroma init)\n{key}\n  - {path}\n");
        return Some(out);
    };
    let rest = lines[i][key.len()..].trim();
    if rest.starts_with('[') {
        // An inline list: [a, b]
        let inner = rest.trim_start_matches('[').trim_end_matches(']').trim();
        if inner
            .split(',')
            .any(|x| x.trim().trim_matches('"').trim_matches('\'') == path)
        {
            return None;
        }
        let list = if inner.is_empty() {
            path.to_owned()
        } else {
            format!("{inner}, {path}")
        };
        let mut out: Vec<String> = lines.iter().map(|l| (*l).to_owned()).collect();
        out[i] = format!("{key} [{list}]");
        return Some(out.join("\n") + "\n");
    }
    // A block list below the key.
    let mut j = i + 1;
    while j < lines.len() {
        let l = lines[j];
        let t = l.trim_start();
        if t.starts_with("- ") || t == "-" {
            if t.trim_start_matches('-')
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                == path
            {
                return None;
            }
            j += 1;
        } else if t.is_empty() || t.starts_with('#') {
            j += 1;
        } else {
            break;
        }
    }
    // Insert after the last item (before trailing blank or comment lines).
    let mut at = j;
    while at > i + 1 && {
        let t = lines[at - 1].trim_start();
        t.is_empty() || t.starts_with('#')
    } {
        at -= 1;
    }
    let mut out: Vec<String> = lines.iter().map(|l| (*l).to_owned()).collect();
    out.insert(at, format!("  - {path}"));
    Some(out.join("\n") + "\n")
}

/// The configuration `stroma init` writes.
pub fn config_toml(o: &InitOptions, server_name: &str, secrets_dir: &str) -> String {
    let hs = o
        .homeserver_internal
        .clone()
        .unwrap_or_else(|| o.homeserver.trim_end_matches('/').to_owned());
    let owners = o
        .owners
        .iter()
        .map(|w| format!("\"{w}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let store = if o.compose {
        "/var/lib/stroma/requests".to_owned()
    } else {
        o.dir.join("requests").display().to_string()
    };
    let mut t = format!(
        "# Stroma's configuration, written by stroma init (every key: deploy/stroma.example.toml).\n\
         [http]\nbind = \"0.0.0.0:8009\"\n\n\
         [matrix]\nhomeserver_url = \"{hs}\"   # where the daemon reaches the homeserver\n\
         server_name = \"{server_name}\"\n\
         as_token_file = \"{secrets_dir}/as_token\"\nhs_token_file = \"{secrets_dir}/hs_token\"\n\n\
         [database]\nurl_file = \"{secrets_dir}/database_url\"\n\n"
    );
    if o.homeserver_internal.is_some() {
        let _ = write!(
            t,
            "[openid.servers]   # people's OpenID tokens are checked there (a private homeserver)\n\"{server_name}\" = \"{hs}\"\n\n"
        );
    }
    match &o.public_url {
        Some(u) => {
            let _ = write!(
                t,
                "[api]\npublic_url = \"{u}\"   # where browsers reach /_stroma/ (widgets, the verification page)\n\n"
            );
        }
        None => t.push_str(
            "# [api]\n# public_url = \"https://stroma.example.org\"   # needed for widgets, MCP and the verification page\n\n",
        ),
    }
    let _ = write!(
        t,
        "[requests]   # Stroma's device: the command centers, Impulse, the approvals\nenabled = true\n\
         store_path = \"{store}\"\nverify_code_file = \"{secrets_dir}/verify_code\"\n\n\
         [capabilities]\nsecrets_key_file = \"{secrets_dir}/capabilities_key\"\n\n\
         [setup]   # the owners: at the first start, Stroma asks them in Element to set the organisation up\n\
         owners = [{owners}]\n"
    );
    t
}

/// The daemon's user in the image.
pub const IMAGE_UID: u32 = 10001;

/// Who the daemon runs as: the administrator who ran `stroma init` (`Some((uid, gid))`), or the
/// image's user when it was root (`None`: the files were given to it).
fn owner_of(dir: &Path) -> Option<(u32, u32)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(dir).ok()?;
        (m.uid() != 0).then_some((m.uid(), m.gid()))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

/// Gives `path` (recursively) to the image's user: `stroma init` ran as root.
fn give_to_image(path: &Path) {
    #[cfg(unix)]
    {
        let _ = std::os::unix::fs::chown(path, Some(IMAGE_UID), Some(IMAGE_UID));
        if let Ok(rd) = std::fs::read_dir(path) {
            for e in rd.flatten() {
                give_to_image(&e.path());
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// The compose file: Postgres and the daemon, running as `user` when it is not the image's.
pub fn compose_yaml_as(o: &InitOptions, user: Option<(u32, u32)>) -> String {
    let image = o
        .image
        .clone()
        .unwrap_or_else(|| format!("ghcr.io/organyzm/stroma:{}", env!("CARGO_PKG_VERSION")));
    let mut t = format!(
        "# Written by stroma init: Postgres and Stroma. Start it with: docker compose up -d\n\
         name: stroma\n\n\
         services:\n  postgres:\n    image: postgres:18-alpine\n    environment:\n      POSTGRES_USER: stroma\n\
         \u{20}     POSTGRES_DB: stroma\n      POSTGRES_PASSWORD_FILE: /run/secrets/postgres_password\n\
         \u{20}   secrets: [postgres_password]\n    volumes: [stroma-db:/var/lib/postgresql]\n    restart: unless-stopped\n\n\
         \u{20} stroma:\n    image: {image}\n    command: [\"--config\", \"/config/stroma.toml\"]\n    volumes:\n\
         \u{20}     - ./stroma.toml:/config/stroma.toml:ro\n      - ./secrets:/config/secrets:ro\n\
         \u{20}     - ./state:/var/lib/stroma   # Stroma's device (keep it, back it up)\n\
         \u{20}   ports: [\"127.0.0.1:8009:8009\"]     # the homeserver and your reverse proxy reach it here\n\
         \u{20}   depends_on: [postgres]\n    restart: unless-stopped\n"
    );
    if let Some((uid, gid)) = user {
        let _ = writeln!(
            t,
            "    user: \"{uid}:{gid}\"   # who ran stroma init: it owns secrets/ and state/"
        );
    }
    if let Some(n) = &o.network {
        let _ = writeln!(t, "    networks: [default, homeserver]");
        let _ = write!(
            t,
            "\nnetworks:\n  homeserver:\n    external: true\n    name: {n}   # the homeserver's network: it reaches http://stroma:8009\n"
        );
    }
    t.push_str(
        "\nsecrets:\n  postgres_password:\n    file: ./secrets/postgres_password\n\nvolumes:\n  stroma-db:\n",
    );
    t
}

/// What the administrator pastes in the admin room of a Conduit-family homeserver.
pub fn conduit_message(hs: &Homeserver, server_name: &str, registration: &str) -> String {
    let command = match hs {
        Homeserver::Conduit => format!("@conduit:{server_name}: register-appservice"),
        _ => "!admin appservices register".to_owned(),
    };
    format!(
        "{command}\n```yaml\n{}```",
        registration.trim_end().to_owned() + "\n"
    )
}

async fn run(o: InitOptions) -> Result<String, String> {
    let dir = &o.dir;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let config_path = dir.join("stroma.toml");
    if config_path.exists() && !o.force {
        return Err(format!(
            "{} exists: this instance is already configured, stroma init does not touch it (--force writes everything again, with new secrets)",
            config_path.display()
        ));
    }
    let server_name = match &o.server_name {
        Some(s) => s.clone(),
        None => stroma_graph::UserId::parse(&o.owners[0])
            .map(|u| u.server_name().to_owned())
            .map_err(|e| e.to_string())?,
    };
    let hs = if o.synapse.is_some() {
        Homeserver::Synapse
    } else {
        detect(o.homeserver_internal.as_deref().unwrap_or(&o.homeserver)).await
    };
    if hs == Homeserver::Dendrite {
        return Err("Dendrite does not support room version 12: Stroma cannot run on it".into());
    }
    // Secrets.
    let secrets = dir.join("secrets");
    std::fs::create_dir_all(&secrets).map_err(|e| format!("{}: {e}", secrets.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&secrets, std::fs::Permissions::from_mode(0o700));
    }
    let as_token = random_hex(32);
    let hs_token = random_hex(32);
    let pg = random_hex(24);
    for (name, value) in [
        ("as_token", as_token.clone()),
        ("hs_token", hs_token.clone()),
        ("postgres_password", pg.clone()),
        (
            "database_url",
            format!("postgres://stroma:{pg}@postgres:5432/stroma"),
        ),
        ("capabilities_key", random_hex(32)),
        ("verify_code", random_code()),
    ] {
        write_file(&secrets.join(name), &format!("{value}\n"), true)?;
    }
    // The registration.
    let daemon_url = o.daemon_url.clone().unwrap_or_else(|| {
        if o.compose {
            "http://stroma:8009".to_owned()
        } else {
            "http://127.0.0.1:8009".to_owned()
        }
    });
    let registration = Registration {
        id: "stroma".into(),
        url: daemon_url.clone(),
        server_name: server_name.clone(),
        sender_localpart: "stroma".into(),
        user_prefix: "stroma_".into(),
        as_token,
        hs_token,
    }
    .to_yaml()?;
    let reg_path = dir.join("stroma-registration.yaml");
    write_file(&reg_path, &registration, true)?;
    let secrets_dir = if o.compose {
        "/config/secrets".to_owned()
    } else {
        std::fs::canonicalize(&secrets)
            .unwrap_or(secrets.clone())
            .display()
            .to_string()
    };
    write_file(
        &config_path,
        &config_toml(&o, &server_name, &secrets_dir),
        false,
    )?;
    let state = dir.join("state");
    std::fs::create_dir_all(&state).map_err(|e| format!("{}: {e}", state.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700));
    }
    let user = owner_of(&secrets);
    if user.is_none() {
        // Run as root: the daemon (the image's user) reads the secrets and writes its state.
        give_to_image(&secrets);
        give_to_image(&state);
    }
    if o.compose {
        write_file(&dir.join("compose.yaml"), &compose_yaml_as(&o, user), false)?;
    }
    let mut report = format!(
        "Stroma is ready to start, for {server_name} (homeserver: {}).\nWritten in {}: secrets/ (private), stroma-registration.yaml, stroma.toml{}.\n",
        match &hs {
            Homeserver::Synapse => "Synapse".to_owned(),
            Homeserver::Conduit => "Conduit".to_owned(),
            Homeserver::ConduitFork(n) | Homeserver::Other(n) => n.clone(),
            Homeserver::Dendrite => "Dendrite".to_owned(),
            Homeserver::Unknown => "not reached".to_owned(),
        },
        dir.display(),
        if o.compose { ", compose.yaml" } else { "" }
    );
    // The homeserver loads the registration.
    match (&o.synapse, &hs) {
        (Some(hy), _) => {
            let text = std::fs::read_to_string(hy).map_err(|e| format!("{}: {e}", hy.display()))?;
            let copy = hy
                .parent()
                .unwrap_or(Path::new("."))
                .join("stroma-registration.yaml");
            let seen = o.synapse_path.clone().unwrap_or_else(|| {
                std::fs::canonicalize(hy.parent().unwrap_or(Path::new(".")))
                    .map(|p| p.join("stroma-registration.yaml"))
                    .unwrap_or(copy.clone())
                    .display()
                    .to_string()
            });
            write_file(&copy, &registration, true)?;
            #[cfg(unix)]
            {
                // Synapse reads it as the owner of homeserver.yaml.
                use std::os::unix::fs::MetadataExt;
                if let Ok(m) = std::fs::metadata(hy) {
                    let _ = std::os::unix::fs::chown(&copy, Some(m.uid()), Some(m.gid()));
                }
            }
            match add_app_service(&text, &seen) {
                Some(new) => {
                    let unix = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs());
                    let backup = hy.with_extension(format!("yaml.stroma-backup-{unix}"));
                    std::fs::copy(hy, &backup)
                        .map_err(|e| format!("cannot keep a copy of {}: {e}", hy.display()))?;
                    std::fs::write(hy, new).map_err(|e| format!("{}: {e}", hy.display()))?;
                    let _ = writeln!(
                        report,
                        "Synapse: {} now loads {seen} (copy of before: {}). Restart Synapse.",
                        hy.display(),
                        backup.display()
                    );
                }
                None => {
                    let _ = writeln!(report, "Synapse: {} already loads {seen}.", hy.display());
                }
            }
        }
        (None, Homeserver::Conduit | Homeserver::ConduitFork(_)) => {
            let _ = write!(
                report,
                "\nIn the admin room of your homeserver, send this message (one gesture):\n\n{}\n\n",
                conduit_message(&hs, &server_name, &registration)
            );
        }
        _ => {
            let _ = writeln!(
                report,
                "Your homeserver must load stroma-registration.yaml (Synapse: stroma init --synapse <homeserver.yaml> does it; see docs/install.md)."
            );
        }
    }
    let _ = write!(
        report,
        "\nNext: {}\nAt its first start, Stroma opens for each owner ({}) a command center and a room \"Impulse\", asks them to verify it, and asks them in Impulse the name of the organisation and the kinds of its spaces; one owner approves, with a poll. The administrator has nothing else to do.\nThe verification page's code is in secrets/verify_code.\n",
        if o.compose {
            "docker compose up -d   (then route /_stroma/ on your public host to 127.0.0.1:8009)"
        } else {
            "stroma-daemon --config stroma.toml"
        },
        o.owners.join(", ")
    );
    Ok(report)
}

/// `stroma init` (the installation).
pub fn command(args: &[String]) -> ExitCode {
    let o = match parse(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("stroma init: {e}\nusage:\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("stroma init: {e}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(o)) {
        Ok(report) => {
            print!("{report}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("stroma init: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn options_and_the_api_command_of_before() {
        assert!(!is_installation(&args("Acme --kind organization")));
        assert!(is_installation(&args(
            "--homeserver https://m.example --owner @a:example"
        )));
        let o = parse(&args(
            "--homeserver https://m.example --owner @a:example --owner @b:other.example",
        ))
        .unwrap();
        assert_eq!(o.owners.len(), 2);
        assert!(o.compose);
        assert!(
            parse(&args("--homeserver https://m.example"))
                .unwrap_err()
                .contains("--owner")
        );
        assert!(
            parse(&args("--owner @a:example"))
                .unwrap_err()
                .contains("--homeserver")
        );
        assert!(parse(&args("--homeserver https://m.example --owner lea")).is_err());
        assert!(parse(&args("--homeserver m.example --owner @a:example")).is_err());
    }

    #[test]
    fn synapse_gets_the_registration_once() {
        let path = "/data/stroma-registration.yaml";
        let none = "server_name: acme.example\nlisteners: []";
        let out = add_app_service(none, path).unwrap();
        assert!(
            out.contains("app_service_config_files:\n  - /data/stroma-registration.yaml\n"),
            "{out}"
        );
        assert!(add_app_service(&out, path).is_none());
        let block = "a: 1\napp_service_config_files:\n  - /data/bridge.yaml\n\n# end\nb: 2\n";
        let out = add_app_service(block, path).unwrap();
        assert!(
            out.contains(
                "  - /data/bridge.yaml\n  - /data/stroma-registration.yaml\n\n# end\nb: 2"
            ),
            "{out}"
        );
        let inline = "app_service_config_files: [/data/bridge.yaml]\n";
        let out = add_app_service(inline, path).unwrap();
        assert_eq!(
            out,
            "app_service_config_files: [/data/bridge.yaml, /data/stroma-registration.yaml]\n"
        );
        assert!(add_app_service(&out, path).is_none());
    }

    #[test]
    fn homeservers_by_name() {
        assert_eq!(Homeserver::from_name("Synapse"), Homeserver::Synapse);
        assert_eq!(Homeserver::from_name("Conduit"), Homeserver::Conduit);
        assert!(matches!(
            Homeserver::from_name("conduwuit"),
            Homeserver::ConduitFork(_)
        ));
        assert!(matches!(
            Homeserver::from_name("Tuwunel"),
            Homeserver::ConduitFork(_)
        ));
        let m = conduit_message(
            &Homeserver::ConduitFork("tuwunel".into()),
            "acme.example",
            "id: stroma\n",
        );
        assert!(
            m.starts_with("!admin appservices register\n```yaml\nid: stroma\n```"),
            "{m}"
        );
        let m = conduit_message(&Homeserver::Conduit, "acme.example", "id: stroma\n");
        assert!(
            m.starts_with("@conduit:acme.example: register-appservice"),
            "{m}"
        );
    }

    #[test]
    fn the_configuration_parses_and_names_the_owners() {
        let o = parse(&args("--homeserver https://matrix.acme.example --owner @lea:acme.example --public-url https://stroma.acme.example")).unwrap();
        let t = config_toml(&o, "acme.example", "/config/secrets");
        let v: toml::Value = toml::from_str(&t).unwrap();
        assert_eq!(v["setup"]["owners"][0].as_str(), Some("@lea:acme.example"));
        assert_eq!(v["requests"]["enabled"].as_bool(), Some(true));
        assert_eq!(
            v["api"]["public_url"].as_str(),
            Some("https://stroma.acme.example")
        );
        assert!(v.get("openid").is_none());
        let o2 = InitOptions {
            homeserver_internal: Some("http://synapse:8008".into()),
            ..o.clone()
        };
        let v: toml::Value =
            toml::from_str(&config_toml(&o2, "acme.test", "/config/secrets")).unwrap();
        assert_eq!(
            v["openid"]["servers"]["acme.test"].as_str(),
            Some("http://synapse:8008")
        );
        assert_eq!(
            v["matrix"]["homeserver_url"].as_str(),
            Some("http://synapse:8008")
        );
        let c = compose_yaml_as(&o, None);
        assert!(c.contains("./state:/var/lib/stroma") && c.contains("postgres:18-alpine"));
        assert!(!c.contains("user:"));
        let c = compose_yaml_as(&o, Some((1000, 1000)));
        assert!(c.contains("user: \"1000:1000\""), "{c}");
        let n = InitOptions {
            network: Some("acme".into()),
            ..o.clone()
        };
        let c = compose_yaml_as(&n, None);
        assert!(
            c.contains("external: true") && c.contains("name: acme"),
            "{c}"
        );
        assert_eq!(random_code().len(), 20);
        assert_eq!(random_hex(32).len(), 64);
    }
}
