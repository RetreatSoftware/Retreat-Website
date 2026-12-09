//! Tests against a real PostgreSQL: a throwaway cluster per test (`ThrowawayPostgres`).

use axum::http::{Method, StatusCode};
use retreat_site::app::{AppState, router};
use retreat_site::config::SiteConfig;
use retreat_site::database::{
    applied_migration_count, connect, known_migration_count, redact_password, run_migrations,
};
use retreat_site::throwaway_postgres::ThrowawayPostgres;

use crate::support::{run_command, send};

#[tokio::test(flavor = "multi_thread")]
async fn migrations_apply_once_and_health_is_ok() {
    let postgres = tokio::task::spawn_blocking(ThrowawayPostgres::start)
        .await
        .unwrap()
        .expect("throwaway PostgreSQL");
    let cluster_dir = postgres.cluster_dir().to_path_buf();
    let pool = connect(&postgres.database_url()).await.expect("connect");
    assert!(
        known_migration_count() >= 1,
        "the skeleton migration is compiled in"
    );

    run_migrations(&pool).await.expect("first run");
    run_migrations(&pool)
        .await
        .expect("second run applies nothing and succeeds");
    assert_eq!(
        applied_migration_count(&pool).await.unwrap(),
        known_migration_count() as i64
    );

    let site = router(AppState {
        config: SiteConfig::compiled().unwrap(),
        pool: pool.clone(),
    });
    let (status, body) = send(&site, Method::GET, "/health", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let report: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(report["status"], "ok");
    assert_eq!(report["database"], "ok");

    let (status, outcome) = run_command(&site, "site.health.check").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(outcome["kind"], "health");

    pool.close().await;
    drop(postgres);
    assert!(
        !cluster_dir.exists(),
        "the throwaway cluster folder is deleted on drop"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn health_is_an_error_before_migrations_run() {
    let postgres = tokio::task::spawn_blocking(ThrowawayPostgres::start)
        .await
        .unwrap()
        .expect("throwaway PostgreSQL");
    let pool = connect(&postgres.database_url()).await.expect("connect");
    let site = router(AppState {
        config: SiteConfig::compiled().unwrap(),
        pool: pool.clone(),
    });
    let (status, _) = send(&site, Method::GET, "/health", None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    pool.close().await;
}

#[test]
fn passwords_are_redacted_in_messages() {
    assert_eq!(
        redact_password("postgres://user:secret@host:5432/db"),
        "postgres://user:***@host:5432/db"
    );
    assert_eq!(
        redact_password("postgres://user@host/db"),
        "postgres://user@host/db"
    );
}
