// SPDX-License-Identifier: AGPL-3.0-or-later
//! `stroma tree | call | preview | kinds | whoami | can`: the HTTP API from a terminal.
//!
//! Signs in like a widget does: a Matrix access token (`STROMA_MATRIX_TOKEN` or
//! `--token-file`) asks the person's homeserver for an OpenID token, which
//! Stroma checks against that homeserver and exchanges for a session.
//! Every change goes through the same write path as any other entry.

use std::time::Duration;

use serde_json::{Value, json};

/// Options shared by the API commands.
#[derive(Debug, Default)]
pub struct Opts {
    pub api: String,
    pub homeserver: String,
    pub token: String,
    pub root: Option<String>,
}

pub const USAGE: &str = "       stroma [--api <url>] [--homeserver <url>] [--token-file <file>] tree [--root <node>]
       stroma … call <action> '<json input>'     stroma … preview <action> '<json input>'
       stroma … kinds     stroma … whoami
       stroma … can <user> <permission> <node>   (user: @id:server or a localpart of your server)
       api: STROMA_API_URL; homeserver: STROMA_HOMESERVER_URL; Matrix token: STROMA_MATRIX_TOKEN or --token-file";

/// Parses the options before and after the subcommand; returns (opts, positional args).
pub fn parse(args: &[String]) -> Result<(Opts, Vec<String>), String> {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let mut o = Opts {
        api: env("STROMA_API_URL").unwrap_or_default(),
        homeserver: env("STROMA_HOMESERVER_URL").unwrap_or_default(),
        token: env("STROMA_MATRIX_TOKEN").unwrap_or_default(),
        root: None,
    };
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match a.as_str() {
            "--api" => o.api = value("--api")?,
            "--homeserver" => o.homeserver = value("--homeserver")?,
            "--root" => o.root = Some(value("--root")?),
            "--token-file" => {
                let f = value("--token-file")?;
                o.token = std::fs::read_to_string(&f)
                    .map_err(|e| format!("cannot read {f}: {e}"))?
                    .trim()
                    .to_owned();
            }
            _ => rest.push(a.clone()),
        }
    }
    for (v, name) in [
        (&o.api, "--api / STROMA_API_URL"),
        (&o.homeserver, "--homeserver / STROMA_HOMESERVER_URL"),
        (&o.token, "STROMA_MATRIX_TOKEN / --token-file"),
    ] {
        if v.is_empty() {
            return Err(format!("{name} is required"));
        }
    }
    o.api = o.api.trim_end_matches('/').to_owned();
    o.homeserver = o.homeserver.trim_end_matches('/').to_owned();
    Ok((o, rest))
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

struct Client {
    http: reqwest::Client,
    api: String,
    session: String,
}

async fn send(req: reqwest::RequestBuilder) -> Result<(u16, Value), String> {
    let res = req.send().await.map_err(|e| e.to_string())?;
    let status = res.status().as_u16();
    Ok((status, res.json().await.unwrap_or(Value::Null)))
}

#[allow(deprecated)] // ring has no post-quantum key exchange; see stroma-matrix install_tls
async fn sign_in(o: &Opts) -> Result<Client, String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    let (s, who) = send(
        http.get(format!("{}/_matrix/client/v3/account/whoami", o.homeserver))
            .bearer_auth(&o.token),
    )
    .await?;
    let user = who["user_id"]
        .as_str()
        .filter(|_| s == 200)
        .ok_or(format!("whoami: {s} {who}"))?
        .to_owned();
    let (s, openid) = send(
        http.post(format!(
            "{}/_matrix/client/v3/user/{}/openid/request_token",
            o.homeserver,
            enc(&user)
        ))
        .bearer_auth(&o.token)
        .json(&json!({})),
    )
    .await?;
    if s != 200 {
        return Err(format!("openid: {s} {openid}"));
    }
    let (s, session) = send(
        http.post(format!("{}/_stroma/v0/login/openid", o.api))
            .json(&openid),
    )
    .await?;
    let token = session["token"]
        .as_str()
        .filter(|_| s == 200)
        .ok_or(format!("login: {s} {session}"))?
        .to_owned();
    Ok(Client {
        http,
        api: o.api.clone(),
        session: token,
    })
}

/// Runs an API command; returns the exit code.
pub async fn run(o: &Opts, args: &[String]) -> Result<i32, String> {
    let c = sign_in(o).await?;
    let get = |path: String| {
        c.http
            .get(format!("{}/_stroma/v0{path}", c.api))
            .bearer_auth(&c.session)
    };
    let post = |path: String, body: Value| {
        c.http
            .post(format!("{}/_stroma/v0{path}", c.api))
            .bearer_auth(&c.session)
            .json(&body)
    };
    let (status, body) = match args.first().map(String::as_str) {
        Some("whoami") => send(get("/whoami".into())).await?,
        Some("kinds") => send(get("/kinds".into())).await?,
        Some("tree") => {
            let mut nodes = Vec::new();
            let mut cursor: Option<String> = None;
            loop {
                let mut q = vec![("limit", "2000".to_owned())];
                if let Some(r) = &o.root {
                    q.push(("root", r.clone()));
                }
                if let Some(cur) = &cursor {
                    q.push(("cursor", cur.clone()));
                }
                let (s, page) = send(get("/tree".into()).query(&q)).await?;
                if s != 200 {
                    return Err(format!("tree: {s} {page}"));
                }
                nodes.extend(page["nodes"].as_array().cloned().unwrap_or_default());
                cursor = page["next_cursor"].as_str().map(str::to_owned);
                if cursor.is_none() {
                    break;
                }
            }
            for n in &nodes {
                let depth = n["depth"].as_u64().unwrap_or(0) as usize;
                let room = n["room_id"]
                    .as_str()
                    .map(|r| format!("  {r}"))
                    .unwrap_or_default();
                let archived = if n["archived_effective"] == true {
                    " [archived]"
                } else {
                    ""
                };
                println!(
                    "{}{} ({}) {}{}{}",
                    "  ".repeat(depth),
                    n["name"].as_str().unwrap_or(""),
                    n["kind"].as_str().unwrap_or(""),
                    n["id"].as_str().unwrap_or(""),
                    archived,
                    room
                );
            }
            return Ok(0);
        }
        Some("can") => {
            let (Some(user), Some(permission), Some(node)) =
                (args.get(1), args.get(2), args.get(3))
            else {
                return Err("usage: stroma can <user> <permission> <node>".into());
            };
            let q = [
                ("user", user.clone()),
                ("permission", permission.clone()),
                ("node", node.clone()),
            ];
            let (s, b) = send(get("/can".into()).query(&q)).await?;
            if s != 200 {
                return Err(format!("can: {s} {b}"));
            }
            let allowed = b["allowed"] == true;
            println!(
                "{}: {}
  path: {}",
                if allowed { "yes" } else { "no" },
                b["reason"].as_str().unwrap_or(""),
                b["path"]
                    .as_array()
                    .map(|p| p
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" < "))
                    .unwrap_or_default()
            );
            return Ok(if allowed { 0 } else { 1 });
        }
        Some(cmd @ ("call" | "preview")) => {
            let (Some(action), Some(input)) = (args.get(1), args.get(2)) else {
                return Err(format!("usage: stroma {cmd} <action> '<json input>'"));
            };
            let input: Value =
                serde_json::from_str(input).map_err(|e| format!("input is not JSON: {e}"))?;
            let path = if cmd == "call" { "actions" } else { "preview" };
            send(post(format!("/{path}/{action}"), input)).await?
        }
        _ => return Err(format!("unknown command\n{USAGE}")),
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&body).unwrap_or_default()
    );
    Ok(if (200..300).contains(&status) { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_come_before_or_after_the_command() {
        let args: Vec<String> = [
            "--api",
            "https://s.example/",
            "tree",
            "--root",
            "acme~ab12cd",
            "--homeserver",
            "https://hs.example",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        // SAFETY of the test: the token comes from the environment only when set.
        let parsed = parse(&args);
        if std::env::var("STROMA_MATRIX_TOKEN").is_err() {
            assert!(parsed.unwrap_err().contains("STROMA_MATRIX_TOKEN"));
        }
        assert_eq!(enc("@alice:example.org"), "%40alice%3Aexample.org");
    }
}
