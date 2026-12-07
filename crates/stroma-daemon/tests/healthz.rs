// SPDX-License-Identifier: AGPL-3.0-or-later
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use stroma_daemon::config::{Config, Env};
use stroma_daemon::wiring::{AppState, router};
use tower::ServiceExt;

struct NoEnv;

impl Env for NoEnv {
    fn var(&self, _name: &str) -> Option<String> {
        None
    }
}

fn state() -> AppState {
    let text = r#"
        [matrix]
        homeserver_url = "https://matrix.example.org"
        server_name = "example.org"
        as_token = "a"
        hs_token = "h"
        [database]
        url = "postgres://stroma@db/stroma"
    "#;
    AppState {
        config: Arc::new(Config::parse(text, &NoEnv).expect("valid test config")),
    }
}

#[tokio::test]
async fn healthz_answers_ok_with_version_and_namespace() {
    let response = router(state())
        .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["status"], "ok");
    assert_eq!(json["event_ns"], stroma_graph::ns::EVENT_NS);
    assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
}

#[tokio::test]
async fn unknown_paths_are_404() {
    let response = router(state())
        .oneshot(Request::get("/nope").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}
