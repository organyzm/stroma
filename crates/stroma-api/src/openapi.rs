// SPDX-License-Identifier: AGPL-3.0-or-later
//! `GET /_stroma/v1/openapi.json`: the description of the API (OpenAPI 3.1),
//! with the shapes of its answers, from which `@matrix-stroma/sdk` generates its
//! types. Kept in the repository as `docs/openapi-v1.json` (a test checks
//! both agree; `STROMA_WRITE_OPENAPI=1 cargo test -p stroma-api` rewrites it).
//! Action inputs are described by the catalog (`GET /actions`,
//! `actions/stroma/<id>/`): `POST /actions/{name}` is the one generic call.

use axum::Json;
use serde_json::{Map, Value, json};

use crate::{API_PREFIX, API_V0, API_VERSION};

fn r(name: &str) -> Value {
    json!({ "$ref": format!("#/components/schemas/{name}") })
}

fn content(schema: Value) -> Value {
    json!({ "application/json": { "schema": schema } })
}

fn ok(name: &str) -> Value {
    json!({ "description": "ok", "content": content(r(name)) })
}

fn errors() -> Value {
    json!({ "description": "an error with a stable code", "content": content(r("Error")) })
}

/// One operation of the API.
struct Op {
    id: &'static str,
    method: &'static str,
    path: &'static str,
    summary: &'static str,
    auth: bool,
    /// (name, in, schema, required)
    params: Vec<(&'static str, &'static str, Value, bool)>,
    body: Option<Value>,
    responses: Vec<(&'static str, Value)>,
}

fn s() -> Value {
    json!({ "type": "string" })
}

fn ops() -> Vec<Op> {
    let node = || ("node", "path", s(), true);
    let call_id = || ("call_id", "path", s(), true);
    let name = || ("name", "path", s(), true);
    vec![
        Op {
            id: "getVersion",
            method: "get",
            path: "/version",
            auth: false,
            summary: "The API version, its prefix and aliases",
            params: vec![],
            body: None,
            responses: vec![("200", ok("Version"))],
        },
        Op {
            id: "loginOpenId",
            method: "post",
            path: "/login/openid",
            auth: false,
            summary: "Exchange a Matrix OpenID token (checked against the person's own homeserver, any server) for a session token",
            params: vec![],
            body: Some(r("OpenIdLogin")),
            responses: vec![("200", ok("Session")), ("401", errors())],
        },
        Op {
            id: "whoami",
            method: "get",
            path: "/whoami",
            auth: true,
            summary: "The signed-in person",
            params: vec![],
            body: None,
            responses: vec![("200", ok("Whoami"))],
        },
        Op {
            id: "getKinds",
            method: "get",
            path: "/kinds",
            auth: true,
            summary: "The active kind set",
            params: vec![],
            body: None,
            responses: vec![("200", ok("KindSet"))],
        },
        Op {
            id: "listActions",
            method: "get",
            path: "/actions",
            auth: true,
            summary: "The catalog: every action (built-in and capabilities'), with its input schema",
            params: vec![],
            body: None,
            responses: vec![("200", ok("Catalog"))],
        },
        Op {
            id: "getAction",
            method: "get",
            path: "/actions/{name}",
            auth: true,
            summary: "One action of the catalog",
            params: vec![name()],
            body: None,
            responses: vec![("200", ok("Action")), ("404", errors())],
        },
        Op {
            id: "callAction",
            method: "post",
            path: "/actions/{name}",
            auth: true,
            summary: "Run any action of the catalog through the single write path (body: its input); 202 when held",
            params: vec![name()],
            body: Some(json!({ "type": "object" })),
            responses: vec![
                ("200", ok("CallDone")),
                ("202", ok("CallHeld")),
                ("400", errors()),
                ("401", errors()),
                ("403", errors()),
                ("404", errors()),
                ("409", errors()),
                ("503", errors()),
            ],
        },
        Op {
            id: "uploadActionPackage",
            method: "post",
            path: "/action-packages",
            auth: true,
            summary: "Send a package (a zip of an action's folder: multipart field package, or the zip as the body) before action.create or action.update; answers its upload id. Nothing is added until that call goes through",
            params: vec![],
            body: None,
            responses: vec![
                ("201", ok("ActionUpload")),
                ("400", errors()),
                ("401", errors()),
                ("413", errors()),
            ],
        },
        Op {
            id: "actionWidgetFile",
            method: "get",
            path: "/action-widgets/{id}/{path}",
            auth: false,
            summary: "A file of a received action's widget, served on the widgets' origin only ([widgets] origin)",
            params: vec![("id", "path", s(), true), ("path", "path", s(), true)],
            body: None,
            responses: vec![
                ("200", json!({ "description": "a file" })),
                ("404", errors()),
            ],
        },
        Op {
            id: "previewAction",
            method: "post",
            path: "/preview/{name}",
            auth: true,
            summary: "What a call would do, without effect: { structure, impacts[], gate? }",
            params: vec![name()],
            body: Some(json!({ "type": "object" })),
            responses: vec![("200", ok("Preview")), ("400", errors()), ("403", errors())],
        },
        Op {
            id: "getNode",
            method: "get",
            path: "/nodes/{node}",
            auth: true,
            summary: "One space, by slug~key, former slug or key (hidden ones answer 404)",
            params: vec![node()],
            body: None,
            responses: vec![("200", ok("Node")), ("404", errors())],
        },
        Op {
            id: "getTree",
            method: "get",
            path: "/tree",
            auth: true,
            summary: "The visible tree, depth first, paginated",
            params: vec![
                ("root", "query", s(), false),
                ("cursor", "query", s(), false),
                (
                    "limit",
                    "query",
                    json!({ "type": "integer", "minimum": 1, "maximum": 2000 }),
                    false,
                ),
            ],
            body: None,
            responses: vec![("200", ok("TreePage")), ("404", errors())],
        },
        Op {
            id: "search",
            method: "get",
            path: "/search",
            auth: true,
            summary: "Spaces the person sees whose name or slug holds every word of q",
            params: vec![
                ("q", "query", s(), false),
                ("root", "query", s(), false),
                ("kind", "query", s(), false),
                ("archived", "query", json!({ "type": "boolean" }), false),
                (
                    "limit",
                    "query",
                    json!({ "type": "integer", "minimum": 1, "maximum": 500 }),
                    false,
                ),
            ],
            body: None,
            responses: vec![("200", ok("SearchPage")), ("404", errors())],
        },
        Op {
            id: "can",
            method: "get",
            path: "/can",
            auth: true,
            summary: "Whether a person holds a permission on a space, and why",
            params: vec![
                ("permission", "query", s(), true),
                ("node", "query", s(), true),
                ("user", "query", s(), false),
            ],
            body: None,
            responses: vec![("200", ok("Can")), ("404", errors())],
        },
        Op {
            id: "canMany",
            method: "post",
            path: "/can",
            auth: true,
            summary: "Several checks for the signed-in person in one request (at most 100), answered in the same order; a space unknown or hidden answers allowed: false, code: not_found",
            params: vec![],
            body: Some(r("CanChecks")),
            responses: vec![
                ("200", ok("CanResults")),
                ("400", errors()),
                ("401", errors()),
            ],
        },
        Op {
            id: "listApprovals",
            method: "get",
            path: "/approvals",
            auth: true,
            summary: "The held calls the person may decide (decisions are sent from their own device)",
            params: vec![],
            body: None,
            responses: vec![("200", ok("Approvals"))],
        },
        Op {
            id: "listAlways",
            method: "get",
            path: "/approvals/always",
            auth: true,
            summary: "The person's agreements given for good (always allow here), on a space and above it with node; taken back by approval.forget",
            params: vec![("node", "query", s(), false)],
            body: None,
            responses: vec![("200", ok("Always")), ("404", errors())],
        },
        Op {
            id: "getApproval",
            method: "get",
            path: "/approvals/{call_id}",
            auth: true,
            summary: "One held call with its history, for who asked it or may decide it",
            params: vec![call_id()],
            body: None,
            responses: vec![("200", ok("ApprovalDetail")), ("404", errors())],
        },
        Op {
            id: "listCalls",
            method: "get",
            path: "/calls",
            auth: true,
            summary: "The person's own calls (journal), newest first, paginated",
            params: vec![
                ("cursor", "query", s(), false),
                (
                    "limit",
                    "query",
                    json!({ "type": "integer", "minimum": 1, "maximum": 500 }),
                    false,
                ),
            ],
            body: None,
            responses: vec![("200", ok("CallsPage"))],
        },
        Op {
            id: "getCall",
            method: "get",
            path: "/calls/{call_id}",
            auth: true,
            summary: "One of the person's calls, with its held call when it waited",
            params: vec![call_id()],
            body: None,
            responses: vec![("200", ok("CallDetail")), ("404", errors())],
        },
        Op {
            id: "listDelegations",
            method: "get",
            path: "/delegations",
            auth: true,
            summary: "The delegations the account gave (to its agents) and received (as an agent), newest first; live ones unless all=true",
            params: vec![("all", "query", json!({ "type": "boolean" }), false)],
            body: None,
            responses: vec![("200", ok("Delegations")), ("401", errors())],
        },
        Op {
            id: "listChannels",
            method: "get",
            path: "/channels",
            auth: true,
            summary: "The connector's accounts (stroma-20): each channel's id, platform, label, sheet of capabilities and how people reach it in private (contact)",
            params: vec![],
            body: None,
            responses: vec![("200", ok("Channels")), ("401", errors())],
        },
        Op {
            id: "listChannelLinks",
            method: "get",
            path: "/channels/links",
            auth: true,
            summary: "The live links of outside places to spaces the person sees (all, or one space's)",
            params: vec![("node", "query", s(), false)],
            body: None,
            responses: vec![
                ("200", ok("ChannelLinks")),
                ("401", errors()),
                ("404", errors()),
            ],
        },
        Op {
            id: "listChannelIdentities",
            method: "get",
            path: "/channels/identities",
            auth: true,
            summary: "The outside accounts linked to the signed-in account (never their sessions)",
            params: vec![],
            body: None,
            responses: vec![("200", ok("ChannelIdentities")), ("401", errors())],
        },
        Op {
            id: "getChannelInvite",
            method: "get",
            path: "/channels/links/{id}/invite",
            auth: true,
            summary: "Where people join a live linked place again (an invitation link; null when the service gives none), for who sees its space",
            params: vec![("id", "path", s(), true)],
            body: None,
            responses: vec![
                ("200", ok("ChannelInvite")),
                ("401", errors()),
                ("404", errors()),
                ("502", errors()),
            ],
        },
        Op {
            id: "listChannelHosts",
            method: "get",
            path: "/channels/hosts",
            auth: true,
            summary: "The hosts (a Discord server) attached to a space or a space above it, where channel.create_place makes its place",
            params: vec![("node", "query", s(), true)],
            body: None,
            responses: vec![
                ("200", ok("ChannelHosts")),
                ("401", errors()),
                ("404", errors()),
            ],
        },
        Op {
            id: "getChannelLink",
            method: "get",
            path: "/channels/link/{token}",
            auth: false,
            summary: "What an application's linking page shows before its button: the channel and the outside account's name behind a one-time link of `link` (nothing is used)",
            params: vec![("token", "path", s(), true)],
            body: None,
            responses: vec![("200", ok("ChannelLinkToken")), ("404", errors())],
        },
        Op {
            id: "getChannelConnect",
            method: "get",
            path: "/channels/connect/{token}",
            auth: false,
            summary: "The choice behind a one-time link of !connect: the spaces its person may connect the place to, each with who of the place would see it without being a member",
            params: vec![("token", "path", s(), true)],
            body: None,
            responses: vec![("200", ok("ChannelChoice")), ("404", errors())],
        },
        Op {
            id: "postChannelConnect",
            method: "post",
            path: "/channels/connect/{token}",
            auth: false,
            summary: "Connects the place of a one-time link of !connect to a space (channel.link, as its person; once)",
            params: vec![("token", "path", s(), true)],
            body: Some(obj(&["node"], json!({ "node": s() }))),
            responses: vec![
                ("200", ok("CallDone")),
                ("202", ok("CallHeld")),
                ("403", errors()),
                ("404", errors()),
            ],
        },
        Op {
            id: "installChannel",
            method: "post",
            path: "/channels/{channel}/install",
            auth: true,
            summary: "The address of the service's installation of the connector in a host (a Discord server), for a space; its way back attaches the host (channel.attach_host) and links who installs",
            params: vec![("channel", "path", s(), true)],
            body: Some(obj(&["node"], json!({ "node": s() }))),
            responses: vec![
                ("200", ok("SignInUrl")),
                ("400", errors()),
                ("401", errors()),
                ("404", errors()),
            ],
        },
        Op {
            id: "channelIdentitySignIn",
            method: "post",
            path: "/channels/{channel}/identity",
            auth: true,
            summary: "The address of the service's own sign-in (oauth_identity): its way back links the person's outside account (then her sign-in gives the connector her session)",
            params: vec![("channel", "path", s(), true)],
            body: None,
            responses: vec![
                ("200", ok("SignInUrl")),
                ("400", errors()),
                ("401", errors()),
                ("404", errors()),
            ],
        },
        Op {
            id: "listCapabilities",
            method: "get",
            path: "/capabilities",
            auth: true,
            summary: "The loaded capability manifests (actions, account kind, secret field names, widget)",
            params: vec![],
            body: None,
            responses: vec![("200", ok("Capabilities"))],
        },
        Op {
            id: "capabilitiesAt",
            method: "get",
            path: "/capabilities/at/{node}",
            auth: true,
            summary: "What holds on a space: each instance, where it was enabled, settings, account field names",
            params: vec![node()],
            body: None,
            responses: vec![("200", ok("CapabilitiesAt")), ("404", errors())],
        },
        Op {
            id: "capabilityWhere",
            method: "get",
            path: "/capabilities/{name}/where",
            auth: true,
            summary: "The spaces the person sees where a capability is enabled",
            params: vec![name()],
            body: None,
            responses: vec![("200", ok("CapabilityWhere")), ("404", errors())],
        },
        Op {
            id: "listAccounts",
            method: "get",
            path: "/accounts",
            auth: true,
            summary: "The person's own accounts (field names, never values)",
            params: vec![],
            body: None,
            responses: vec![("200", ok("Accounts"))],
        },
        Op {
            id: "connectAccount",
            method: "post",
            path: "/accounts/{capability}/connect",
            auth: true,
            summary: "Start connecting one's account by OAuth: { authorize_url, redirect_uri }",
            params: vec![("capability", "path", s(), true)],
            body: None,
            responses: vec![("200", ok("Connect")), ("404", errors())],
        },
        Op {
            id: "accountCallback",
            method: "get",
            path: "/accounts/callback",
            auth: false,
            summary: "The OAuth provider's redirect (a page for the person)",
            params: vec![
                ("state", "query", s(), false),
                ("code", "query", s(), false),
            ],
            body: None,
            responses: vec![("200", json!({ "description": "a page" }))],
        },
        Op {
            id: "getOpenApi",
            method: "get",
            path: "/openapi.json",
            auth: false,
            summary: "This description",
            params: vec![],
            body: None,
            responses: vec![("200", json!({ "description": "OpenAPI 3.1" }))],
        },
        Op {
            id: "widgetTree",
            method: "get",
            path: "/widgets/tree/{file}",
            auth: false,
            summary: "The Tree widget (index.html)",
            params: vec![("file", "path", s(), true)],
            body: None,
            responses: vec![("200", json!({ "description": "a file" }))],
        },
        Op {
            id: "widgetAction",
            method: "get",
            path: "/widgets/action/{file}",
            auth: false,
            summary: "The Actions widget, the generic form of every action (index.html?action=<id>)",
            params: vec![("file", "path", s(), true)],
            body: None,
            responses: vec![("200", json!({ "description": "a file" }))],
        },
        Op {
            id: "widgetSdk",
            method: "get",
            path: "/widgets/sdk/{file}",
            auth: false,
            summary: "The widget SDK, @matrix-stroma/widget-sdk (index.js, index.d.ts), to any origin",
            params: vec![("file", "path", s(), true)],
            body: None,
            responses: vec![("200", json!({ "description": "a file" }))],
        },
    ]
}

fn obj(required: &[&str], props: Value) -> Value {
    json!({ "type": "object", "required": required, "properties": props })
}

fn schemas() -> Value {
    let str_ = s;
    let int = || json!({ "type": "integer" });
    let boolean = || json!({ "type": "boolean" });
    let nullable = |t: &str| json!({ "type": [t, "null"] });
    let arr = |items: Value| json!({ "type": "array", "items": items });
    let node_props = json!({
        "id": str_(), "key": str_(), "slug": str_(), "name": str_(), "kind": str_(),
        "parents": arr(str_()), "archived": boolean(), "archived_effective": boolean(),
        "hydration": str_(), "room_id": nullable("string"), "origin": nullable("string"),
        "link": nullable("string"), "version": int(),
    });
    let node_req = [
        "id",
        "key",
        "slug",
        "name",
        "kind",
        "parents",
        "archived",
        "archived_effective",
        "hydration",
        "version",
    ];
    let with = |extra: Value| {
        let mut p = node_props.clone();
        if let (Some(m), Some(e)) = (p.as_object_mut(), extra.as_object()) {
            m.extend(e.clone());
        }
        p
    };
    let held_props = json!({
        "call_id": str_(), "action": str_(), "actor": r("CallActor"), "input": json!({}),
        "node": nullable("string"),
        "by": json!({ "type": "object", "properties": { "permission": str_(), "user": str_() } }),
        "reason": str_(),
        "state": json!({ "enum": ["pending", "approved", "running", "done", "failed", "rejected", "expired", "cancelled"] }),
        "held_at_ms": int(), "expires_at_ms": int(), "decided_by": nullable("string"),
        "decided_at_ms": nullable("integer"), "note": nullable("string"), "output": json!({}), "flow": str_(),
        "level": json!({ "enum": ["device", "server"], "description": "What a decision needs: a verified device, or the session" }),
    });
    let held_req = [
        "call_id",
        "action",
        "actor",
        "input",
        "by",
        "reason",
        "state",
        "held_at_ms",
        "expires_at_ms",
        "flow",
    ];
    let call_props = json!({
        "call_id": str_(), "action": str_(), "actor": r("CallActor"), "input": json!({}),
        "status": json!({ "enum": ["rejected", "refused", "denied", "held", "done", "failed"] }),
        "reason": nullable("string"), "output": json!({}), "at_ms": int(),
    });
    let call_req = ["call_id", "action", "actor", "input", "status", "at_ms"];
    let extend = |base: &Value, extra: Value| {
        let mut p = base.clone();
        if let (Some(m), Some(e)) = (p.as_object_mut(), extra.as_object()) {
            m.extend(e.clone());
        }
        p
    };
    let mut m = Map::new();
    m.insert("Error".into(), obj(&["code", "error"], json!({
            "code": json!({ "type": "string", "description": "stable: unauthorized, invalid_input, kind_not_offered, refused, denied, out_of_scope, unknown_action, not_found, openid, openid_mismatch, store, a rule of the graph (cycle, archived…)" }),
            "error": str_(), "status": str_(), "call_id": str_(),
        })));
    m.insert("Version".into(), obj(&["api", "prefix", "aliases", "server", "event_ns"], json!({
            "api": str_(), "prefix": str_(), "aliases": arr(str_()), "server": str_(),
            "event_ns": json!({ "type": "string", "description": "prefix of Stroma's Matrix events (structured requests in command centers)" }),
        })));
    m.insert("OpenIdLogin".into(), obj(&["access_token", "matrix_server_name"], json!({
            "access_token": str_(), "matrix_server_name": str_(),
            "token_type": json!({ "const": "Bearer" }), "expires_in": int(),
            "user_id": json!({ "type": "string", "description": "who the client expects: a token of another account is refused (openid_mismatch)" }),
        })));
    m.insert(
        "Session".into(),
        obj(
            &["token", "user_id", "expires_in"],
            json!({
                "token": str_(), "user_id": str_(), "expires_in": int(),
            }),
        ),
    );
    m.insert(
        "Whoami".into(),
        obj(
            &["user_id", "kind"],
            json!({ "user_id": str_(), "kind": json!({ "enum": ["person", "agent"] }) }),
        ),
    );
    m.insert(
        "KindSet".into(),
        json!({ "type": "object", "additionalProperties": true }),
    );
    m.insert("Action".into(), obj(&["name", "version", "summary", "mutates", "input_schema"], json!({
            "name": str_(), "version": int(), "summary": str_(), "mutates": boolean(),
            "input_schema": json!({ "type": "object", "description": "JSON Schema (2020-12) with x-stroma: version, targets, command, category…" }),
            "command": nullable("string"), "aliases": arr(str_()), "former_names": arr(str_()),
            "label": nullable("string"), "done": nullable("string"),
            "category": json!({ "enum": ["main", "expert", "internal"] }), "journal": boolean(),
            "executor": json!({ "enum": ["builtin", "http", "actions"] }), "socle": boolean(),
            "depends_on": arr(str_()), "args": arr(str_()),
        })));
    m.insert("ActionUpload".into(), obj(&["upload", "size", "action", "files"], json!({
            "upload": str_(), "size": int(), "files": arr(str_()), "next": str_(),
            "action": obj(&["id"], json!({
                "id": str_(), "version": int(), "command": nullable("string"), "category": str_(),
                "executor": str_(), "depends_on": arr(str_()),
            })),
        })));
    m.insert(
        "Catalog".into(),
        obj(&["actions"], json!({ "actions": arr(r("Action")) })),
    );
    m.insert(
        "CallDone".into(),
        obj(
            &["status", "call_id", "changes", "output"],
            json!({
                "status": json!({ "const": "done" }), "call_id": str_(), "node": nullable("string"),
                "changes": arr(json!({})), "output": json!({}),
            }),
        ),
    );
    m.insert(
        "CallHeld".into(),
        obj(
            &["status", "call_id", "reason"],
            json!({
                "status": json!({ "const": "held" }), "call_id": str_(), "reason": str_(),
            }),
        ),
    );
    m.insert("Preview".into(), obj(&["structure", "impacts"], json!({
            "structure": json!({}), "impacts": arr(json!({})),
            "gate": json!({ "type": "object", "properties": {
                "decision": str_(), "reason": str_(), "approver": str_(), "approvers": arr(str_()) } }),
        })));
    m.insert(
        "Node".into(),
        obj(&node_req, with(json!({ "slug_match": json!({}) }))),
    );
    m.insert(
        "TreeEntry".into(),
        obj(
            &[&node_req[..], &["depth"]].concat(),
            with(json!({
                "depth": int(), "parent": nullable("string"),
                "visibility": json!({ "enum": ["private", "internal", "public"] }),
            })),
        ),
    );
    m.insert(
        "TreePage".into(),
        obj(
            &["nodes", "total"],
            json!({
                "nodes": arr(r("TreeEntry")), "total": int(), "next_cursor": nullable("string"),
            }),
        ),
    );
    m.insert(
        "SearchHit".into(),
        obj(
            &[&node_req[..], &["path"]].concat(),
            with(json!({ "path": arr(str_()) })),
        ),
    );
    m.insert(
        "SearchPage".into(),
        obj(
            &["nodes", "total"],
            json!({ "nodes": arr(r("SearchHit")), "total": int() }),
        ),
    );
    m.insert("Can".into(), obj(&["user", "permission", "node", "allowed", "reason", "path"], json!({
            "user": str_(), "permission": str_(), "node": str_(), "allowed": boolean(), "reason": str_(),
            "path": arr(str_()),
        })));
    m.insert("CanChecks".into(), obj(&["checks"], json!({
            "checks": json!({ "type": "array", "maxItems": 100, "items": obj(&["permission", "node"], json!({
                "permission": str_(), "node": str_() })) }),
        })));
    m.insert("CanResults".into(), obj(&["user", "results"], json!({
            "user": str_(),
            "results": arr(obj(&["permission", "node", "allowed", "reason", "path"], json!({
                "permission": str_(), "node": str_(), "allowed": boolean(), "reason": str_(), "path": arr(str_()),
                "code": json!({ "type": "string", "description": "not_found: the space is unknown or hidden from the person" }),
            }))),
        })));
    m.insert(
        "CallActor".into(),
        obj(
            &["user", "kind"],
            json!({
                "user": str_(), "kind": json!({ "enum": ["person", "agent"] }),
                "via": json!({ "enum": ["server", "device"] }),
                "agent": json!({ "type": "string", "description": "The agent's own account, when an agent called for user (a delegation)" }),
                "through": json!({ "type": "string", "description": "The capability's call whose bounded token made this one, sent by the person from her device (its proof carried)" }),
            }),
        ),
    );
    m.insert("HeldCall".into(), obj(&held_req, held_props.clone()));
    m.insert(
        "Approvals".into(),
        obj(&["approvals"], json!({ "approvals": arr(r("HeldCall")) })),
    );
    m.insert(
        "Always".into(),
        obj(
            &["always"],
            json!({ "always": arr(obj(&["id", "action", "at_ms"], json!({
                "id": str_(), "action": str_(), "label": nullable("string"), "node": nullable("string"),
                "node_name": nullable("string"), "call_id": str_(), "at_ms": int(),
            }))) }),
        ),
    );
    m.insert("ApprovalDetail".into(), obj(&held_req, extend(&held_props, json!({
            "history": arr(obj(&["at_ms", "event"], json!({
                "at_ms": int(), "event": str_(), "by": nullable("string"), "detail": nullable("string") }))),
            "may_decide": boolean(),
        }))));
    m.insert("Call".into(), obj(&call_req, call_props.clone()));
    m.insert(
        "CallsPage".into(),
        obj(
            &["calls"],
            json!({ "calls": arr(r("Call")), "next_cursor": nullable("string") }),
        ),
    );
    m.insert(
        "Delegation".into(),
        obj(
            &["id", "from", "agent", "node", "actions", "created_at_ms", "expires_at_ms", "live"],
            json!({
                "id": str_(), "from": str_(), "agent": str_(),
                "node": json!({ "type": "string", "description": "The key of the space where it holds, and below" }),
                "actions": arr(json!({ "type": "string", "description": "An action, prefix.* or *" })),
                "note": nullable("string"), "created_at_ms": int(), "expires_at_ms": int(),
                "revoked_at_ms": nullable("integer"), "live": boolean(),
            }),
        ),
    );
    m.insert(
        "Delegations".into(),
        obj(
            &["given", "received"],
            json!({ "given": arr(r("Delegation")), "received": arr(r("Delegation")) }),
        ),
    );
    m.insert(
        "CallDetail".into(),
        obj(
            &call_req,
            extend(&call_props, json!({ "held": r("HeldCall") })),
        ),
    );
    m.insert("Manifest".into(), obj(&["name"], json!({
            "name": str_(), "summary": str_(), "account": json!({ "enum": ["none", "space", "user"] }),
            "actions": arr(json!({ "type": "object" })), "secrets": arr(str_()),
            "widget": json!({ "type": "object", "properties": { "url": str_(), "name": str_() } }),
        })));
    m.insert(
        "Capabilities".into(),
        obj(
            &["capabilities"],
            json!({ "capabilities": arr(r("Manifest")) }),
        ),
    );
    m.insert("CapabilitiesAt".into(), obj(&["node", "capabilities"], json!({
            "node": str_(),
            "capabilities": arr(obj(&["capability", "instance", "enabled", "installed_on"], json!({
                "capability": str_(), "instance": str_(), "enabled": boolean(), "installed_on": str_(),
                "settings": json!({}), "account_kind": str_(),
                "account": json!({ "type": ["object", "null"], "properties": {
                    "set_on": json!({}), "fields": arr(str_()), "updated_at_ms": int() } }),
            }))),
        })));
    m.insert("CapabilityWhere".into(), obj(&["capability", "spaces"], json!({
            "capability": str_(),
            "spaces": arr(obj(&["node", "id", "name", "kind", "instance"], json!({
                "node": str_(), "id": str_(), "name": str_(), "kind": str_(), "instance": str_() }))),
        })));
    m.insert(
        "Accounts".into(),
        obj(
            &["accounts"],
            json!({
                "accounts": arr(obj(&["capability", "fields"], json!({
                    "capability": str_(), "fields": arr(str_()), "updated_at_ms": int(),
                    "settings": nullable("object") }))),
            }),
        ),
    );
    m.insert(
        "Channels".into(),
        obj(
            &["channels"],
            json!({ "channels": arr(obj(&["id", "platform", "label", "caps"], json!({
                "id": str_(), "platform": str_(), "label": str_(),
                "contact": json!({ "type": ["object", "null"], "description": "How people reach the account in private (a number and its link: number, url), as configured or as the service says" }),
                "caps": json!({ "type": "object", "description": "The sheet of capabilities: impersonate, edit, edit_secs, commands, create_place, host, place_acl, oauth_identity, history_import, join_approval, max_len, markdown, rate, coalesce_ms" }),
            }))) }),
        ),
    );
    m.insert(
        "ChannelLinks".into(),
        obj(
            &["links"],
            json!({ "links": arr(obj(&["id", "node", "channel", "place", "live"], json!({
                "id": str_(), "node": str_(), "channel": str_(), "place": str_(), "place_name": str_(),
                "host": nullable("string"), "created_place": boolean(), "created_by": str_(), "created_at_ms": int(),
                "ended_at_ms": nullable("integer"), "live": boolean(),
            }))) }),
        ),
    );
    m.insert(
        "ChannelIdentities".into(),
        obj(
            &["identities"],
            json!({ "identities": arr(obj(&["platform", "external_id", "user", "device_id"], json!({
                "platform": str_(), "external_id": str_(), "user": str_(), "device_id": str_(), "name": str_(),
                "created_at_ms": int(),
            }))) }),
        ),
    );
    m.insert(
        "ChannelChoice".into(),
        obj(
            &["channel", "place", "user", "nodes", "members"],
            json!({
                "channel": str_(), "place": str_(), "user": str_(),
                "nodes": arr(obj(&["id", "key", "name", "kind", "outsiders"], json!({
                    "id": str_(), "key": str_(), "name": str_(), "kind": str_(), "outsiders": arr(str_()) }))),
                "members": arr(obj(&["id", "name"], json!({ "id": str_(), "name": str_(), "linked_as": nullable("string") }))),
            }),
        ),
    );
    m.insert(
        "ChannelInvite".into(),
        obj(
            &["link", "channel", "invite"],
            json!({ "link": str_(), "channel": str_(), "invite": nullable("string") }),
        ),
    );
    m.insert(
        "ChannelHosts".into(),
        obj(
            &["hosts"],
            json!({ "hosts": arr(obj(&["channel", "host", "node", "here"], json!({
                "channel": str_(), "host": str_(), "node": str_(), "here": boolean(), "created_at_ms": int(),
            }))) }),
        ),
    );
    m.insert(
        "ChannelLinkToken".into(),
        obj(
            &["channel", "label", "name"],
            json!({ "channel": str_(), "label": str_(), "name": str_(), "expires_at_ms": int() }),
        ),
    );
    m.insert("SignInUrl".into(), obj(&["url"], json!({ "url": str_() })));
    m.insert(
        "Connect".into(),
        obj(
            &["authorize_url", "redirect_uri"],
            json!({ "authorize_url": str_(), "redirect_uri": str_() }),
        ),
    );
    Value::Object(m)
}

pub fn document() -> Value {
    let mut paths = Map::new();
    for op in ops() {
        let mut o = json!({
            "operationId": op.id,
            "summary": op.summary,
            "responses": op.responses.into_iter().map(|(k, v)| (k.to_owned(), v)).collect::<Map<_, _>>(),
        });
        if op.auth {
            o["security"] = json!([{ "session": [] }]);
        }
        if !op.params.is_empty() {
            o["parameters"] = op
                .params
                .into_iter()
                .map(|(n, at, schema, required)| json!({ "name": n, "in": at, "required": required, "schema": schema }))
                .collect();
        }
        if let Some(b) = op.body {
            o["requestBody"] = json!({ "required": true, "content": content(b) });
        }
        if let Some(m) = paths
            .entry(format!("{API_PREFIX}{}", op.path))
            .or_insert_with(|| json!({}))
            .as_object_mut()
        {
            m.insert(op.method.to_owned(), o);
        }
    }
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Stroma API",
            "version": API_VERSION,
            "description": format!("Stable API of Stroma. {API_V0} is an alias of the same routes, kept while widgets use it. Every write is POST {API_PREFIX}/actions/{{name}} with the action's input, checked by the model (the catalog: GET {API_PREFIX}/actions)."),
            "license": { "name": "Apache-2.0" },
        },
        "components": {
            "securitySchemes": { "session": { "type": "http", "scheme": "bearer" } },
            "schemas": schemas(),
        },
        "paths": paths,
    })
}

pub async fn openapi() -> Json<Value> {
    Json(document())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/openapi-v1.json");

    #[test]
    fn docs_openapi_v1_is_the_served_document() {
        let text = serde_json::to_string_pretty(&document()).unwrap() + "\n";
        if std::env::var_os("STROMA_WRITE_OPENAPI").is_some() {
            std::fs::write(FILE, &text).unwrap();
        }
        let saved = std::fs::read_to_string(FILE).unwrap_or_default();
        assert!(
            saved == text,
            "docs/openapi-v1.json differs from the served document: STROMA_WRITE_OPENAPI=1 cargo test -p stroma-api"
        );
    }

    #[test]
    fn every_reference_is_defined_and_ids_are_unique() {
        let doc = document();
        let text = doc.to_string();
        let schemas = doc["components"]["schemas"].as_object().unwrap();
        for part in text.split("#/components/schemas/").skip(1) {
            let name: String = part.chars().take_while(|c| c.is_alphanumeric()).collect();
            assert!(
                schemas.contains_key(&name),
                "{name} is referenced, not defined"
            );
        }
        let mut ids = Vec::new();
        for item in doc["paths"].as_object().unwrap().values() {
            for op in item.as_object().unwrap().values() {
                ids.push(op["operationId"].as_str().unwrap().to_owned());
            }
        }
        let n = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), n);
    }
}
