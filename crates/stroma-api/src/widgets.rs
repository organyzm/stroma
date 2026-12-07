// SPDX-License-Identifier: AGPL-3.0-or-later
//! The "Tree" widget (`widgets/tree/`), embedded in the binary and served at
//! `/_stroma/v0/widgets/tree/…` (same origin as the API: no CORS).

use axum::extract::Path;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

const FILES: [(&str, &str, &str); 5] = [
    (
        "index.html",
        "text/html; charset=utf-8",
        include_str!("../../../widgets/tree/index.html"),
    ),
    (
        "app.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../widgets/tree/app.js"),
    ),
    (
        "model.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../widgets/tree/model.js"),
    ),
    (
        "widget-api.js",
        "text/javascript; charset=utf-8",
        include_str!("../../../widgets/tree/widget-api.js"),
    ),
    (
        "style.css",
        "text/css; charset=utf-8",
        include_str!("../../../widgets/tree/style.css"),
    ),
];

pub async fn tree_file(Path(file): Path<String>) -> Response {
    match FILES.iter().find(|(name, ..)| *name == file) {
        Some((_, mime, body)) => (
            [
                (header::CONTENT_TYPE, *mime),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            *body,
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_the_page_loads_is_served() {
        let index = FILES[0].2;
        for (name, ..) in &FILES[1..] {
            if *name == "model.js" || *name == "widget-api.js" {
                assert!(
                    FILES[1].2.contains(&format!("./{name}")),
                    "app.js imports {name}"
                );
            } else {
                assert!(
                    index.contains(&format!("./{name}")),
                    "index.html loads {name}"
                );
            }
        }
    }
}
