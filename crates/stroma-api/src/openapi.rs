// SPDX-License-Identifier: AGPL-3.0-or-later
//! `GET /_stroma/v0/openapi.json`: a description of the API (OpenAPI 3.1).
//! Action inputs are described by the catalog (`GET /_stroma/v0/actions`,
//! `schemas/actions/`).

use axum::Json;
use serde_json::{Value, json};

use crate::API_PREFIX;

pub fn document() -> Value {
    let p = |s: &str| format!("{API_PREFIX}{s}");
    let secured = json!([{ "session": [] }]);
    let mut paths = serde_json::Map::new();
    let mut add = |path: String, method: &str, summary: &str, auth: bool| {
        let mut op = json!({ "summary": summary, "responses": { "200": { "description": "ok" } } });
        if auth {
            op["security"] = secured.clone();
        }
        if let Some(o) = paths
            .entry(path)
            .or_insert_with(|| json!({}))
            .as_object_mut()
        {
            o.insert(method.to_owned(), op);
        }
    };
    add(
        p("/login/openid"),
        "post",
        "Exchange a Matrix OpenID token (checked against the person's own homeserver) for a session token",
        false,
    );
    add(p("/whoami"), "get", "The signed-in person", true);
    add(p("/kinds"), "get", "The active kind set", true);
    add(
        p("/actions"),
        "get",
        "The catalog of actions, with their input schemas",
        true,
    );
    add(
        p("/actions/{name}"),
        "post",
        "Run an action (body: its input) through the single write path; 202 when held",
        true,
    );
    add(
        p("/preview/{name}"),
        "post",
        "Preview an action: { structure, impacts[] }",
        true,
    );
    add(
        p("/nodes/{node}"),
        "get",
        "One space, by slug~key, former slug or key",
        true,
    );
    add(
        p("/tree"),
        "get",
        "The tree, depth first, paginated (root, cursor, limit)",
        true,
    );
    add(
        p("/widgets/tree/{file}"),
        "get",
        "The Tree widget (index.html)",
        false,
    );
    add(
        p("/widgets/sdk/{file}"),
        "get",
        "The widget SDK, @stroma/widget-sdk (index.js, index.d.ts), to any origin",
        false,
    );
    json!({
        "openapi": "3.1.0",
        "info": { "title": "Stroma API", "version": "0", "license": { "name": "Apache-2.0" } },
        "components": { "securitySchemes": { "session": { "type": "http", "scheme": "bearer" } } },
        "paths": paths,
    })
}

pub async fn openapi() -> Json<Value> {
    Json(document())
}
