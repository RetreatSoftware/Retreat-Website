use axum::http::{Method, StatusCode};
use retreat_site::config::SiteConfig;
use retreat_site::html::PageViewer;
use retreat_site::pages::render_not_found_page;

use crate::support::{router_without_database, send};

#[tokio::test]
async fn home_page_links_the_tokens_first_and_has_the_header() {
    let (status, html) = send(&router_without_database(), Method::GET, "/", None).await;
    assert_eq!(status, StatusCode::OK);
    let tokens = html.find("/assets/tokens.css").expect("tokens stylesheet");
    let site = html.find("/assets/site.css").expect("site stylesheet");
    assert!(
        tokens < site,
        "tokens must load before the styles that use them"
    );
    assert!(html.contains("<title>Home - Retreat</title>"), "{html}");
    assert!(
        html.contains("data-command=\"site.home.open\""),
        "the logo dispatches the home command"
    );
    assert!(html.contains("Welcome to Retreat"));
}

#[tokio::test]
async fn stylesheets_are_served_as_css() {
    let router = router_without_database();
    for path in ["/assets/tokens.css", "/assets/site.css"] {
        let (status, css) = send(&router, Method::GET, path, None).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(css.contains("var(--") || css.contains("--color-"), "{path}");
    }
}

#[tokio::test]
async fn play_script_is_served_as_javascript() {
    let (status, script) = send(
        &router_without_database(),
        Method::GET,
        retreat_site::html::PLAY_JS_PATH,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(script.contains("data-play-stage") && script.contains("requestFullscreen"));
}

#[tokio::test]
async fn unknown_path_is_a_404_page() {
    let (status, html) = send(
        &router_without_database(),
        Method::GET,
        "/nothing-here",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(html.contains("Page not found") && html.contains("/nothing-here"));
}

#[test]
fn not_found_page_escapes_the_path() {
    let html = render_not_found_page(
        &SiteConfig::compiled().unwrap(),
        &PageViewer::signed_out("t"),
        "/<script>",
    );
    assert!(!html.contains("<script>") && html.contains("&lt;script&gt;"));
}

#[tokio::test]
async fn health_reports_an_unreachable_database_as_503() {
    let (status, body) = send(&router_without_database(), Method::GET, "/health", None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let report: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(report["status"], "error");
}
