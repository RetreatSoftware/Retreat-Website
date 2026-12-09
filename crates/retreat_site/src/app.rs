//! The HTTP service: routes, the shared state, health, and command execution.
//!
//! Routes (one list, `router`):
//! - `GET /` home page (`site.home.open`)
//! - `GET /health` JSON health: service, database, migrations
//! - `GET /assets/tokens.css`, `GET /assets/site.css` the stylesheets (compiled in)
//! - `POST /api/v1/commands` body `{"line": "<command id> [arguments]"}`: runs a registered command and
//!   answers its outcome as JSON, or `{"error": {"code", "message"}}` (400 bad line, 501 not implemented,
//!   503 health failed). Agents and `.cmds` scripts drive the site through this endpoint.
//! - anything else: a 404 page.

use axum::extract::State;
use axum::http::{StatusCode, Uri, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::commands::{
    CommandAction, CommandError, ERROR_HEALTH_FAILED, ERROR_NOT_IMPLEMENTED, not_implemented_error,
    parse_command_line,
};
use crate::config::SiteConfig;
use crate::database::{applied_migration_count, known_migration_count};
use crate::design_tokens::{SITE_CSS, TOKENS_CSS};
use crate::html::{SITE_CSS_PATH, TOKENS_CSS_PATH};
use crate::pages::{render_home_page, render_not_found_page};

/// What every handler can read.
#[derive(Clone)]
pub struct AppState {
    pub config: SiteConfig,
    pub pool: PgPool,
}

/// The whole site's routes.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(home_page))
        .route("/health", get(health))
        .route(TOKENS_CSS_PATH, get(tokens_css))
        .route(SITE_CSS_PATH, get(site_css))
        .route("/api/v1/commands", post(run_command))
        .fallback(not_found)
        .with_state(state)
}

async fn home_page(State(state): State<AppState>) -> Html<String> {
    Html(render_home_page(&state.config))
}

async fn not_found(State(state): State<AppState>, uri: Uri) -> Response {
    (
        StatusCode::NOT_FOUND,
        Html(render_not_found_page(&state.config, uri.path())),
    )
        .into_response()
}

async fn tokens_css() -> Response {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        TOKENS_CSS,
    )
        .into_response()
}

async fn site_css() -> Response {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        SITE_CSS,
    )
        .into_response()
}

/// The health report of `GET /health` and `site.health.check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthReport {
    /// `ok` when the database answers and every known migration is applied, else `error`.
    pub status: String,
    /// `ok`, or what failed.
    pub database: String,
    pub applied_migrations: i64,
    pub known_migrations: i64,
}

/// Checks the database and the migrations.
pub async fn check_health(pool: &PgPool) -> HealthReport {
    let known = known_migration_count() as i64;
    match applied_migration_count(pool).await {
        Ok(applied) if applied >= known => HealthReport {
            status: "ok".to_string(),
            database: "ok".to_string(),
            applied_migrations: applied,
            known_migrations: known,
        },
        Ok(applied) => HealthReport {
            status: "error".to_string(),
            database: format!(
                "{applied} of {known} migrations applied; start the service to run them"
            ),
            applied_migrations: applied,
            known_migrations: known,
        },
        Err(error) => HealthReport {
            status: "error".to_string(),
            database: error,
            applied_migrations: 0,
            known_migrations: known,
        },
    }
}

async fn health(State(state): State<AppState>) -> Response {
    let report = check_health(&state.pool).await;
    let status = if report.status == "ok" {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (status, Json(report)).into_response()
}

/// The result of a command that ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CommandOutcome {
    /// The command opens this page; a browser or script then loads `path`.
    Page { path: String },
    /// The health report.
    Health { report: HealthReport },
}

/// Body of `POST /api/v1/commands`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandRequest {
    pub line: String,
}

/// Error body of `POST /api/v1/commands`.
#[derive(Debug, Clone, Serialize)]
pub struct CommandErrorBody {
    pub error: CommandError,
}

/// Parses and executes one command line.
pub async fn execute_command(state: &AppState, line: &str) -> Result<CommandOutcome, CommandError> {
    let call = parse_command_line(line)?;
    match call.command.action {
        CommandAction::OpenPage { path } => Ok(CommandOutcome::Page {
            path: path.to_string(),
        }),
        CommandAction::CheckHealth => {
            let report = check_health(&state.pool).await;
            if report.status == "ok" {
                Ok(CommandOutcome::Health { report })
            } else {
                Err(CommandError {
                    code: ERROR_HEALTH_FAILED,
                    message: format!("health check failed: {}", report.database),
                })
            }
        }
        CommandAction::NotImplemented { build_step } => {
            Err(not_implemented_error(&call.command, build_step))
        }
    }
}

async fn run_command(
    State(state): State<AppState>,
    Json(request): Json<CommandRequest>,
) -> Response {
    match execute_command(&state, &request.line).await {
        Ok(outcome) => (StatusCode::OK, Json(outcome)).into_response(),
        Err(error) => {
            let status = match error.code {
                ERROR_NOT_IMPLEMENTED => StatusCode::NOT_IMPLEMENTED,
                ERROR_HEALTH_FAILED => StatusCode::SERVICE_UNAVAILABLE,
                _ => StatusCode::BAD_REQUEST,
            };
            (status, Json(CommandErrorBody { error })).into_response()
        }
    }
}
