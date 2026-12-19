// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tools of the MCP server, generated from the catalog of stroma-actions
//! (built-in actions and capabilities) and from the OpenAPI description of
//! `/_stroma/v1`.
//!
//! - one tool per action that is both delegated to the agent (by any person,
//!   live) and offered to agents (never `account.*`, an action with write-only
//!   fields, `approval.decide`, `member.vouch`, `delegation.*`, `agent.*`): its
//!   input schema is the action's, plus `on_behalf_of`;
//! - `call_action` and `preview_action` for any other action (what was not
//!   delegated waits for the person's approval), `list_actions`;
//! - reads generated from the OpenAPI description (`getTree`, `search`,
//!   `getNode`, `capabilitiesAt`, `getKinds`), limited to the spaces delegated
//!   to the agent; `get_call` and `list_calls`: the agent's own calls only;
//!   `whoami`: the agent and its delegations.
//!
//! Every tool runs through `/_stroma/v1` in-process, with a short session of the
//! person marked as this agent (`Actor::agent_for`): the same routes, checks,
//! write path and journal as any client. A call answered 202 is followed with
//! `get_call` (`GET /calls/{id}`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use serde_json::{Map, Value, json};
use stroma_actions::Pipeline;
use stroma_api::Sessions;
use stroma_graph::ports::store::GraphStore;
use stroma_graph::{Actor, NodeKey, NodeRef, UserId};
use tower::ServiceExt;

use crate::delegation::{Delegation, never_for_agents, with_secrets};
use crate::mandate::{Mandate, MandateState, is_mandate};
use crate::oauth::OAuth;
use crate::store::McpStore;
use crate::util::now_ms;

/// A read generated from the OpenAPI description: its operation, the tool's
/// name, and the parameter naming a space (checked against the delegations).
const READS: [(&str, &str, Option<&str>); 5] = [
    ("getTree", "get_tree", Some("root")),
    ("search", "search_spaces", Some("root")),
    ("getNode", "get_space", Some("node")),
    ("capabilitiesAt", "capabilities_at", Some("node")),
    ("getKinds", "get_kinds", None),
];

const ON_BEHALF: &str = "on_behalf_of";
const SESSION_TTL: Duration = Duration::from_secs(60);
const MAX_WAIT_SECS: u64 = 60;

#[derive(Debug, Clone)]
pub struct Tools {
    pub oauth: OAuth,
    store: Arc<dyn McpStore>,
    pipeline: Arc<Pipeline>,
    graph: Arc<dyn GraphStore>,
    sessions: Sessions,
    /// `/_stroma/v1` (and its alias), called in-process.
    api: Router,
    /// `docs/openapi-v1.json`, as served.
    openapi: Arc<Value>,
    secrets: Arc<BTreeSet<String>>,
    /// `[agents] present_acts`: what an agent present by its own role runs for
    /// a person without her delegation (the delegation Gate decides each call).
    present_acts: Arc<Vec<String>>,
    /// Who may see what: under presence (no delegation), a read names a space
    /// the agent itself may view (its own role there), as the person sees it.
    presence_access: Option<Arc<dyn stroma_actions::Access>>,
    /// `[[mcp.resources]]`: documents served to every MCP client.
    resources: Arc<Vec<Resource>>,
    mandate: Option<Arc<Mandate>>,
}

/// A document the MCP server serves (`resources/list`, `resources/read`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resource {
    /// e.g. `organyzm://guide`.
    pub uri: String,
    pub name: String,
    pub description: String,
    /// e.g. `text/markdown`.
    pub mime_type: String,
    /// The file it is read from, at each read.
    pub path: std::path::PathBuf,
}

/// What `tools/list` knows of the space it filters for.
#[derive(Debug, Clone)]
struct Here {
    key: String,
    kind: Option<String>,
    kinds: Vec<String>,
    loaded: BTreeSet<String>,
    enabled: BTreeSet<String>,
}

fn text_result(v: &Value, is_error: bool) -> Value {
    let text = serde_json::to_string_pretty(v).unwrap_or_default();
    let mut r = json!({ "content": [{ "type": "text", "text": text }], "isError": is_error });
    if v.is_object() {
        r["structuredContent"] = v.clone();
    }
    r
}

/// The tool name of an action: `space.create` → `space_create`.
pub fn tool_name(action: &str) -> String {
    action
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn on_behalf_schema() -> Value {
    json!({ "type": "string", "description": "The person you act for (their Matrix ID); needed only when several people delegated to you." })
}

impl Tools {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        oauth: OAuth,
        store: Arc<dyn McpStore>,
        pipeline: Arc<Pipeline>,
        graph: Arc<dyn GraphStore>,
        sessions: Sessions,
        api: Router,
        openapi: Value,
    ) -> Self {
        let secrets = with_secrets(pipeline.catalog());
        Self {
            oauth,
            store,
            pipeline,
            graph,
            sessions,
            api,
            openapi: Arc::new(openapi),
            secrets: Arc::new(secrets),
            present_acts: Arc::new(Vec::new()),
            presence_access: None,
            resources: Arc::new(Vec::new()),
            mandate: None,
        }
    }

    /// `[agents.mandate]`: called from a private place of a person's own root, the
    /// node's own agent lists and calls every action she may, on any space she has
    /// access to, and reads any of them as she sees it.
    pub fn with_mandate(mut self, mandate: Option<Arc<Mandate>>) -> Self {
        self.mandate = mandate;
        self
    }

    /// What the account mandate says for this agent and person.
    pub async fn mandate_state(&self, agent: &UserId, person: &UserId) -> Option<MandateState> {
        match &self.mandate {
            Some(m) => Some(m.state(agent, person).await),
            None => None,
        }
    }

    async fn mandated(&self, agent: &UserId, person: &UserId) -> bool {
        self.mandate_state(agent, person)
            .await
            .is_some_and(|s| s.holds())
    }

    /// The `_meta` of a `tools/list` for a person: what the account mandate says.
    pub async fn list_meta(&self, agent: &UserId, params: &Value) -> Option<Value> {
        let p = params
            .get(ON_BEHALF)
            .or_else(|| params.pointer("/_meta/stroma~1on_behalf_of"))
            .and_then(Value::as_str)?;
        let p = UserId::parse(p).ok()?;
        let s = self.mandate_state(agent, &p).await?;
        Some(json!({ "stroma/mandate": s.view() }))
    }

    /// Reads under presence: with `[agents] present_acts` set, an agent that
    /// holds no delegation from the person reads (get_tree, search_spaces,
    /// get_space, capabilities_at) a space it may itself view by a role of its
    /// own there, as the person sees it (both: her visibility, its role).
    pub fn with_presence_reads(mut self, access: Arc<dyn stroma_actions::Access>) -> Self {
        self.presence_access = Some(access);
        self
    }

    /// `[agents] present_acts`: an agent may name in `on_behalf_of` a person
    /// who delegated nothing to it; the delegation Gate then runs these actions
    /// where the agent is present by its own role (and both may), and holds
    /// anything else for that person.
    pub fn with_presence(mut self, acts: Vec<String>) -> Self {
        self.present_acts = Arc::new(acts);
        self
    }

    fn offered(&self, action: &str) -> bool {
        never_for_agents(&self.secrets, action).is_none()
    }

    /// Calls `/_stroma/v1` as `actor`.
    async fn api(
        &self,
        actor: &Actor,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let scope = match path
            .strip_prefix("/actions/")
            .or_else(|| path.strip_prefix("/preview/"))
        {
            Some(name) if method == Method::POST => vec![name.to_owned()],
            _ => Vec::new(),
        };
        let token = self
            .sessions
            .issue_scoped(actor.clone(), SESSION_TTL, scope);
        let mut req = Request::builder()
            .method(method)
            .uri(format!("{}{path}", stroma_api::API_PREFIX))
            .header(header::AUTHORIZATION, format!("Bearer {token}"));
        let body = match body {
            Some(b) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        let Ok(req) = req.body(body) else {
            return (StatusCode::BAD_REQUEST, json!({ "code": "invalid_input" }));
        };
        // A router never fails (its error type is Infallible).
        let res = match self.api.clone().oneshot(req).await {
            Ok(res) => res,
            Err(never) => match never {},
        };
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 8 << 20)
            .await
            .unwrap_or_default();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// The person this agent acts for: the one named, else the only one who
    /// delegated to it (live first).
    async fn person(
        &self,
        agent: &UserId,
        args: &Value,
    ) -> Result<(UserId, Vec<Delegation>), String> {
        let all: Vec<Delegation> = self
            .store
            .delegations_to(agent)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|d| !is_mandate(d))
            .collect();
        if let Some(p) = args.get(ON_BEHALF).and_then(Value::as_str) {
            let p = UserId::parse(p).map_err(|e| e.to_string())?;
            let mine: Vec<Delegation> = all.into_iter().filter(|d| d.delegator == p).collect();
            if mine.is_empty() && self.present_acts.is_empty() && !self.mandated(agent, &p).await {
                return Err(format!("{p} delegated nothing to {agent}"));
            }
            return Ok((p, mine));
        }
        let now = now_ms();
        let live: BTreeSet<&UserId> = all
            .iter()
            .filter(|d| d.live(now))
            .map(|d| &d.delegator)
            .collect();
        let any: BTreeSet<&UserId> = all.iter().map(|d| &d.delegator).collect();
        let pick = match (live.len(), any.len()) {
            (1, _) => live.into_iter().next(),
            (0, 1) => any.into_iter().next(),
            (0, 0) => {
                return Err(format!(
                    "nobody delegated anything to {agent} yet: ask the person to send delegation.grant from their own device"
                ));
            }
            _ => {
                return Err(format!(
                    "several people delegated to you: name the one you act for in {ON_BEHALF}"
                ));
            }
        };
        let p = pick.cloned().ok_or("nobody")?;
        let mine = all.into_iter().filter(|d| d.delegator == p).collect();
        Ok((p, mine))
    }

    async fn within(&self, top: &NodeKey, node: &NodeKey) -> bool {
        if top == node {
            return true;
        }
        let Ok(mut tx) = self.graph.begin().await else {
            return false;
        };
        let r = tx.is_ancestor(top, node).await.unwrap_or(false);
        let _ = tx.rollback().await;
        r
    }

    async fn key_of(&self, raw: &str) -> Option<NodeKey> {
        let r = NodeRef::parse(raw).ok()?;
        let mut tx = self.graph.begin().await.ok()?;
        let found = tx.resolve(&r).await.ok().flatten();
        let _ = tx.rollback().await;
        found.map(|r| r.key)
    }

    /// Every tool this agent may see now.
    /// `tools/list`. With `on_behalf_of` (in the params or their `_meta`,
    /// `stroma/on_behalf_of`): the actions this agent may ask for that person
    /// (delegated by her, or any, held for her, when it may be present by its
    /// own role: `[agents] present_acts`). With `node` too (`stroma/node`):
    /// only those she may ask there, as the model says (her rights, the kinds,
    /// the capabilities enabled there), recalculated at each call. Without:
    /// the actions delegated to the agent by anyone, as before.
    pub async fn list(&self, agent: &UserId, params: &Value) -> Result<Vec<Value>, String> {
        let now = now_ms();
        let meta = |k: &str| {
            params
                .get(k)
                .or_else(|| params.pointer(&format!("/_meta/stroma~1{k}")))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let person = match meta(ON_BEHALF) {
            Some(p) => Some(UserId::parse(&p).map_err(|e| format!("{ON_BEHALF}: {e}"))?),
            None => None,
        };
        let live: Vec<Delegation> = self
            .store
            .delegations_to(agent)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|d| d.live(now) && !is_mandate(d))
            .filter(|d| person.as_ref().is_none_or(|p| &d.delegator == p))
            .collect();
        let mandated = match &person {
            Some(p) => self.mandated(agent, p).await,
            None => false,
        };
        let present = person.is_some() && (!self.present_acts.is_empty() || mandated);
        let mut here = None;
        if let (Some(p), Some(node)) = (&person, meta("node")) {
            here = Some(self.here(agent, p, &node).await?);
        }
        let mut tools = self.fixed_tools();
        let mut names: BTreeSet<String> = tools
            .iter()
            .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_owned))
            .collect();
        for d in self.pipeline.catalog().list() {
            if !self.offered(&d.name) || !(present || live.iter().any(|l| l.covers_action(&d.name)))
            {
                continue;
            }
            if let (Some(h), Some(p)) = (&here, &person)
                && !self.may_here(agent, p, h, &d).await
            {
                continue;
            }
            let name = tool_name(&d.name);
            if !names.insert(name.clone()) {
                continue;
            }
            let mut schema = d.input_schema.clone();
            if let Some(o) = schema.as_object_mut() {
                o.remove("x-stroma");
                o.remove("$comment");
                o.remove("title");
                if let Some(props) = o.get_mut("properties").and_then(Value::as_object_mut)
                    && !props.contains_key(ON_BEHALF)
                {
                    props.insert(ON_BEHALF.into(), on_behalf_schema());
                }
            }
            let how = if mandated {
                "under the person's account mandate: runs at once within her rights"
            } else if live.iter().any(|l| l.covers_action(&d.name)) {
                "delegated to you"
            } else {
                "held for the person's approval unless your own role there covers it"
            };
            tools.push(json!({
                "name": name,
                "title": d.name,
                "description": format!("{} (Stroma action {}, {how}. A call may wait for an approval: follow it with get_call.)", d.summary, d.name),
                "inputSchema": schema,
                "annotations": { "readOnlyHint": !d.mutates, "openWorldHint": d.kind == stroma_actions::ExecutorKind::Http },
                "_meta": { "stroma/action": d.name, "stroma/label": d.label, "stroma/category": d.category.as_str(),
                           "stroma/executor": d.executor.0, "stroma/mutates": d.mutates },
            }));
        }
        Ok(tools)
    }

    /// What `tools/list` needs to know of a space to filter for a person: its
    /// key, its kind, the kinds of the model, the capabilities loaded and those
    /// enabled there (read as her, through the agent: she must see it).
    async fn here(&self, agent: &UserId, person: &UserId, node: &str) -> Result<Here, String> {
        let actor = Actor::agent_for(person.clone(), agent.clone());
        let (s, n) = self
            .api(&actor, Method::GET, &format!("/nodes/{}", enc(node)), None)
            .await;
        if s != StatusCode::OK {
            return Err(format!("node {node}: not found for {person}"));
        }
        let key = n
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or(node)
            .to_owned();
        let kind = n.get("kind").and_then(Value::as_str).map(str::to_owned);
        let (_, k) = self.api(&actor, Method::GET, "/kinds", None).await;
        let kinds: Vec<String> = match k.get("kinds") {
            Some(Value::Object(m)) => m.keys().cloned().collect(),
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(|x| x.get("name").and_then(Value::as_str).map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        };
        let (s, l) = self.api(&actor, Method::GET, "/capabilities", None).await;
        let loaded: BTreeSet<String> = if s == StatusCode::OK {
            l.get("capabilities")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|c| c.get("name").and_then(Value::as_str).map(str::to_owned))
                .collect()
        } else {
            BTreeSet::new()
        };
        let (s, a) = self
            .api(
                &actor,
                Method::GET,
                &format!("/capabilities/at/{}", enc(&key)),
                None,
            )
            .await;
        let enabled: BTreeSet<String> = if s == StatusCode::OK {
            a.get("capabilities")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|c| c.get("enabled").and_then(Value::as_bool) != Some(false))
                .filter_map(|c| {
                    c.get("capability")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .collect()
        } else {
            BTreeSet::new()
        };
        Ok(Here {
            key,
            kind,
            kinds,
            loaded,
            enabled,
        })
    }

    /// Whether the person may ask this action on the space, as the model says:
    /// its kinds, a capability enabled there, her rights with every space the
    /// action names being this one (an input field `kind` tried with each kind
    /// of the model: creating may depend on what is created).
    async fn may_here(
        &self,
        agent: &UserId,
        person: &UserId,
        h: &Here,
        d: &stroma_actions::ActionDescriptor,
    ) -> bool {
        if let (Some(ks), Some(k)) = (&d.kinds, &h.kind)
            && !ks.iter().any(|x| x.as_str() == k)
        {
            return false;
        }
        if h.loaded.contains(&d.executor.0) && !h.enabled.contains(&d.executor.0) {
            return false;
        }
        if d.targets.is_empty() {
            return true;
        }
        let actor = Actor::agent_for(person.clone(), agent.clone());
        let mut input = Map::new();
        for t in &d.targets {
            input.insert(t.field.clone(), json!(h.key));
        }
        let has_kind = d.input_schema.pointer("/properties/kind").is_some();
        if !has_kind {
            return self
                .pipeline
                .authorized(&actor, &d.name, &Value::Object(input))
                .await
                .unwrap_or(false);
        }
        for k in &h.kinds {
            let mut i = input.clone();
            i.insert("kind".into(), json!(k));
            if self
                .pipeline
                .authorized(&actor, &d.name, &Value::Object(i))
                .await
                .unwrap_or(false)
            {
                return true;
            }
        }
        false
    }

    /// `resources/list`: the documents the deployment serves to every MCP
    /// client (`[[mcp.resources]]`, e.g. what an application is and how it is
    /// used), read from their files at each read.
    pub fn resources(&self) -> Vec<Value> {
        self.resources
            .iter()
            .map(|r| json!({ "uri": r.uri, "name": r.name, "description": r.description, "mimeType": r.mime_type }))
            .collect()
    }

    /// `resources/read`: one of them, by its URI.
    pub fn read_resource(&self, uri: &str) -> Result<Value, String> {
        let r = self
            .resources
            .iter()
            .find(|r| r.uri == uri)
            .ok_or_else(|| format!("unknown resource {uri}"))?;
        let text = std::fs::read_to_string(&r.path)
            .map_err(|e| format!("resource {uri} cannot be read: {e}"))?;
        Ok(json!({ "contents": [{ "uri": r.uri, "mimeType": r.mime_type, "text": text }] }))
    }

    /// `[[mcp.resources]]`: the documents served to MCP clients.
    pub fn with_resources(mut self, resources: Vec<Resource>) -> Self {
        self.resources = Arc::new(resources);
        self
    }

    fn openapi_op(&self, op: &str) -> Option<(String, Value)> {
        let paths = self.openapi.get("paths")?.as_object()?;
        for (path, ops) in paths {
            if let Some(o) = ops.get("get")
                && o.get("operationId").and_then(Value::as_str) == Some(op)
            {
                let rel = path
                    .strip_prefix(stroma_api::API_PREFIX)
                    .unwrap_or(path)
                    .to_owned();
                return Some((rel, o.clone()));
            }
        }
        None
    }

    fn fixed_tools(&self) -> Vec<Value> {
        let mut out = vec![
            json!({ "name": "whoami", "title": "Who I am",
                "description": "The agent account you are signed in as, and the delegations you hold: who delegated, which actions, on which space and below, until when.",
                "inputSchema": { "type": "object", "properties": {} }, "annotations": { "readOnlyHint": true } }),
            json!({ "name": "list_actions", "title": "Actions",
                "description": "Every action offered to agents (built-in and capabilities), with its input schema, label, category, executor (builtin, or the capability that serves it), the kinds it is offered in, and whether the person delegated it to you. Others can still be asked with call_action: they wait for the person's approval.",
                "inputSchema": { "type": "object", "properties": { ON_BEHALF: on_behalf_schema() } }, "annotations": { "readOnlyHint": true } }),
            json!({ "name": "call_action", "title": "Call an action",
                "description": "Call any Stroma action for the person: run at once if delegated, else held for the person's approval from their own device (follow it with get_call). Refused beyond the person's rights.",
                "inputSchema": { "type": "object", "required": ["action", "input"], "properties": {
                    "action": { "type": "string", "description": "e.g. space.create, tickets.open" },
                    "input": { "type": "object", "description": "The action's input (see list_actions)." },
                    ON_BEHALF: on_behalf_schema() } } }),
            json!({ "name": "preview_action", "title": "Preview an action",
                "description": "What an action would change and whether it would run, wait for an approval or be refused, without doing it.",
                "inputSchema": { "type": "object", "required": ["action", "input"], "properties": {
                    "action": { "type": "string" }, "input": { "type": "object" }, ON_BEHALF: on_behalf_schema() } },
                "annotations": { "readOnlyHint": true } }),
            json!({ "name": "get_call", "title": "A call of mine",
                "description": "One of your calls: done, held (waiting for an approval), failed, refused. wait_seconds (up to 60) waits while it is held.",
                "inputSchema": { "type": "object", "required": ["call_id"], "properties": {
                    "call_id": { "type": "string" }, "wait_seconds": { "type": "integer", "minimum": 0, "maximum": MAX_WAIT_SECS },
                    ON_BEHALF: on_behalf_schema() } },
                "annotations": { "readOnlyHint": true } }),
            json!({ "name": "list_calls", "title": "My calls",
                "description": "Your recent calls for the person, newest first.",
                "inputSchema": { "type": "object", "properties": { "limit": { "type": "integer", "minimum": 1, "maximum": 100 }, ON_BEHALF: on_behalf_schema() } },
                "annotations": { "readOnlyHint": true } }),
        ];
        for (op, name, _) in READS {
            let Some((_, o)) = self.openapi_op(op) else {
                continue;
            };
            let mut props = Map::new();
            let mut required = Vec::new();
            for p in o
                .get("parameters")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(pname) = p.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let mut schema = p
                    .get("schema")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "string" }));
                if let (Some(d), Some(s)) = (p.get("description"), schema.as_object_mut()) {
                    s.insert("description".into(), d.clone());
                }
                props.insert(pname.to_owned(), schema);
                if p.get("required").and_then(Value::as_bool) == Some(true) {
                    required.push(pname.to_owned());
                }
            }
            props.insert(ON_BEHALF.into(), on_behalf_schema());
            let summary = o.get("summary").and_then(Value::as_str).unwrap_or(name);
            let description = o.get("description").and_then(Value::as_str).unwrap_or("");
            out.push(json!({
                "name": name, "title": summary,
                "description": format!("{summary}. {description} Limited to the spaces delegated to you (and below), as the person sees them."),
                "inputSchema": { "type": "object", "properties": props, "required": required },
                "annotations": { "readOnlyHint": true },
            }));
        }
        out
    }

    /// Runs a tool. `Err`: the tool or its arguments are wrong (a JSON-RPC
    /// error); a call refused by Stroma is a result with `isError`.
    pub async fn call(&self, agent: &UserId, name: &str, args: Value) -> Result<Value, String> {
        match name {
            "whoami" => {
                let now = now_ms();
                let ds = self
                    .store
                    .delegations_to(agent)
                    .await
                    .map_err(|e| e.to_string())?;
                let views: Vec<Value> = ds
                    .iter()
                    .filter(|d| d.live(now) && !is_mandate(d))
                    .map(|d| d.view(now))
                    .collect();
                let note = if self.present_acts.is_empty() {
                    "You act only within these delegations; anything else waits for the person's approval."
                } else {
                    "You act within these delegations, and for the person you name in on_behalf_of where a role of your own holds (present_acts, within both your rights); anything else waits for the person's approval."
                };
                let mut out = json!({ "agent": agent.as_str(), "delegations": views,
                                      "present_acts": self.present_acts.as_slice(), "note": note });
                if let Some(p) = args.get(ON_BEHALF).and_then(Value::as_str)
                    && let Ok(p) = UserId::parse(p)
                    && let Some(s) = self.mandate_state(agent, &p).await
                {
                    out["mandate"] = s.view();
                }
                Ok(text_result(&out, false))
            }
            "list_actions" => self.list_actions(agent, &args).await,
            "call_action" | "preview_action" => {
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .ok_or("action is required")?;
                let input = args.get("input").cloned().unwrap_or_else(|| json!({}));
                self.run(agent, action, input, &args, name == "preview_action")
                    .await
            }
            "get_call" => self.get_call(agent, &args).await,
            "list_calls" => self.list_calls(agent, &args).await,
            _ => {
                if let Some((op, _, node_param)) = READS.iter().find(|(_, n, _)| *n == name) {
                    return self.read(agent, op, *node_param, &args).await;
                }
                let action = self
                    .pipeline
                    .catalog()
                    .list()
                    .map(|d| d.name.clone())
                    .find(|a| tool_name(a) == name)
                    .ok_or_else(|| format!("unknown tool {name}"))?;
                let mut input = args.clone();
                if let Some(o) = input.as_object_mut() {
                    o.remove(ON_BEHALF);
                }
                self.run(agent, &action, input, &args, false).await
            }
        }
    }

    async fn list_actions(&self, agent: &UserId, args: &Value) -> Result<Value, String> {
        let now = now_ms();
        let delegated: Vec<Delegation> = match self.person(agent, args).await {
            Ok((_, ds)) => ds.into_iter().filter(|d| d.live(now)).collect(),
            Err(_) => Vec::new(),
        };
        let actions: Vec<Value> = self
            .pipeline
            .catalog()
            .list()
            .filter(|d| self.offered(&d.name))
            .map(|d| {
                json!({ "name": d.name, "summary": d.summary, "mutates": d.mutates,
                        "label": d.label, "category": d.category.as_str(),
                        "executor": d.executor.0, "kinds": d.kinds,
                        "delegated": delegated.iter().any(|l| l.covers_action(&d.name)),
                        "input_schema": d.input_schema })
            })
            .collect();
        Ok(text_result(&json!({ "actions": actions }), false))
    }

    async fn run(
        &self,
        agent: &UserId,
        action: &str,
        input: Value,
        args: &Value,
        preview: bool,
    ) -> Result<Value, String> {
        let (person, _) = match self.person(agent, args).await {
            Ok(p) => p,
            Err(e) => {
                return Ok(text_result(
                    &json!({ "status": "refused", "code": "no_delegation", "error": e }),
                    true,
                ));
            }
        };
        let actor = Actor::agent_for(person.clone(), agent.clone());
        let path = format!("/{}/{action}", if preview { "preview" } else { "actions" });
        let (status, body) = self.api(&actor, Method::POST, &path, Some(input)).await;
        let mut out = body.clone();
        if let Some(o) = out.as_object_mut() {
            o.insert("on_behalf_of".into(), json!(person.as_str()));
        }
        match status {
            StatusCode::OK => Ok(text_result(&out, false)),
            StatusCode::ACCEPTED => {
                if let Some(o) = out.as_object_mut() {
                    o.insert(
                        "next".into(),
                        json!("held: it runs once the person approves from their own device; follow it with get_call (wait_seconds)"),
                    );
                }
                Ok(text_result(&out, false))
            }
            _ => Ok(text_result(&out, true)),
        }
    }

    /// One call of this agent, found among the journals of the people who
    /// delegated to it.
    async fn get_call(&self, agent: &UserId, args: &Value) -> Result<Value, String> {
        let id = args
            .get("call_id")
            .and_then(Value::as_str)
            .ok_or("call_id is required")?;
        if id.is_empty()
            || id.len() > 64
            || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err("not a call id".into());
        }
        let wait = args
            .get("wait_seconds")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(MAX_WAIT_SECS);
        let mut people: BTreeSet<UserId> = self
            .store
            .delegations_to(agent)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|d| d.delegator)
            .collect();
        // Present by its own role (present_acts): the person named, her journal read as for her.
        if !self.present_acts.is_empty()
            && let Some(p) = args.get(ON_BEHALF).and_then(Value::as_str)
        {
            people.insert(UserId::parse(p).map_err(|e| e.to_string())?);
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(wait);
        loop {
            let mut found = None;
            for p in &people {
                let actor = Actor::agent_for(p.clone(), agent.clone());
                let (status, body) = self
                    .api(&actor, Method::GET, &format!("/calls/{id}"), None)
                    .await;
                if status == StatusCode::OK
                    && body.pointer("/actor/agent").and_then(Value::as_str) == Some(agent.as_str())
                {
                    found = Some(body);
                    break;
                }
            }
            let Some(call) = found else {
                return Ok(text_result(
                    &json!({ "code": "not_found", "error": format!("no call {id} of yours") }),
                    true,
                ));
            };
            let held = call.get("status").and_then(Value::as_str) == Some("held");
            if !held || std::time::Instant::now() >= deadline {
                return Ok(text_result(&call, false));
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    async fn list_calls(&self, agent: &UserId, args: &Value) -> Result<Value, String> {
        let (person, _) = match self.person(agent, args).await {
            Ok(p) => p,
            Err(e) => {
                return Ok(text_result(
                    &json!({ "code": "no_delegation", "error": e }),
                    true,
                ));
            }
        };
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(20)
            .clamp(1, 100) as usize;
        let actor = Actor::agent_for(person.clone(), agent.clone());
        let (status, body) = self
            .api(&actor, Method::GET, "/calls?limit=500", None)
            .await;
        if status != StatusCode::OK {
            return Ok(text_result(&body, true));
        }
        let calls: Vec<Value> = body
            .get("calls")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|c| c.pointer("/actor/agent").and_then(Value::as_str) == Some(agent.as_str()))
            .take(limit)
            .cloned()
            .collect();
        Ok(text_result(
            &json!({ "on_behalf_of": person.as_str(), "calls": calls }),
            false,
        ))
    }

    /// A read of the OpenAPI description, limited to the delegated spaces.
    async fn read(
        &self,
        agent: &UserId,
        op: &str,
        node_param: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let (person, ds) = match self.person(agent, args).await {
            Ok(p) => p,
            Err(e) => {
                return Ok(text_result(
                    &json!({ "code": "no_delegation", "error": e }),
                    true,
                ));
            }
        };
        let now = now_ms();
        let mandated = self.mandated(agent, &person).await;
        let live: Vec<&Delegation> = ds.iter().filter(|d| d.live(now)).collect();
        let presence = if live.is_empty() && !self.present_acts.is_empty() && !mandated {
            self.presence_access.clone()
        } else {
            None
        };
        if live.is_empty() && presence.is_none() && !mandated {
            let why = crate::delegation::why_none(&ds, &person, agent, now);
            return Ok(text_result(
                &json!({ "code": "denied", "error": why }),
                true,
            ));
        }
        let (path, o) = self
            .openapi_op(op)
            .ok_or_else(|| format!("{op} is not in the API description"))?;
        let mut params: BTreeMap<String, String> = BTreeMap::new();
        for p in o
            .get("parameters")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(name) = p.get("name").and_then(Value::as_str) else {
                continue;
            };
            if let Some(v) = args.get(name) {
                let s = match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                params.insert(name.to_owned(), s);
            }
        }
        // The space named must be one delegated to this agent, or below one.
        let mut roots: Vec<Option<String>> = vec![None];
        if mandated {
            // Her account mandate: any space, as she sees it (the API reads as her).
        } else if let (Some(np), Some(access)) = (node_param, &presence) {
            // Present by its own role, without a delegation: a space it may view itself.
            let Some(raw) = params.get(np).cloned() else {
                return Ok(text_result(
                    &json!({ "code": "out_of_presence", "error": format!("name the space ({np}): without a delegation you read only where a role of your own holds") }),
                    true,
                ));
            };
            let own = match self.key_of(&raw).await {
                Some(k) => access
                    .explain(agent, "view", &k)
                    .await
                    .map(|e| e.allowed)
                    .unwrap_or(false),
                None => false,
            };
            if !own {
                return Ok(text_result(
                    &json!({ "code": "out_of_presence", "error": format!("{raw} is not a space where a role of your own holds (and {person} delegated nothing to you)") }),
                    true,
                ));
            }
        } else if let Some(np) = node_param {
            match params.get(np).cloned() {
                Some(raw) => {
                    let key = self.key_of(&raw).await;
                    let mut ok = false;
                    if let Some(k) = &key {
                        for d in &live {
                            if self.within(&d.node, k).await {
                                ok = true;
                                break;
                            }
                        }
                    }
                    if !ok {
                        return Ok(text_result(
                            &json!({ "code": "out_of_delegation", "error": format!("{raw} is not a space {person} delegated to you (nor below one)") }),
                            true,
                        ));
                    }
                }
                None => {
                    let mut seen = BTreeSet::new();
                    roots = live
                        .iter()
                        .filter(|d| seen.insert(d.node.clone()))
                        .map(|d| Some(d.node.as_str().to_owned()))
                        .collect();
                }
            }
        }
        let actor = Actor::agent_for(person.clone(), agent.clone());
        let mut results = Vec::new();
        for root in roots {
            let mut p = params.clone();
            if let (Some(np), Some(r)) = (node_param, root) {
                p.insert(np.to_owned(), r);
            }
            let mut rel = path.clone();
            let mut query = Vec::new();
            for (k, v) in &p {
                let placeholder = format!("{{{k}}}");
                if rel.contains(&placeholder) {
                    rel = rel.replace(&placeholder, &enc(v));
                } else {
                    query.push(format!("{}={}", enc(k), enc(v)));
                }
            }
            if !query.is_empty() {
                rel = format!("{rel}?{}", query.join("&"));
            }
            let (status, body) = self.api(&actor, Method::GET, &rel, None).await;
            if status != StatusCode::OK {
                return Ok(text_result(&body, true));
            }
            results.push(body);
        }
        let out = if results.len() == 1 {
            results.pop().unwrap_or(Value::Null)
        } else {
            json!({ "results": results })
        };
        Ok(text_result(&out, false))
    }
}

/// Percent-encoding of a path segment or query value.
fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
