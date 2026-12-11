// SPDX-License-Identifier: AGPL-3.0-or-later
//! Packages of actions (`action.create`, `action.update`): `POST /action-packages`
//! keeps a zip of an action's folder (multipart, field `package`, or the zip as the
//! body) and answers its `upload` id, which the call then names. Nothing is added
//! until that call goes through the write path (its model, its approval).
//!
//! The widgets of received actions are served by `GET /action-widgets/{id}/{*path}`,
//! only to requests for the widgets' own origin (`[widgets] origin` of the daemon's
//! configuration), never on the API's: a received widget never runs where the API's
//! sessions live.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{FromRequest, Multipart, Path, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;
use stroma_actions::received::{MAX_PACKAGE_BYTES, read_package, widget_file};
use stroma_graph::ports::packages::Upload;

use super::{actor, error, store_error};
use crate::ApiState;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// A new upload id: `up_` and 24 characters of `0-9a-z` (from two random UUIDs).
pub fn upload_id() -> String {
    const ALPHABET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = String::from("up_");
    let a = uuid::Uuid::new_v4().as_u128();
    let b = uuid::Uuid::new_v4().as_u128();
    let mut x = a ^ b.rotate_left(64);
    for _ in 0..24 {
        out.push(ALPHABET[(x % 36) as usize] as char);
        x /= 36;
    }
    out
}

/// `POST /action-packages`.
pub async fn upload(State(state): State<ApiState>, headers: HeaderMap, req: Request) -> Response {
    let actor = match actor(&state, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(packages) = state.packages.clone() else {
        return error(
            StatusCode::NOT_FOUND,
            "not_enabled",
            "this Stroma takes no packages of actions",
        );
    };
    let multipart = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("multipart/form-data"));
    let bytes: Vec<u8> = if multipart {
        let mut form = match Multipart::from_request(req, &()).await {
            Ok(m) => m,
            Err(e) => return error(StatusCode::BAD_REQUEST, "invalid_input", e.to_string()),
        };
        let mut found = None;
        loop {
            match form.next_field().await {
                Ok(Some(f)) if matches!(f.name(), Some("package" | "file")) => {
                    match f.bytes().await {
                        Ok(b) => found = Some(b.to_vec()),
                        Err(e) => {
                            return error(StatusCode::BAD_REQUEST, "invalid_input", e.to_string());
                        }
                    }
                    break;
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(e) => return error(StatusCode::BAD_REQUEST, "invalid_input", e.to_string()),
            }
        }
        match found {
            Some(b) => b,
            None => {
                return error(
                    StatusCode::BAD_REQUEST,
                    "invalid_input",
                    "no field package (the zip of the action's folder)",
                );
            }
        }
    } else {
        match Bytes::from_request(req, &()).await {
            Ok(b) => b.to_vec(),
            Err(e) => return error(StatusCode::BAD_REQUEST, "invalid_input", e.to_string()),
        }
    };
    if bytes.len() > MAX_PACKAGE_BYTES {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            format!("a package is at most {MAX_PACKAGE_BYTES} bytes"),
        );
    }
    let pkg = match read_package(&bytes) {
        Ok(p) => p,
        Err(e) => return error(StatusCode::BAD_REQUEST, "invalid_package", e),
    };
    let up = Upload {
        id: upload_id(),
        user: actor.user.to_string(),
        bytes,
        at_ms: now_ms(),
    };
    if let Err(e) = packages.put_upload(&up).await {
        return store_error(&e);
    }
    let m = &pkg.manifest;
    (
        StatusCode::CREATED,
        Json(json!({
            "upload": up.id, "size": up.bytes.len(),
            "action": { "id": m.id, "version": m.version, "command": m.command,
                        "category": m.category.as_str(), "executor": m.executor.as_str(),
                        "depends_on": m.depends_on },
            "files": pkg.files.keys().collect::<Vec<_>>(),
            "next": format!("POST /_stroma/v1/actions/action.create {{\"node\": <your organisation>, \"upload\": \"{}\"}}", up.id),
        })),
    )
        .into_response()
}

fn content_type(path: &str) -> &'static str {
    match path
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        _ => "text/plain; charset=utf-8",
    }
}

/// Host (and port) of an origin, as a Host header carries it.
fn host_of(origin: &str) -> Option<&str> {
    let rest = origin.split_once("://")?.1;
    rest.split(['/', '?', '#']).next().filter(|h| !h.is_empty())
}

/// `GET /action-widgets/{id}/{*path}`: a file of a received action's widget, on the widgets' origin only.
pub async fn widget(
    State(state): State<ApiState>,
    Path((id, path)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let not_here = || {
        error(
            StatusCode::NOT_FOUND,
            "not_found",
            "the widgets of received actions are served on the widgets' origin only ([widgets] origin)",
        )
    };
    let (Some(origin), Some(packages)) = (state.widgets_origin.as_deref(), state.packages.clone())
    else {
        return not_here();
    };
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if host_of(origin) != Some(host) {
        return not_here();
    }
    let path = format!("widget/{}", path.trim_start_matches('/'));
    let pkg = match packages.get(&id).await {
        Ok(Some(p)) => p,
        Ok(None) => return not_here(),
        Err(e) => return store_error(&e),
    };
    match widget_file(&pkg.package, &path) {
        Some(bytes) => (
            [
                (header::CONTENT_TYPE, content_type(&path)),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            bytes,
        )
            .into_response(),
        None => not_here(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_ids_are_long_and_fresh() {
        let a = upload_id();
        assert!(a.starts_with("up_") && a.len() == 27, "{a}");
        assert_ne!(a, upload_id());
        assert_eq!(
            host_of("https://widgets.acme.example"),
            Some("widgets.acme.example")
        );
        assert_eq!(host_of("http://localhost:8091/x"), Some("localhost:8091"));
        assert_eq!(
            content_type("widget/app.mjs"),
            "text/javascript; charset=utf-8"
        );
    }
}
