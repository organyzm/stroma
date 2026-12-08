// SPDX-License-Identifier: AGPL-3.0-or-later
//! The HTTP API (`/_stroma/v1`) from a terminal: the organisation, its
//! spaces, capabilities, rights, approvals and journal, and the generic call of
//! any action of the catalog.
//!
//! Signs in like a widget does: a Matrix access token (`STROMA_MATRIX_TOKEN` or
//! `--token-file`) asks the person's homeserver for an OpenID token, which
//! Stroma checks against that homeserver and exchanges for a session.
//! Every change goes through the same write path as any other entry.

use std::time::Duration;

use serde_json::{Map, Value, json};

/// Options shared by the API commands.
#[derive(Debug, Default)]
pub struct Opts {
    pub api: String,
    pub homeserver: String,
    pub token: String,
    /// `--name value` options after the command (`--root`, `--kind`…).
    pub flags: Map<String, Value>,
}

pub const USAGE: &str = "       stroma [--api <url>] [--homeserver <url>] [--token-file <file>] <command>
         whoami | kinds | actions [<action>] | tree [--root <node>]
         init <name> [--kind organization] [--visibility private|internal|public]
         nodes get <node> | create <name> --kind <k> [--parent <node>] | rename <node> <name>
               move <node> --to <node> [--from <node>] [--dry-run] | set-kind <node> <kind>
               archive <node> | restore <node> | search <words> [--root <node>] [--kind <k>]
         search <words> [--root <node>] [--kind <k>]
         grant <node> <user> <role> | revoke <node> <user>
         can <user> <permission> <node>        (user: @id:server or a localpart of your server)
         capabilities [<node>] | enable <node> <capability> [--instance <i>] [--settings '<json>']
               [--account-file <file.json>] | disable <node> <capability> [--instance <i>]
         approvals [<call>] | calls [<call>] [--limit <n>]
         delegate <agent> <node> <action>… [--until <date> | --duration <d>] [--note <text>]
               (held until you confirm it from your device) | delegate list [--all]
               delegate revoke <dlg_id | @agent>
         call <action> '<json input>' | call <action> key=value…   (any action of the catalog)
         preview <action> '<json input>' | preview <action> key=value…
       api: STROMA_API_URL; homeserver: STROMA_HOMESERVER_URL; Matrix token: STROMA_MATRIX_TOKEN or --token-file";

/// Options that take no value.
const SWITCHES: [&str; 3] = ["--dry-run", "--archived", "--all"];

/// Parses the options before and after the subcommand; returns (opts, positional args).
pub fn parse(args: &[String]) -> Result<(Opts, Vec<String>), String> {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let mut o = Opts {
        api: env("STROMA_API_URL").unwrap_or_default(),
        homeserver: env("STROMA_HOMESERVER_URL").unwrap_or_default(),
        token: env("STROMA_MATRIX_TOKEN").unwrap_or_default(),
        flags: Map::new(),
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
            "--token-file" => {
                let f = value("--token-file")?;
                o.token = std::fs::read_to_string(&f)
                    .map_err(|e| format!("cannot read {f}: {e}"))?
                    .trim()
                    .to_owned();
            }
            s if SWITCHES.contains(&s) => {
                o.flags
                    .insert(s.trim_start_matches('-').to_owned(), json!(true));
            }
            s if s.starts_with("--") && s.len() > 2 => {
                let v = value(s)?;
                o.flags
                    .insert(s.trim_start_matches('-').to_owned(), json!(v));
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
    o.api = api_base(&o.api);
    o.homeserver = o.homeserver.trim_end_matches('/').to_owned();
    Ok((o, rest))
}

/// The API's base URL: as given when it names a version (`…/_stroma/v1`), else the origin + `/_stroma/v1`.
pub fn api_base(api: &str) -> String {
    let a = api.trim_end_matches('/');
    let versioned = a
        .rsplit_once("/_stroma/v")
        .is_some_and(|(_, v)| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()));
    if versioned {
        a.to_owned()
    } else {
        format!("{a}/_stroma/v1")
    }
}

pub fn enc(s: &str) -> String {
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

/// An action's input: one JSON object, or `key=value` words (a value that reads as JSON is taken as such:
/// numbers, `true`, objects, `"quoted"` strings; anything else is a string).
pub fn input_of(words: &[String]) -> Result<Value, String> {
    if let [one] = words
        && one.trim_start().starts_with('{')
    {
        return serde_json::from_str(one).map_err(|e| format!("input is not JSON: {e}"));
    }
    let mut m = Map::new();
    for w in words {
        let (k, v) = w
            .split_once('=')
            .ok_or_else(|| format!("{w}: expected key=value (or one JSON object)"))?;
        let v = serde_json::from_str::<Value>(v).unwrap_or_else(|_| Value::String(v.to_owned()));
        m.insert(k.to_owned(), v);
    }
    Ok(Value::Object(m))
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
    let (s, mut openid) = send(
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
    openid["user_id"] = json!(user);
    let (s, session) = send(http.post(format!("{}/login/openid", o.api)).json(&openid)).await?;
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

impl Client {
    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<(u16, Value), String> {
        send(
            self.http
                .get(format!("{}{path}", self.api))
                .bearer_auth(&self.session)
                .query(query),
        )
        .await
    }

    async fn post(&self, path: &str, body: &Value) -> Result<(u16, Value), String> {
        send(
            self.http
                .post(format!("{}{path}", self.api))
                .bearer_auth(&self.session)
                .json(body),
        )
        .await
    }

    async fn call(&self, action: &str, input: Value) -> Result<(u16, Value), String> {
        self.post(&format!("/actions/{}", enc(action)), &input)
            .await
    }
}

fn flag(o: &Opts, name: &str) -> Option<String> {
    o.flags.get(name).and_then(Value::as_str).map(str::to_owned)
}

fn need<'a>(args: &'a [String], i: usize, usage: &str) -> Result<&'a str, String> {
    args.get(i)
        .map(String::as_str)
        .ok_or_else(|| format!("usage: stroma {usage}"))
}

fn print_tree(nodes: &[Value]) {
    for n in nodes {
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
}

/// Runs an API command; returns the exit code.
pub async fn run(o: &Opts, args: &[String]) -> Result<i32, String> {
    let cmd = args.first().map(String::as_str).unwrap_or_default();
    if cmd.is_empty() {
        return Err(format!("unknown command\n{USAGE}"));
    }
    let c = sign_in(o).await?;
    let (status, body) = match cmd {
        "whoami" => c.get("/whoami", &[]).await?,
        "kinds" => c.get("/kinds", &[]).await?,
        "actions" => match args.get(1) {
            Some(a) => c.get(&format!("/actions/{}", enc(a)), &[]).await?,
            None => {
                let (s, b) = c.get("/actions", &[]).await?;
                if s != 200 {
                    return Err(format!("actions: {s} {b}"));
                }
                for a in b["actions"].as_array().into_iter().flatten() {
                    println!(
                        "{:<28} {}",
                        a["name"].as_str().unwrap_or(""),
                        a["summary"].as_str().unwrap_or("")
                    );
                }
                return Ok(0);
            }
        },
        "tree" => {
            let mut nodes = Vec::new();
            let mut cursor: Option<String> = None;
            loop {
                let mut q = vec![("limit", "2000".to_owned())];
                if let Some(r) = flag(o, "root") {
                    q.push(("root", r));
                }
                if let Some(cur) = &cursor {
                    q.push(("cursor", cur.clone()));
                }
                let (s, page) = c.get("/tree", &q).await?;
                if s != 200 {
                    return Err(format!("tree: {s} {page}"));
                }
                nodes.extend(page["nodes"].as_array().cloned().unwrap_or_default());
                cursor = page["next_cursor"].as_str().map(str::to_owned);
                if cursor.is_none() {
                    break;
                }
            }
            print_tree(&nodes);
            return Ok(0);
        }
        "init" => {
            let name = need(
                args,
                1,
                "init <name> [--kind organization] [--visibility v]",
            )?;
            let kind = flag(o, "kind").unwrap_or_else(|| "organization".into());
            let (s, b) = c
                .call("space.create", json!({ "name": name, "kind": kind }))
                .await?;
            if s != 200 {
                println!("{}", serde_json::to_string_pretty(&b).unwrap_or_default());
                return Ok(1);
            }
            let node = b["node"].as_str().unwrap_or_default().to_owned();
            if let Some(v) = flag(o, "visibility") {
                let (s, b) = c
                    .call(
                        "space.set_visibility",
                        json!({ "node": node, "visibility": v }),
                    )
                    .await?;
                if !(200..300).contains(&s) {
                    eprintln!("stroma: visibility: {s} {b}");
                }
            }
            println!("{node}");
            return Ok(0);
        }
        "nodes" => nodes(o, &c, &args[1..]).await?,
        "search" => search(o, &c, &args[1..]).await?,
        "grant" => {
            let u = "grant <node> <user> <role>";
            c.call(
                "role.grant",
                json!({ "node": need(args, 1, u)?, "user": need(args, 2, u)?, "role": need(args, 3, u)? }),
            )
            .await?
        }
        "revoke" => {
            let u = "revoke <node> <user>";
            c.call(
                "role.revoke",
                json!({ "node": need(args, 1, u)?, "user": need(args, 2, u)? }),
            )
            .await?
        }
        "can" => {
            let u = "can <user> <permission> <node>";
            let q = [
                ("user", need(args, 1, u)?.to_owned()),
                ("permission", need(args, 2, u)?.to_owned()),
                ("node", need(args, 3, u)?.to_owned()),
            ];
            let (s, b) = c.get("/can", &q).await?;
            if s != 200 {
                return Err(format!("can: {s} {b}"));
            }
            let allowed = b["allowed"] == true;
            println!(
                "{}: {}\n  path: {}",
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
        "capabilities" => match args.get(1) {
            Some(n) => c.get(&format!("/capabilities/at/{}", enc(n)), &[]).await?,
            None => c.get("/capabilities", &[]).await?,
        },
        "enable" | "disable" => {
            let u = "enable|disable <node> <capability> [--instance <i>] [--settings '<json>'] [--account-file <file.json>]";
            let mut input = json!({ "node": need(args, 1, u)?, "capability": need(args, 2, u)? });
            if let Some(i) = flag(o, "instance") {
                input["instance"] = json!(i);
            }
            if cmd == "enable" {
                if let Some(s) = flag(o, "settings") {
                    input["settings"] =
                        serde_json::from_str(&s).map_err(|e| format!("--settings: {e}"))?;
                }
                if let Some(f) = flag(o, "account-file") {
                    let text =
                        std::fs::read_to_string(&f).map_err(|e| format!("cannot read {f}: {e}"))?;
                    input["account"] =
                        serde_json::from_str(&text).map_err(|e| format!("{f}: {e}"))?;
                }
            }
            c.call(&format!("capability.{cmd}"), input).await?
        }
        "approvals" => match args.get(1) {
            Some(id) => c.get(&format!("/approvals/{}", enc(id)), &[]).await?,
            None => c.get("/approvals", &[]).await?,
        },
        "calls" => match args.get(1) {
            Some(id) => c.get(&format!("/calls/{}", enc(id)), &[]).await?,
            None => {
                let mut q = Vec::new();
                if let Some(l) = flag(o, "limit") {
                    q.push(("limit", l));
                }
                if let Some(cur) = flag(o, "cursor") {
                    q.push(("cursor", cur));
                }
                c.get("/calls", &q).await?
            }
        },
        "delegate" => match delegate_request(o, &args[1..])? {
            Delegate::List { all } => {
                let q = if all {
                    vec![("all", "true".to_owned())]
                } else {
                    vec![]
                };
                c.get("/delegations", &q).await?
            }
            Delegate::Call(action, input) => c.call(action, input).await?,
        },
        "call" | "preview" => {
            let action = need(
                args,
                1,
                &format!("{cmd} <action> '<json input>' | key=value…"),
            )?;
            let input = input_of(&args[2..])?;
            let path = if cmd == "call" { "actions" } else { "preview" };
            c.post(&format!("/{path}/{}", enc(action)), &input).await?
        }
        _ => return Err(format!("unknown command {cmd}\n{USAGE}")),
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&body).unwrap_or_default()
    );
    Ok(if (200..300).contains(&status) { 0 } else { 1 })
}

/// What `stroma delegate …` asks.
#[derive(Debug, PartialEq)]
pub enum Delegate {
    /// `GET /delegations` (given and received; `all`: ended ones too).
    List { all: bool },
    /// An action: `delegation.grant` or `delegation.revoke`, with its input.
    Call(&'static str, Value),
}

/// Reads `stroma delegate list [--all]`, `stroma delegate revoke <dlg_id | @agent>` and
/// `stroma delegate <agent> <node> <action>… [--until d | --duration d] [--note t]`.
pub fn delegate_request(o: &Opts, args: &[String]) -> Result<Delegate, String> {
    let u = "delegate <agent> <node> <action>… [--until <date> | --duration <d>] [--note <text>] | delegate list [--all] | delegate revoke <dlg_id | @agent>";
    match args.first().map(String::as_str) {
        Some("list") => Ok(Delegate::List {
            all: o.flags.get("all") == Some(&json!(true)),
        }),
        Some("revoke") => {
            let what = need(args, 1, u)?;
            let input = if what.starts_with('@') {
                json!({ "agent": what })
            } else {
                json!({ "id": what })
            };
            Ok(Delegate::Call("delegation.revoke", input))
        }
        Some(agent) if agent.starts_with('@') => {
            let node = need(args, 1, u)?;
            if args.len() < 3 {
                return Err(format!("usage: stroma {u}"));
            }
            let mut input = json!({ "agent": agent, "node": node, "actions": args[2..] });
            for f in ["until", "duration", "note"] {
                if let Some(v) = flag(o, f) {
                    input[f] = json!(v);
                }
            }
            if input.get("until").is_some() && input.get("duration").is_some() {
                return Err("--until or --duration, not both".into());
            }
            Ok(Delegate::Call("delegation.grant", input))
        }
        _ => Err(format!("usage: stroma {u}")),
    }
}

async fn search(o: &Opts, c: &Client, args: &[String]) -> Result<(u16, Value), String> {
    let mut q = vec![("q", args.join(" "))];
    for f in ["root", "kind", "limit"] {
        if let Some(v) = flag(o, f) {
            q.push((f, v));
        }
    }
    if o.flags.contains_key("archived") {
        q.push(("archived", "true".into()));
    }
    let (s, b) = c.get("/search", &q).await?;
    if s == 200 {
        for n in b["nodes"].as_array().into_iter().flatten() {
            let path: Vec<&str> = n["path"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            println!(
                "{}  {} ({}){}",
                n["id"].as_str().unwrap_or(""),
                n["name"].as_str().unwrap_or(""),
                n["kind"].as_str().unwrap_or(""),
                if path.is_empty() {
                    String::new()
                } else {
                    format!("  in {}", path.join(" / "))
                }
            );
        }
        return Ok((s, json!({ "total": b["total"] })));
    }
    Ok((s, b))
}

async fn nodes(o: &Opts, c: &Client, args: &[String]) -> Result<(u16, Value), String> {
    let sub = args.first().map(String::as_str).unwrap_or_default();
    let u = "nodes get|create|rename|describe|move|set-kind|archive|restore|search …";
    match sub {
        "get" => {
            c.get(&format!("/nodes/{}", enc(need(args, 1, u)?)), &[])
                .await
        }
        "search" => search(o, c, &args[1..]).await,
        "create" => {
            let mut input = json!({
                "name": need(args, 1, "nodes create <name> --kind <k> [--parent <node>]")?,
                "kind": flag(o, "kind").ok_or("nodes create: --kind is required")?,
            });
            if let Some(p) = flag(o, "parent") {
                input["parent"] = json!(p);
            }
            c.call("space.create", input).await
        }
        "rename" => {
            c.call(
                "space.rename",
                json!({ "node": need(args, 1, u)?, "name": need(args, 2, u)? }),
            )
            .await
        }
        "describe" => {
            c.call(
                "space.describe",
                json!({ "node": need(args, 1, u)?, "description": args.get(2).cloned().unwrap_or_default() }),
            )
            .await
        }
        "set-kind" => {
            c.call(
                "space.set_kind",
                json!({ "node": need(args, 1, u)?, "kind": need(args, 2, u)? }),
            )
            .await
        }
        "archive" | "restore" => {
            c.call(
                &format!("space.{sub}"),
                json!({ "node": need(args, 1, u)? }),
            )
            .await
        }
        "move" => {
            let mut input = json!({
                "node": need(args, 1, u)?,
                "to": flag(o, "to").ok_or("nodes move: --to is required")?,
            });
            if let Some(f) = flag(o, "from") {
                input["from"] = json!(f);
            }
            let path = if o.flags.contains_key("dry-run") {
                "/preview/space.move"
            } else {
                "/actions/space.move"
            };
            c.post(path, &input).await
        }
        _ => Err(format!("usage: stroma {u}")),
    }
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
            "--dry-run",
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

    #[test]
    fn the_api_gets_its_version_and_inputs_read_two_ways() {
        assert_eq!(
            api_base("https://s.example/"),
            "https://s.example/_stroma/v1"
        );
        assert_eq!(
            api_base("https://s.example/_stroma/v0/"),
            "https://s.example/_stroma/v0"
        );
        let words = |w: &[&str]| w.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            input_of(&words(&[r#"{"node":"a~ab12","n":1}"#])).unwrap(),
            json!({"node": "a~ab12", "n": 1})
        );
        assert_eq!(
            input_of(&words(&[
                "node=acme~ab12",
                "to=x@y.fr",
                "count=3",
                "ok=true",
                "s=\"3\""
            ]))
            .unwrap(),
            json!({"node": "acme~ab12", "to": "x@y.fr", "count": 3, "ok": true, "s": "3"})
        );
        assert!(input_of(&words(&["nokey"])).is_err());
    }

    #[test]
    fn delegate_lists_grants_and_revokes() {
        let words = |w: &[&str]| w.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let mut o = Opts::default();
        assert_eq!(
            delegate_request(&o, &words(&["list"])).unwrap(),
            Delegate::List { all: false }
        );
        o.flags.insert("all".into(), json!(true));
        assert_eq!(
            delegate_request(&o, &words(&["list"])).unwrap(),
            Delegate::List { all: true }
        );
        let mut o = Opts::default();
        o.flags.insert("duration".into(), json!("8h"));
        o.flags.insert("note".into(), json!("homepage copy"));
        assert_eq!(
            delegate_request(
                &o,
                &words(&[
                    "@stroma_agent_claude:acme.example",
                    "redesign~k3x9a2",
                    "space.create",
                    "tickets.*"
                ])
            )
            .unwrap(),
            Delegate::Call(
                "delegation.grant",
                json!({
                    "agent": "@stroma_agent_claude:acme.example", "node": "redesign~k3x9a2",
                    "actions": ["space.create", "tickets.*"], "duration": "8h", "note": "homepage copy",
                })
            )
        );
        // No action, or both deadlines: refused before any call.
        assert!(delegate_request(&o, &words(&["@a:acme.example", "x~aaaa"])).is_err());
        o.flags.insert("until".into(), json!("2027-01-31"));
        assert!(delegate_request(&o, &words(&["@a:acme.example", "x~aaaa", "*"])).is_err());
        let o = Opts::default();
        assert_eq!(
            delegate_request(&o, &words(&["revoke", "dlg_12ab"])).unwrap(),
            Delegate::Call("delegation.revoke", json!({ "id": "dlg_12ab" }))
        );
        assert_eq!(
            delegate_request(&o, &words(&["revoke", "@a:acme.example"])).unwrap(),
            Delegate::Call("delegation.revoke", json!({ "agent": "@a:acme.example" }))
        );
        assert!(delegate_request(&o, &words(&["bob"])).is_err());
    }
}
