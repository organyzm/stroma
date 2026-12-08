// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cross-origin calls from the widgets of capabilities (stroma-08).
//!
//! A capability's widget is served by the capability, from its own origin, and
//! calls the API with the person's session (`Authorization: Bearer`, never a
//! cookie). The API answers those origins only: the widgets' origins (from the
//! manifests) and `[api] cors_origins`. Preflights (`OPTIONS` with
//! `Access-Control-Request-Method`) are answered here; other origins get no
//! CORS header (the browser keeps the answer from the page).

use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// `router` answering cross-origin calls from `origins` (`https://host[:port]`).
pub fn with_cors(router: Router, origins: Vec<String>) -> Router {
    if origins.is_empty() {
        return router;
    }
    let origins = Arc::new(origins);
    router.layer(axum::middleware::from_fn(
        move |req: Request, next: Next| {
            let origins = origins.clone();
            async move { cors(&origins, req, next).await }
        },
    ))
}

fn allowed<'a>(origins: &[String], origin: Option<&'a str>) -> Option<&'a str> {
    origin.filter(|o| origins.iter().any(|a| a == o))
}

async fn cors(origins: &[String], req: Request, next: Next) -> Response {
    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let ok = allowed(origins, origin.as_deref()).map(str::to_owned);
    if req.method() == Method::OPTIONS
        && req
            .headers()
            .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD)
    {
        let mut res = StatusCode::NO_CONTENT.into_response();
        if let Some(o) = &ok {
            let h = res.headers_mut();
            set(h, header::ACCESS_CONTROL_ALLOW_ORIGIN, o);
            set(h, header::ACCESS_CONTROL_ALLOW_METHODS, "GET, POST");
            set(
                h,
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                "authorization, content-type",
            );
            set(h, header::ACCESS_CONTROL_MAX_AGE, "600");
            set(h, header::VARY, "Origin");
        }
        return res;
    }
    let mut res = next.run(req).await;
    if let Some(o) = &ok {
        let h = res.headers_mut();
        set(h, header::ACCESS_CONTROL_ALLOW_ORIGIN, o);
        h.append(header::VARY, HeaderValue::from_static("Origin"));
    }
    res
}

fn set(h: &mut axum::http::HeaderMap, name: header::HeaderName, value: &str) {
    if let Ok(v) = HeaderValue::from_str(value) {
        h.insert(name, v);
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::routing::post;
    use tower::ServiceExt;

    use super::*;

    fn app() -> Router {
        with_cors(
            Router::new().route("/x", post(|| async { "ok" })),
            vec!["https://mail.acme.example".into()],
        )
    }

    #[tokio::test]
    async fn only_the_widgets_origins_are_answered() {
        let pre = |origin: &str| {
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/x")
                .header(header::ORIGIN, origin)
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                .body(Body::empty())
                .unwrap()
        };
        let res = app()
            .oneshot(pre("https://mail.acme.example"))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            res.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "https://mail.acme.example"
        );
        assert!(
            res.headers()[header::ACCESS_CONTROL_ALLOW_HEADERS]
                .to_str()
                .unwrap()
                .contains("authorization")
        );
        let res = app().oneshot(pre("https://evil.example")).await.unwrap();
        assert!(
            !res.headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        );

        let call = |origin: &str| {
            Request::builder()
                .method(Method::POST)
                .uri("/x")
                .header(header::ORIGIN, origin)
                .body(Body::empty())
                .unwrap()
        };
        let res = app()
            .oneshot(call("https://mail.acme.example"))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "https://mail.acme.example"
        );
        let res = app().oneshot(call("https://evil.example")).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK, "the server still answers…");
        assert!(
            !res.headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            "…but the browser keeps it from the page"
        );
    }
}
