//! Shared test helpers: building the router and sending requests in-process.

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use retreat_site::app::{AppState, router};
use retreat_site::config::SiteConfig;
use retreat_site::database::connect_lazy;
use tower::ServiceExt;

/// Site state whose database is never reachable (port 1): for pages that must not need it.
pub fn state_without_database() -> AppState {
    let pool = connect_lazy("postgres://postgres@127.0.0.1:1/none").expect("lazy pool");
    AppState::new(SiteConfig::compiled().unwrap(), pool)
}

/// A router whose database is never reachable (port 1): for pages that must not need it.
pub fn router_without_database() -> Router {
    router(state_without_database())
}

/// Sends a request; `json` is the body of a POST. Returns status and body text.
pub async fn send(
    router: &Router,
    method: Method,
    path: &str,
    json: Option<&str>,
) -> (StatusCode, String) {
    let mut request = Request::builder().method(method).uri(path);
    if json.is_some() {
        request = request.header("content-type", "application/json");
    }
    let body = json
        .map(|text| Body::from(text.to_string()))
        .unwrap_or_else(Body::empty);
    let response = router
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// POSTs one command line to `/api/v1/commands`.
pub async fn run_command(router: &Router, line: &str) -> (StatusCode, serde_json::Value) {
    let body = serde_json::json!({ "line": line }).to_string();
    let (status, text) = send(router, Method::POST, "/api/v1/commands", Some(&body)).await;
    (
        status,
        serde_json::from_str(&text).unwrap_or_else(|_| panic!("not JSON: {text}")),
    )
}
