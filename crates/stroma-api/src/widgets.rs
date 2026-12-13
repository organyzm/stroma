// SPDX-License-Identifier: AGPL-3.0-or-later
//! The "Tree" widget (`widgets/tree/`), the "Actions" widget (`widgets/action/`,
//! the generic form of every action, stroma-16) and the widget SDK (`widgets/sdk/`,
//! `@matrix-stroma/widget-sdk`), embedded in the binary and served at
//! `/_stroma/v0/widgets/tree/…` and `/_stroma/v0/widgets/sdk/…`. The Tree is
//! on the API's origin (no CORS); the SDK is public code that the widgets of
//! capabilities, on their own origins, import as a module: it is served to any
//! origin (`Access-Control-Allow-Origin: *`, no credentials).

use axum::extract::Path;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

const JS: &str = "text/javascript; charset=utf-8";

const TREE: [(&str, &str, &str); 4] = [
    (
        "index.html",
        "text/html; charset=utf-8",
        include_str!("../../../widgets/tree/index.html"),
    ),
    ("app.js", JS, include_str!("../../../widgets/tree/app.js")),
    (
        "model.js",
        JS,
        include_str!("../../../widgets/tree/model.js"),
    ),
    (
        "style.css",
        "text/css; charset=utf-8",
        include_str!("../../../widgets/tree/style.css"),
    ),
];

const ACTION: [(&str, &str, &str); 5] = [
    (
        "index.html",
        "text/html; charset=utf-8",
        include_str!("../../../widgets/action/index.html"),
    ),
    ("app.js", JS, include_str!("../../../widgets/action/app.js")),
    (
        "form.js",
        JS,
        include_str!("../../../widgets/action/form.js"),
    ),
    ("kit.js", JS, include_str!("../../../widgets/action/kit.js")),
    (
        "style.css",
        "text/css; charset=utf-8",
        include_str!("../../../widgets/action/style.css"),
    ),
];

/// Stroma's own faces (stroma-18), the site's: SIL OFL 1.1 (licences in `site/fonts/`).
const FONTS: [(&str, &[u8]); 3] = [
    (
        "grotesk-400.woff2",
        include_bytes!("../../../site/fonts/schibsted-grotesk-latin-400-normal.woff2"),
    ),
    (
        "grotesk-600.woff2",
        include_bytes!("../../../site/fonts/schibsted-grotesk-latin-600-normal.woff2"),
    ),
    (
        "mono-400.woff2",
        include_bytes!("../../../site/fonts/spline-sans-mono-latin-400-normal.woff2"),
    ),
];

const SDK: [(&str, &str, &str); 2] = [
    (
        "index.js",
        JS,
        include_str!("../../../widgets/sdk/index.js"),
    ),
    (
        "index.d.ts",
        "text/plain; charset=utf-8",
        include_str!("../../../widgets/sdk/index.d.ts"),
    ),
];

fn serve(files: &[(&str, &str, &'static str)], file: &str, any_origin: bool) -> Response {
    match files.iter().find(|(name, ..)| *name == file) {
        Some((_, mime, body)) => {
            let mut res = (
                [
                    (header::CONTENT_TYPE, *mime),
                    (header::CACHE_CONTROL, "no-cache"),
                ],
                *body,
            )
                .into_response();
            if any_origin {
                res.headers_mut().insert(
                    header::ACCESS_CONTROL_ALLOW_ORIGIN,
                    header::HeaderValue::from_static("*"),
                );
            }
            res
        }
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

pub async fn tree_file(Path(file): Path<String>) -> Response {
    serve(&TREE, &file, false)
}

pub async fn action_file(Path(file): Path<String>) -> Response {
    serve(&ACTION, &file, false)
}

/// The screen of a socle action in the Actions widget (`actions/stroma/<id>/widget/screen.js`,
/// stroma-18): `/widgets/action/screens/<id>.js`. Only the socle's: a received action's widget
/// is served from another origin (`[widgets] origin`).
pub async fn action_screen(Path(file): Path<String>) -> Response {
    let body = file
        .strip_suffix(".js")
        .and_then(|id| stroma_actions::manifest::socle_file(id, "widget/screen.js"));
    match body {
        Some(b) => serve(&[("screen.js", JS, b)], "screen.js", false),
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

pub async fn action_font(Path(file): Path<String>) -> Response {
    match FONTS.iter().find(|(n, _)| *n == file) {
        Some((_, body)) => (
            [
                (header::CONTENT_TYPE, "font/woff2"),
                (header::CACHE_CONTROL, "max-age=604800"),
            ],
            *body,
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

pub async fn sdk_file(Path(file): Path<String>) -> Response {
    serve(&SDK, &file, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_the_tree_loads_is_served() {
        let index = TREE[0].2;
        let app = TREE[1].2;
        assert!(index.contains("./style.css") && index.contains("./app.js"));
        assert!(app.contains("./model.js"), "app.js imports model.js");
        assert!(
            app.contains("../sdk/index.js"),
            "app.js imports the widget SDK, served next to it"
        );
    }

    #[test]
    fn every_file_the_actions_widget_loads_is_served() {
        let (index, app) = (ACTION[0].2, ACTION[1].2);
        assert!(index.contains("./style.css") && index.contains("./app.js"));
        assert!(app.contains("./form.js") && app.contains("../sdk/index.js"));
        assert!(app.contains("./kit.js") && app.contains("./screens/"));
    }

    #[tokio::test]
    async fn screens_of_the_socle_and_fonts_are_served() {
        let ok = action_screen(Path("space.move.js".into())).await;
        assert_eq!(ok.status(), StatusCode::OK);
        for bad in [
            "space.move",
            "nope.js",
            "../tree/app.js",
            "instance.setup.js",
        ] {
            assert_eq!(
                action_screen(Path(bad.into())).await.status(),
                StatusCode::NOT_FOUND,
                "{bad}"
            );
        }
        assert_eq!(
            action_font(Path("grotesk-400.woff2".into())).await.status(),
            StatusCode::OK
        );
        assert_eq!(
            action_font(Path("x.woff2".into())).await.status(),
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn the_sdk_is_served_to_any_origin() {
        let res = sdk_file(Path("index.js".into())).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
        let res = tree_file(Path("app.js".into())).await;
        assert!(
            !res.headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        );
        assert_eq!(
            sdk_file(Path("../tree/app.js".into())).await.status(),
            StatusCode::NOT_FOUND
        );
    }
}
