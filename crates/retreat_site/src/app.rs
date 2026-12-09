//! The HTTP service: routes, the shared state, health, sessions and command execution.
//!
//! Routes (one list, `router`):
//! - `GET /` home page (`site.home.open`)
//! - `GET /signup`, `POST /signup` sign-up page and form (`site.signup_page.open`, `site.account.signup`)
//! - `GET /login`, `POST /login` sign-in page and form (`site.login_page.open`, `site.account.login`)
//! - `POST /logout` sign-out form of the header (`site.account.logout`)
//! - `GET /health` JSON health: service, database, migrations
//! - `GET /assets/tokens.css`, `GET /assets/site.css` the stylesheets (compiled in)
//! - `GET /api/v1/session` JSON `{"csrf_token", "account"}`: the CSRF token for state-changing calls and
//!   the signed-in account (or null)
//! - `POST /api/v1/commands` body `{"line": "<command id> [arguments]"}`: runs a registered command and
//!   answers its outcome as JSON, or `{"error": {"code", "message"}}` with the status of
//!   `status_of_error`. State-changing commands need the `x-retreat-csrf` header (`csrf.rs`). Agents and
//!   `.cmds` scripts drive the site through this endpoint; the session lives in the `retreat_session`
//!   cookie like in a browser.
//! - anything else: a 404 page.
//!
//! Every route runs behind `csrf::ensure_csrf_cookie`.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::connect_info::ConnectInfo;
use axum::extract::{FromRequestParts, State};
use axum::http::header::{COOKIE, LOCATION, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::account_rules::{
    ERROR_CSRF_MISMATCH, ERROR_CSRF_MISSING, ERROR_DATABASE, ERROR_EMAIL_TAKEN,
    ERROR_NOT_SIGNED_IN, ERROR_TOO_MANY_ATTEMPTS, ERROR_WRONG_CREDENTIALS, not_signed_in_error,
};
use crate::accounts::{
    AccountSummary, NewSession, SignUpInput, account_of_session, log_in, log_out, sign_up,
};
use crate::commands::{
    CommandAction, CommandError, ERROR_HEALTH_FAILED, ERROR_NOT_IMPLEMENTED, HOME_COMMAND_ID,
    LOGIN_COMMAND_ID, LOGIN_PAGE_COMMAND_ID, LOGOUT_COMMAND_ID, SIGNUP_COMMAND_ID,
    SIGNUP_PAGE_COMMAND_ID, form_path_of, not_implemented_error, page_path_of, parse_command_line,
};
use crate::config::SiteConfig;
use crate::csrf::{CsrfToken, check_csrf, ensure_csrf_cookie};
use crate::database::{applied_migration_count, known_migration_count};
use crate::design_tokens::{SITE_CSS, TOKENS_CSS};
use crate::html::{PageViewer, SITE_CSS_PATH, TOKENS_CSS_PATH};
use crate::pages::{
    LogInFormState, SignUpFormState, render_error_page, render_home_page, render_login_page,
    render_not_found_page, render_signup_page,
};
use crate::rate_limit::AccountRateLimits;
use crate::session_tokens::{
    CSRF_HEADER, SESSION_COOKIE, cookie_value, session_clear_cookie, session_set_cookie,
};

/// What every handler can read.
#[derive(Clone)]
pub struct AppState {
    pub config: SiteConfig,
    pub pool: PgPool,
    /// Sign-up and sign-in rate limits, shared by every request of this process.
    pub limits: Arc<AccountRateLimits>,
}

impl AppState {
    /// State with fresh rate limits.
    pub fn new(config: SiteConfig, pool: PgPool) -> Self {
        Self {
            config,
            pool,
            limits: Arc::new(AccountRateLimits::new()),
        }
    }
}

/// The whole site's routes.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route(page_path_of(HOME_COMMAND_ID), get(home_page))
        .route(
            page_path_of(SIGNUP_PAGE_COMMAND_ID),
            get(signup_page).post(signup_form),
        )
        .route(
            page_path_of(LOGIN_PAGE_COMMAND_ID),
            get(login_page).post(login_form),
        )
        .route(form_path_of(LOGOUT_COMMAND_ID), post(logout_form))
        .route("/health", get(health))
        .route(TOKENS_CSS_PATH, get(tokens_css))
        .route(SITE_CSS_PATH, get(site_css))
        .route("/api/v1/session", get(session_info))
        .route("/api/v1/commands", post(run_command))
        .fallback(not_found)
        .layer(axum::middleware::from_fn(ensure_csrf_cookie))
        .with_state(state)
}

/// What a request carries that account handling needs: the session cookie, the CSRF token of its cookie,
/// the CSRF token it submitted in the `x-retreat-csrf` header, and the client IP (for rate limits).
#[derive(Debug, Clone)]
pub struct RequestContext {
    pub session_token: Option<String>,
    pub csrf: CsrfToken,
    pub csrf_header: Option<String>,
    /// The peer address; `unknown` for in-process requests (tests and `.cmds` scripts).
    pub client_ip: String,
}

impl<S: Send + Sync> FromRequestParts<S> for RequestContext {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let cookies = parts
            .headers
            .get(COOKIE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        let session_token = cookie_value(cookies, SESSION_COOKIE).filter(|token| !token.is_empty());
        let csrf = parts
            .extensions
            .get::<CsrfToken>()
            .cloned()
            .ok_or_else(|| {
                (
                StatusCode::INTERNAL_SERVER_ERROR,
                "csrf: the route is not behind ensure_csrf_cookie; add the layer in app::router",
            )
                .into_response()
            })?;
        let csrf_header = parts
            .headers
            .get(CSRF_HEADER)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let client_ip = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(address)| address.ip().to_string())
            .unwrap_or_else(|| "unknown".to_string());
        Ok(Self {
            session_token,
            csrf,
            csrf_header,
            client_ip,
        })
    }
}

/// The page viewer of a request: its CSRF token and signed-in account.
pub async fn load_viewer(
    state: &AppState,
    context: &RequestContext,
) -> Result<PageViewer, CommandError> {
    let account = account_of_session(&state.pool, context.session_token.as_deref()).await?;
    Ok(PageViewer {
        csrf_token: context.csrf.value.clone(),
        account,
    })
}

/// The HTTP status of a refusal code. One table for the command API and the forms.
pub fn status_of_error(code: &str) -> StatusCode {
    match code {
        ERROR_NOT_IMPLEMENTED => StatusCode::NOT_IMPLEMENTED,
        ERROR_HEALTH_FAILED | ERROR_DATABASE => StatusCode::SERVICE_UNAVAILABLE,
        ERROR_CSRF_MISSING | ERROR_CSRF_MISMATCH => StatusCode::FORBIDDEN,
        ERROR_WRONG_CREDENTIALS | ERROR_NOT_SIGNED_IN => StatusCode::UNAUTHORIZED,
        ERROR_EMAIL_TAKEN => StatusCode::CONFLICT,
        ERROR_TOO_MANY_ATTEMPTS => StatusCode::TOO_MANY_REQUESTS,
        _ => StatusCode::BAD_REQUEST,
    }
}

/// Renders a page for the request's viewer, or the error page (503) when the viewer cannot be loaded.
async fn page_for_viewer(
    state: &AppState,
    context: &RequestContext,
    status: StatusCode,
    render: impl FnOnce(&PageViewer) -> String,
) -> Response {
    match load_viewer(state, context).await {
        Ok(viewer) => (status, Html(render(&viewer))).into_response(),
        Err(error) => {
            let viewer = PageViewer::signed_out(&context.csrf.value);
            (
                status_of_error(error.code),
                Html(render_error_page(&state.config, &viewer, &error)),
            )
                .into_response()
        }
    }
}

async fn home_page(State(state): State<AppState>, context: RequestContext) -> Response {
    page_for_viewer(&state, &context, StatusCode::OK, |viewer| {
        render_home_page(&state.config, viewer)
    })
    .await
}

async fn signup_page(State(state): State<AppState>, context: RequestContext) -> Response {
    page_for_viewer(&state, &context, StatusCode::OK, |viewer| {
        render_signup_page(&state.config, viewer, &SignUpFormState::default())
    })
    .await
}

async fn login_page(State(state): State<AppState>, context: RequestContext) -> Response {
    page_for_viewer(&state, &context, StatusCode::OK, |viewer| {
        render_login_page(&state.config, viewer, &LogInFormState::default())
    })
    .await
}

async fn not_found(State(state): State<AppState>, context: RequestContext, uri: Uri) -> Response {
    page_for_viewer(&state, &context, StatusCode::NOT_FOUND, |viewer| {
        render_not_found_page(&state.config, viewer, uri.path())
    })
    .await
}

/// Fields of the sign-up form.
#[derive(Debug, Clone, Deserialize)]
pub struct SignUpForm {
    #[serde(default)]
    pub csrf_token: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub password: String,
}

/// Fields of the sign-in form.
#[derive(Debug, Clone, Deserialize)]
pub struct LogInForm {
    #[serde(default)]
    pub csrf_token: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub password: String,
}

/// Fields of the sign-out form.
#[derive(Debug, Clone, Deserialize)]
pub struct LogOutForm {
    #[serde(default)]
    pub csrf_token: String,
}

/// 303 to the home page with these cookies set: where every account form goes on success.
fn redirect_home_with_cookies(set_cookies: &[String]) -> Response {
    let mut response = StatusCode::SEE_OTHER.into_response();
    response.headers_mut().insert(
        LOCATION,
        HeaderValue::from_static(page_path_of(HOME_COMMAND_ID)),
    );
    append_set_cookies(&mut response, set_cookies);
    response
}

fn append_set_cookies(response: &mut Response, set_cookies: &[String]) {
    for cookie in set_cookies {
        if let Ok(value) = cookie.parse() {
            response.headers_mut().append(SET_COOKIE, value);
        }
    }
}

async fn signup_form(
    State(state): State<AppState>,
    context: RequestContext,
    Form(form): Form<SignUpForm>,
) -> Response {
    let result = match check_csrf(&context.csrf, Some(&form.csrf_token)) {
        Ok(()) => {
            sign_up(
                &state.pool,
                &state.limits,
                &context.client_ip,
                SignUpInput {
                    email: &form.email,
                    display_name: &form.display_name,
                    password: &form.password,
                },
            )
            .await
        }
        Err(error) => Err(error),
    };
    match result {
        Ok(session) => redirect_home_with_cookies(&[session_set_cookie(&session.token)]),
        Err(error) => {
            let status = status_of_error(error.code);
            let form_state = SignUpFormState {
                email: form.email,
                display_name: form.display_name,
                error: Some(error),
            };
            page_for_viewer(&state, &context, status, |viewer| {
                render_signup_page(&state.config, viewer, &form_state)
            })
            .await
        }
    }
}

async fn login_form(
    State(state): State<AppState>,
    context: RequestContext,
    Form(form): Form<LogInForm>,
) -> Response {
    let result = match check_csrf(&context.csrf, Some(&form.csrf_token)) {
        Ok(()) => {
            log_in(
                &state.pool,
                &state.limits,
                &context.client_ip,
                &form.email,
                &form.password,
                context.session_token.as_deref(),
            )
            .await
        }
        Err(error) => Err(error),
    };
    match result {
        Ok(session) => redirect_home_with_cookies(&[session_set_cookie(&session.token)]),
        Err(error) => {
            let status = status_of_error(error.code);
            let form_state = LogInFormState {
                email: form.email,
                error: Some(error),
            };
            page_for_viewer(&state, &context, status, |viewer| {
                render_login_page(&state.config, viewer, &form_state)
            })
            .await
        }
    }
}

async fn logout_form(
    State(state): State<AppState>,
    context: RequestContext,
    Form(form): Form<LogOutForm>,
) -> Response {
    let result = match check_csrf(&context.csrf, Some(&form.csrf_token)) {
        Ok(()) => log_out(&state.pool, context.session_token.as_deref()).await,
        Err(error) => Err(error),
    };
    match result {
        Ok(()) => redirect_home_with_cookies(&[session_clear_cookie()]),
        Err(error) => {
            let status = status_of_error(error.code);
            page_for_viewer(&state, &context, status, |viewer| {
                render_error_page(&state.config, viewer, &error)
            })
            .await
        }
    }
}

/// Body of `GET /api/v1/session`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    /// Send it as the `x-retreat-csrf` header with state-changing commands.
    pub csrf_token: String,
    pub account: Option<AccountSummary>,
}

async fn session_info(State(state): State<AppState>, context: RequestContext) -> Response {
    match account_of_session(&state.pool, context.session_token.as_deref()).await {
        Ok(account) => Json(SessionInfo {
            csrf_token: context.csrf.value.clone(),
            account,
        })
        .into_response(),
        Err(error) => (
            status_of_error(error.code),
            Json(CommandErrorBody { error }),
        )
            .into_response(),
    }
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
    /// The signed-in account (`site.account.whoami`).
    Account { account: AccountSummary },
}

/// A command's outcome plus the cookies it sets (session cookie after sign-in, cleared after sign-out).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    pub outcome: CommandOutcome,
    pub set_cookies: Vec<String>,
}

impl CommandResult {
    fn without_cookies(outcome: CommandOutcome) -> Self {
        Self {
            outcome,
            set_cookies: Vec::new(),
        }
    }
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

/// The home page outcome every account command ends on.
fn home_page_outcome() -> CommandOutcome {
    CommandOutcome::Page {
        path: page_path_of(HOME_COMMAND_ID).to_string(),
    }
}

fn signed_in_result(session: NewSession) -> CommandResult {
    CommandResult {
        outcome: home_page_outcome(),
        set_cookies: vec![session_set_cookie(&session.token)],
    }
}

/// Parses and executes one command line for the request described by `context`. State-changing
/// commands first pass `check_csrf` with the `x-retreat-csrf` header.
pub async fn execute_command(
    state: &AppState,
    context: &RequestContext,
    line: &str,
) -> Result<CommandResult, CommandError> {
    let call = parse_command_line(line)?;
    if call.command.action.changes_state() {
        check_csrf(&context.csrf, context.csrf_header.as_deref())?;
    }
    let arguments = &call.arguments;
    match call.command.action {
        CommandAction::OpenPage { path } => {
            Ok(CommandResult::without_cookies(CommandOutcome::Page {
                path: path.to_string(),
            }))
        }
        CommandAction::CheckHealth => {
            let report = check_health(&state.pool).await;
            if report.status == "ok" {
                Ok(CommandResult::without_cookies(CommandOutcome::Health {
                    report,
                }))
            } else {
                Err(CommandError {
                    code: ERROR_HEALTH_FAILED,
                    message: format!("health check failed: {}", report.database),
                })
            }
        }
        CommandAction::SignUp { .. } => {
            debug_assert_eq!(call.command.id, SIGNUP_COMMAND_ID);
            let session = sign_up(
                &state.pool,
                &state.limits,
                &context.client_ip,
                SignUpInput {
                    email: &arguments[0],
                    display_name: &arguments[1],
                    password: &arguments[2],
                },
            )
            .await?;
            Ok(signed_in_result(session))
        }
        CommandAction::LogIn { .. } => {
            debug_assert_eq!(call.command.id, LOGIN_COMMAND_ID);
            let session = log_in(
                &state.pool,
                &state.limits,
                &context.client_ip,
                &arguments[0],
                &arguments[1],
                context.session_token.as_deref(),
            )
            .await?;
            Ok(signed_in_result(session))
        }
        CommandAction::LogOut { .. } => {
            log_out(&state.pool, context.session_token.as_deref()).await?;
            Ok(CommandResult {
                outcome: home_page_outcome(),
                set_cookies: vec![session_clear_cookie()],
            })
        }
        CommandAction::WhoAmI => {
            match account_of_session(&state.pool, context.session_token.as_deref()).await? {
                Some(account) => Ok(CommandResult::without_cookies(CommandOutcome::Account {
                    account,
                })),
                None => Err(not_signed_in_error()),
            }
        }
        CommandAction::NotImplemented { build_step } => {
            Err(not_implemented_error(&call.command, build_step))
        }
    }
}

async fn run_command(
    State(state): State<AppState>,
    context: RequestContext,
    Json(request): Json<CommandRequest>,
) -> Response {
    match execute_command(&state, &context, &request.line).await {
        Ok(result) => {
            let mut response = (StatusCode::OK, Json(result.outcome)).into_response();
            append_set_cookies(&mut response, &result.set_cookies);
            response
        }
        Err(error) => (
            status_of_error(error.code),
            Json(CommandErrorBody { error }),
        )
            .into_response(),
    }
}
