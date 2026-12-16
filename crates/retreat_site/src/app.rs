//! The HTTP service: routes, the shared state, health, sessions and command execution.
//!
//! Routes (one list, `router`):
//! - `GET /` home page (`site.home.open`)
//! - `GET /signup`, `POST /signup` sign-up page and form (`site.signup_page.open`, `site.account.signup`)
//! - `GET /login`, `POST /login` sign-in page and form (`site.login_page.open`, `site.account.login`)
//! - `POST /logout` sign-out form of the header (`site.account.logout`)
//! - `GET /games` catalog (`site.catalog.open`; query `q`, `sort`, `tag`: `site.catalog.filter`)
//! - `GET /games/{slug}` a published game's page (`site.game.open`)
//! - `POST /games/{slug}/play` the Play form (CSRF, signed in): issues a play token and answers the Play
//!   page (`site.game.play`), `Cache-Control: no-store`, `Referrer-Policy: no-referrer`
//! - `GET /wallet` the signed-in account's wallet (`site.wallet.open`): test balance, history, faucet
//! - `POST /wallet/faucet` the faucet form (CSRF, signed in): claims, then 303 to the wallet
//!   (`site.wallet.faucet`); a refusal shows the wallet with the error
//! - `GET /inventory` the signed-in account's inventory (`site.inventory.open`): items by game, with state,
//!   "List for sale" and cancel
//! - `GET /market` the marketplace (`site.market.open`; query `q`, `game`, `type`: `site.market.filter`)
//! - `GET /trades` the signed-in account's trade history (`site.trades.open`)
//! - `POST /inventory/items/{item_id}/list` (field `price`), `POST /market/listings/{listing_id}/cancel`,
//!   `POST /market/listings/{listing_id}/buy`: the marketplace forms (CSRF, signed in; `site.market.list`,
//!   `site.market.cancel`, `site.market.buy`); success 303 to the inventory, a refusal shows the inventory
//!   (list, cancel) or the marketplace (buy) with the error
//! - `GET /builds/{*path}` static game build files (`game_builds.rs`, decision D7)
//! - `POST /api/v1/game/verify-token` the game server API: `Authorization: Bearer <server key>`, body
//!   `{"token", "idempotency_key"?}`; answers `{"result": "allow", "player_id"}` or
//!   `{"result": "deny", "error": {"code", "message"}}` with the status of `status_of_error`
//! - The game server item API (`Authorization: Bearer <server key>`; answers JSON, or
//!   `{"error": {"code", "message"}}` with the status of `status_of_error`; `items.rs`):
//!   `POST /api/v1/game/item-types` body `{"schema_version", "types": [{"type_key", "name", "tradable"}]}`;
//!   `POST /api/v1/game/items/grant` body `{"player_id", "type_key", "idempotency_key", "attributes"?}`;
//!   `POST /api/v1/game/items/consume` body `{"player_id", "item_id", "idempotency_key"}`;
//!   `GET /api/v1/game/items?player=<player id>`
//! - `GET /api/v1/game/relay` a game server's WebSocket, and `POST /api/v1/relay/{server_id}/rtc` a signed-in
//!   page's WebRTC offer: the connection-setup relay (`relay.rs`)
//! - `GET /health` JSON health: service, database, migrations
//! - `GET /assets/tokens.css`, `GET /assets/site.css` the stylesheets, `GET /assets/play.js` the Play
//!   page script (all compiled in)
//! - `GET /api/v1/session` JSON `{"csrf_token", "account"}`: the CSRF token for state-changing calls and
//!   the signed-in account (or null)
//! - `POST /api/v1/commands` body `{"line": "<command id> [arguments]"}`: runs a registered command and
//!   answers its outcome as JSON, or `{"error": {"code", "message"}}` with the status of
//!   `status_of_error`. State-changing commands need the `x-retreat-csrf` header (`csrf.rs`). Agents and
//!   `.cmds` scripts drive the site through this endpoint; the session lives in the `retreat_session`
//!   cookie like in a browser. Owner commands (`site.owner.*`) are refused here with `operator_only`.
//! - anything else: a 404 page.
//!
//! Every route runs behind `csrf::ensure_csrf_cookie`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::connect_info::ConnectInfo;
use axum::extract::{FromRequestParts, Path, Query, RawQuery, State};
use axum::http::header::{
    AUTHORIZATION, CACHE_CONTROL, COOKIE, LOCATION, REFERRER_POLICY, SET_COOKIE,
};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::account_rules::{
    ERROR_CSRF_MISMATCH, ERROR_CSRF_MISSING, ERROR_DATABASE, ERROR_EMAIL_TAKEN,
    ERROR_NOT_SIGNED_IN, ERROR_TOO_MANY_ATTEMPTS, ERROR_WRONG_CREDENTIALS, not_signed_in_error,
    too_many_attempts_error,
};
use crate::accounts::{
    AccountSummary, NewSession, SignUpInput, account_of_session, log_in, log_out, sign_up,
    signed_in_account,
};
use crate::catalog_rules::{all_tags, apply_catalog_filter, parse_catalog_filter};
use crate::commands::{
    BOARDS_PATH, BUY_LISTING_ROUTE, CANCEL_LISTING_ROUTE, CATALOG_PATH, CommandAction,
    CommandError, ERROR_HEALTH_FAILED, ERROR_NOT_IMPLEMENTED, FAUCET_COMMAND_ID, GAME_PAGE_ROUTE,
    GAME_PLAY_ROUTE, HOME_COMMAND_ID, INVENTORY_COMMAND_ID, ITEM_TYPES_PATH, ITEMS_CONSUME_PATH,
    ITEMS_GRANT_PATH, ITEMS_PATH, LIST_ITEM_ROUTE, LOGIN_COMMAND_ID, LOGIN_PAGE_COMMAND_ID,
    LOGOUT_COMMAND_ID, MARKET_COMMAND_ID, MARKET_PATH, SCORES_PATH, SIGNUP_COMMAND_ID,
    SIGNUP_PAGE_COMMAND_ID, TRADES_COMMAND_ID, VERIFY_TOKEN_PATH, WALLET_COMMAND_ID, form_path_of,
    game_page_path, game_play_path, not_implemented_error, page_path_of, parse_command_line,
};
use crate::config::SiteConfig;
use crate::csrf::{CsrfToken, check_csrf, ensure_csrf_cookie};
use crate::database::{applied_migration_count, known_migration_count};
use crate::design_tokens::{SITE_CSS, TOKENS_CSS};
use crate::game_access::{
    CreatedServerKey, RevokedServerKeys, VerifiedPlayer, issue_play_token, verify_play_token,
};
use crate::game_builds::{
    COMPRESSED_COPIES, SERVER_OFFER_FILE_NAME, accepts_encoding, build_file_path, compressed_copy,
    content_type_of, default_builds_dir,
};
use crate::game_pages::{
    CatalogView, GameListings, PLAY_JS, render_catalog_page, render_game_page, render_play_page,
};
use crate::game_rules::{
    ERROR_GAME_NOT_FOUND, ERROR_GAMES_FILE, ERROR_INVALID_CATALOG_FILTER, ERROR_INVALID_GAME,
    ERROR_INVALID_SLUG, ERROR_OPERATOR_ONLY, ERROR_OWNER_NOT_FOUND, ERROR_SERVER_KEY_MISSING,
    ERROR_SERVER_KEY_REVOKED, ERROR_SERVER_KEY_UNKNOWN, ERROR_TOKEN_EXPIRED, ERROR_TOKEN_INVALID,
    ERROR_TOKEN_USED, ERROR_TOKEN_WRONG_GAME,
};
use crate::games::{GamesLoaded, PublishedGame, published_catalog_entries, published_game};
use crate::html::{PLAY_JS_PATH, PageViewer, SITE_CSS_PATH, TOKENS_CSS_PATH};
use crate::inventory_pages::render_inventory_page;
use crate::item_rules::{
    ERROR_IDEMPOTENCY_KEY_REUSED, ERROR_INVALID_ITEM_REQUEST, ERROR_ITEM_CONSUMED,
    ERROR_ITEM_LISTED, ERROR_ITEM_NOT_FOUND, ERROR_ITEM_NOT_OWNED, ERROR_ITEM_TYPE_NOT_DECLARED,
    ERROR_PLAYER_UNKNOWN, ERROR_SCHEMA_VERSION_NOT_INCREASED,
};
use crate::items::{
    ConsumeItemRequest, ConsumedItem, DeclareItemTypesRequest, GrantItemRequest, GrantedItem,
    ItemTypesDeclared, PlayerItems, consume_item, declare_item_types, grant_item,
    list_player_items, load_inventory, tradable_item_types,
};
use crate::ledger_rules::{
    ERROR_FAUCET_ALREADY_CLAIMED, ERROR_LEDGER_INCONSISTENT, IntegrityReport,
};
use crate::market::{
    CancelledListing, ListedItem, Purchase, buy_listing, cancel_listing, list_item,
    load_open_listings, load_trade_history,
};
use crate::market_pages::{MarketView, filterable, render_market_page, render_trades_page};
use crate::market_rules::{
    ERROR_BUY_OWN_LISTING, ERROR_INSUFFICIENT_BALANCE, ERROR_INVALID_MARKET_FILTER,
    ERROR_INVALID_MARKET_REQUEST, ERROR_INVALID_PRICE, ERROR_ITEM_NOT_TRADABLE,
    ERROR_LISTING_CANCELLED, ERROR_LISTING_NOT_FOUND, ERROR_LISTING_NOT_YOURS, ERROR_LISTING_SOLD,
    GAME_PAGE_LISTING_LIMIT, MARKET_PAGE_LIMIT, parse_id, parse_market_filter, parse_price,
};
use crate::owner_commands::owner_only_error;
use crate::pages::{
    LogInFormState, SignUpFormState, render_error_page, render_home_page, render_login_page,
    render_not_found_page, render_signup_page,
};
use crate::ranking_rules::{
    ERROR_BOARD_DEFINITION_FIXED, ERROR_BOARD_NOT_DECLARED, ERROR_INVALID_BOARD_REQUEST,
    ERROR_SCORE_OUT_OF_BOUNDS,
};
use crate::rankings::{
    BoardRanking, BoardsDeclared, DeclareBoardsRequest, ReportScoreRequest, ReportedScore,
    declare_boards, load_board_ranking, load_game_rankings, report_score,
};
use crate::rate_limit::lock;
use crate::rate_limit::{AccountRateLimits, GameRateLimits};
use crate::relay::RelayRegistry;
use crate::relay_http::{
    RELAY_OFFER_ROUTE, RELAY_SERVER_PATH, connected_server_offer, offer as relay_offer,
    server_socket,
};
use crate::session_tokens::{
    CSRF_HEADER, SESSION_COOKIE, cookie_value, session_clear_cookie, session_set_cookie,
};
use crate::wallet::{claim_test_faucet, load_balance, load_wallet};
use crate::wallet_pages::render_wallet_page;

/// What every handler can read.
#[derive(Clone)]
pub struct AppState {
    pub config: SiteConfig,
    pub pool: PgPool,
    /// Sign-up and sign-in rate limits, shared by every request of this process.
    pub limits: Arc<AccountRateLimits>,
    /// Game server rate limits (token verifies per key).
    pub game_limits: Arc<GameRateLimits>,
    /// Where `/builds/` files come from (`game_builds::default_builds_dir`).
    pub builds_dir: PathBuf,
    /// Game servers connected for connection setup (`relay.rs`).
    pub relay: Arc<RelayRegistry>,
}

impl AppState {
    /// State with fresh rate limits and the default builds folder.
    pub fn new(config: SiteConfig, pool: PgPool) -> Self {
        Self {
            config,
            pool,
            limits: Arc::new(AccountRateLimits::new()),
            game_limits: Arc::new(GameRateLimits::new()),
            builds_dir: default_builds_dir(),
            relay: Arc::default(),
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
        .route(CATALOG_PATH, get(catalog_page))
        .route(GAME_PAGE_ROUTE, get(game_page))
        .route(GAME_PLAY_ROUTE, post(play_form))
        .route(page_path_of(WALLET_COMMAND_ID), get(wallet_page))
        .route(form_path_of(FAUCET_COMMAND_ID), post(faucet_form))
        .route(page_path_of(INVENTORY_COMMAND_ID), get(inventory_page))
        .route(page_path_of(MARKET_COMMAND_ID), get(market_page))
        .route(page_path_of(TRADES_COMMAND_ID), get(trades_page))
        .route(LIST_ITEM_ROUTE, post(list_form))
        .route(CANCEL_LISTING_ROUTE, post(cancel_form))
        .route(BUY_LISTING_ROUTE, post(buy_form))
        .route(ITEM_TYPES_PATH, post(item_types_api))
        .route(ITEMS_GRANT_PATH, post(items_grant_api))
        .route(ITEMS_CONSUME_PATH, post(items_consume_api))
        .route(ITEMS_PATH, get(items_list_api))
        .route(BOARDS_PATH, post(boards_api))
        .route(SCORES_PATH, post(scores_api))
        .route("/builds/{*path}", get(build_file))
        .route(VERIFY_TOKEN_PATH, post(verify_token_api))
        .route(RELAY_SERVER_PATH, get(server_socket))
        .route(RELAY_OFFER_ROUTE, post(relay_offer))
        .route("/health", get(health))
        .route(TOKENS_CSS_PATH, get(tokens_css))
        .route(SITE_CSS_PATH, get(site_css))
        .route(PLAY_JS_PATH, get(play_js))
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
        ERROR_WRONG_CREDENTIALS
        | ERROR_NOT_SIGNED_IN
        | ERROR_SERVER_KEY_MISSING
        | ERROR_SERVER_KEY_UNKNOWN
        | ERROR_SERVER_KEY_REVOKED => StatusCode::UNAUTHORIZED,
        ERROR_OPERATOR_ONLY
        | ERROR_TOKEN_WRONG_GAME
        | ERROR_ITEM_NOT_OWNED
        | ERROR_LISTING_NOT_YOURS
        | ERROR_BUY_OWN_LISTING => StatusCode::FORBIDDEN,
        ERROR_GAME_NOT_FOUND
        | ERROR_OWNER_NOT_FOUND
        | ERROR_PLAYER_UNKNOWN
        | ERROR_ITEM_NOT_FOUND
        | ERROR_LISTING_NOT_FOUND => StatusCode::NOT_FOUND,
        ERROR_EMAIL_TAKEN
        | ERROR_TOKEN_USED
        | ERROR_FAUCET_ALREADY_CLAIMED
        | ERROR_SCHEMA_VERSION_NOT_INCREASED
        | ERROR_ITEM_LISTED
        | ERROR_ITEM_CONSUMED
        | ERROR_IDEMPOTENCY_KEY_REUSED
        | ERROR_LISTING_SOLD
        | ERROR_LISTING_CANCELLED
        | ERROR_INSUFFICIENT_BALANCE
        | ERROR_BOARD_DEFINITION_FIXED => StatusCode::CONFLICT,
        ERROR_ITEM_TYPE_NOT_DECLARED
        | ERROR_ITEM_NOT_TRADABLE
        | ERROR_BOARD_NOT_DECLARED
        | ERROR_SCORE_OUT_OF_BOUNDS => StatusCode::UNPROCESSABLE_ENTITY,
        ERROR_LEDGER_INCONSISTENT => StatusCode::INTERNAL_SERVER_ERROR,
        ERROR_TOKEN_EXPIRED => StatusCode::GONE,
        ERROR_TOO_MANY_ATTEMPTS => StatusCode::TOO_MANY_REQUESTS,
        ERROR_TOKEN_INVALID
        | ERROR_INVALID_SLUG
        | ERROR_INVALID_GAME
        | ERROR_GAMES_FILE
        | ERROR_INVALID_CATALOG_FILTER
        | ERROR_INVALID_ITEM_REQUEST
        | ERROR_INVALID_PRICE
        | ERROR_INVALID_MARKET_REQUEST
        | ERROR_INVALID_MARKET_FILTER
        | ERROR_INVALID_BOARD_REQUEST => StatusCode::BAD_REQUEST,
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

/// The error page for a refusal, with its status.
async fn error_page(state: &AppState, context: &RequestContext, error: &CommandError) -> Response {
    page_for_viewer(state, context, status_of_error(error.code), |viewer| {
        render_error_page(&state.config, viewer, error)
    })
    .await
}

/// The catalog view of a query string (`catalog_rules`), from the published games.
pub async fn load_catalog_view(state: &AppState, query: &str) -> Result<CatalogView, CommandError> {
    let filter = parse_catalog_filter(query)?;
    let entries = published_catalog_entries(&state.pool).await?;
    Ok(CatalogView {
        shown: apply_catalog_filter(&entries, &filter),
        tags: all_tags(&entries),
        filter,
    })
}

async fn catalog_page(
    State(state): State<AppState>,
    context: RequestContext,
    RawQuery(query): RawQuery,
) -> Response {
    match load_catalog_view(&state, query.as_deref().unwrap_or("")).await {
        Ok(view) => {
            page_for_viewer(&state, &context, StatusCode::OK, |viewer| {
                render_catalog_page(&state.config, viewer, &view)
            })
            .await
        }
        Err(error) => error_page(&state, &context, &error).await,
    }
}

/// The page viewer of a request and its account id (pages that act differently on the viewer's own
/// listings need the id, which `PageViewer` does not carry).
async fn load_viewer_with_id(
    state: &AppState,
    context: &RequestContext,
) -> Result<(PageViewer, Option<i64>), CommandError> {
    let account = signed_in_account(&state.pool, context.session_token.as_deref()).await?;
    let account_id = account.as_ref().map(|account| account.id);
    Ok((
        PageViewer {
            csrf_token: context.csrf.value.clone(),
            account: account.map(|account| account.summary),
        },
        account_id,
    ))
}

async fn load_game_page(
    state: &AppState,
    context: &RequestContext,
    slug: &str,
) -> Result<String, CommandError> {
    let game = published_game(&state.pool, slug).await?;
    let item_types = tradable_item_types(&state.pool, game.id).await?;
    let listings = load_open_listings(
        &state.pool,
        Some(game.id),
        Some(GAME_PAGE_LISTING_LIMIT as i64),
    )
    .await?;
    let rankings = load_game_rankings(&state.pool, game.id).await?;
    let (viewer, viewer_account) = load_viewer_with_id(state, context).await?;
    Ok(render_game_page(
        &state.config,
        &viewer,
        &game,
        &rankings,
        &item_types,
        &GameListings {
            listings,
            viewer_account,
        },
    ))
}

async fn game_page(
    State(state): State<AppState>,
    context: RequestContext,
    Path(slug): Path<String>,
) -> Response {
    match load_game_page(&state, &context, &slug).await {
        Ok(html) => (StatusCode::OK, Html(html)).into_response(),
        Err(error) => error_page(&state, &context, &error).await,
    }
}

/// A Play page just made: the page for this viewer and the token it carries.
pub struct StartedPlay {
    pub game: PublishedGame,
    pub play_token: String,
    pub html: String,
}

/// Play (`site.game.play` and the Play form): needs a signed-in account and a published game; issues a
/// play token and renders the Play page with it attached.
pub async fn start_play(
    state: &AppState,
    context: &RequestContext,
    slug: &str,
) -> Result<StartedPlay, CommandError> {
    let account = signed_in_account(&state.pool, context.session_token.as_deref())
        .await?
        .ok_or_else(not_signed_in_error)?;
    let game = published_game(&state.pool, slug).await?;
    lock(&state.limits.play_per_account)
        .check_and_record(&account.id.to_string(), state.limits.now_secs())
        .map_err(|retry| too_many_attempts_error("play", retry))?;
    let issued = issue_play_token(&state.pool, account.id, game.id).await?;
    let viewer = PageViewer {
        csrf_token: context.csrf.value.clone(),
        account: Some(account.summary),
    };
    let html = render_play_page(&state.config, &viewer, &game, &issued.token);
    Ok(StartedPlay {
        game,
        play_token: issued.token,
        html,
    })
}

/// The signed-in account of a request, or `not_signed_in`.
async fn require_account(
    state: &AppState,
    context: &RequestContext,
) -> Result<crate::accounts::SignedInAccount, CommandError> {
    signed_in_account(&state.pool, context.session_token.as_deref())
        .await?
        .ok_or_else(not_signed_in_error)
}

/// The wallet page for the request's account, with `error` (a refused claim) shown on it.
async fn wallet_response(
    state: &AppState,
    context: &RequestContext,
    status: StatusCode,
    error: Option<&CommandError>,
) -> Response {
    let loaded = match require_account(state, context).await {
        Ok(account) => load_wallet(&state.pool, account.id)
            .await
            .map(|view| (account, view)),
        Err(error) => Err(error),
    };
    match loaded {
        Ok((account, view)) => {
            let viewer = PageViewer {
                csrf_token: context.csrf.value.clone(),
                account: Some(account.summary),
            };
            let html = render_wallet_page(&state.config, &viewer, &view, error);
            let mut response = (status, Html(html)).into_response();
            response
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        Err(load_error) => error_page(state, context, &load_error).await,
    }
}

async fn wallet_page(State(state): State<AppState>, context: RequestContext) -> Response {
    wallet_response(&state, &context, StatusCode::OK, None).await
}

/// Fields of the faucet form.
#[derive(Debug, Clone, Deserialize)]
pub struct FaucetForm {
    #[serde(default)]
    pub csrf_token: String,
}

async fn faucet_form(
    State(state): State<AppState>,
    context: RequestContext,
    Form(form): Form<FaucetForm>,
) -> Response {
    let result = match check_csrf(&context.csrf, Some(&form.csrf_token)) {
        Ok(()) => match require_account(&state, &context).await {
            Ok(account) => claim_test_faucet(&state.pool, account.id).await.map(|_| ()),
            Err(error) => Err(error),
        },
        Err(error) => Err(error),
    };
    match result {
        Ok(()) => {
            let mut response = StatusCode::SEE_OTHER.into_response();
            response.headers_mut().insert(
                LOCATION,
                HeaderValue::from_static(page_path_of(WALLET_COMMAND_ID)),
            );
            response
        }
        // Only a refused claim of a signed-in account is shown on the wallet; the rest on the error page.
        Err(error) if error.code == ERROR_FAUCET_ALREADY_CLAIMED => {
            wallet_response(&state, &context, status_of_error(error.code), Some(&error)).await
        }
        Err(error) => error_page(&state, &context, &error).await,
    }
}

/// The inventory page for the request's account, with `error` (a refused list or cancel) shown on it.
async fn inventory_response(
    state: &AppState,
    context: &RequestContext,
    status: StatusCode,
    error: Option<&CommandError>,
) -> Response {
    let loaded = match require_account(state, context).await {
        Ok(account) => load_inventory(&state.pool, account.id)
            .await
            .map(|view| (account, view)),
        Err(error) => Err(error),
    };
    match loaded {
        Ok((account, view)) => {
            let viewer = PageViewer {
                csrf_token: context.csrf.value.clone(),
                account: Some(account.summary),
            };
            let html = render_inventory_page(&state.config, &viewer, &view, error);
            no_store_page(status, html)
        }
        Err(load_error) => error_page(state, context, &load_error).await,
    }
}

/// An HTML page that must not be cached (it shows the account's own items, balance or trades).
fn no_store_page(status: StatusCode, html: String) -> Response {
    let mut response = (status, Html(html)).into_response();
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn inventory_page(State(state): State<AppState>, context: RequestContext) -> Response {
    inventory_response(&state, &context, StatusCode::OK, None).await
}

/// The marketplace view of a query string (`market_rules::parse_market_filter`) for a viewer: the matching
/// open listings (newest first, at most `MARKET_PAGE_LIMIT`), the filter options, the viewer's balance.
pub async fn load_market_view(
    state: &AppState,
    viewer_account: Option<i64>,
    query: &str,
) -> Result<MarketView, CommandError> {
    let filter = parse_market_filter(query)?;
    let open = load_open_listings(&state.pool, None, None).await?;
    let mut games: Vec<(String, String)> = Vec::new();
    let mut item_types: Vec<(String, String)> = Vec::new();
    for listing in &open {
        let game = (listing.game_slug.clone(), listing.game_title.clone());
        if !games.contains(&game) {
            games.push(game);
        }
        let item_type = (listing.type_key.clone(), listing.type_name.clone());
        if !item_types.iter().any(|(key, _)| *key == item_type.0) {
            item_types.push(item_type);
        }
    }
    games.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
    item_types.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
    let matching: Vec<_> = open
        .into_iter()
        .filter(|listing| filter.matches(&filterable(listing)))
        .collect();
    let viewer_balance = match viewer_account {
        Some(account) => Some(load_balance(&state.pool, account).await?),
        None => None,
    };
    Ok(MarketView {
        matching: matching.len(),
        shown: matching.into_iter().take(MARKET_PAGE_LIMIT).collect(),
        filter,
        games,
        item_types,
        viewer_account,
        viewer_balance,
    })
}

/// The marketplace page for the request, filtered by `query`, with `error` (a refused buy) shown on it.
async fn market_response(
    state: &AppState,
    context: &RequestContext,
    query: &str,
    status: StatusCode,
    error: Option<&CommandError>,
) -> Response {
    let loaded = match load_viewer_with_id(state, context).await {
        Ok((viewer, account)) => load_market_view(state, account, query)
            .await
            .map(|view| (viewer, view)),
        Err(error) => Err(error),
    };
    match loaded {
        Ok((viewer, view)) => no_store_page(
            status,
            render_market_page(&state.config, &viewer, &view, error),
        ),
        Err(load_error) => error_page(state, context, &load_error).await,
    }
}

async fn market_page(
    State(state): State<AppState>,
    context: RequestContext,
    RawQuery(query): RawQuery,
) -> Response {
    market_response(
        &state,
        &context,
        query.as_deref().unwrap_or(""),
        StatusCode::OK,
        None,
    )
    .await
}

async fn trades_page(State(state): State<AppState>, context: RequestContext) -> Response {
    let loaded = match require_account(&state, &context).await {
        Ok(account) => load_trade_history(&state.pool, account.id)
            .await
            .map(|trades| (account, trades)),
        Err(error) => Err(error),
    };
    match loaded {
        Ok((account, trades)) => {
            let viewer = PageViewer {
                csrf_token: context.csrf.value.clone(),
                account: Some(account.summary),
            };
            no_store_page(
                StatusCode::OK,
                render_trades_page(&state.config, &viewer, &trades),
            )
        }
        Err(error) => error_page(&state, &context, &error).await,
    }
}

/// Fields of the list form.
#[derive(Debug, Clone, Deserialize)]
pub struct ListForm {
    #[serde(default)]
    pub csrf_token: String,
    #[serde(default)]
    pub price: String,
}

/// Fields of the cancel and buy forms.
#[derive(Debug, Clone, Deserialize)]
pub struct MarketActionForm {
    #[serde(default)]
    pub csrf_token: String,
}

/// 303 to the inventory: where every marketplace form goes on success.
fn redirect_to_inventory() -> Response {
    let mut response = StatusCode::SEE_OTHER.into_response();
    response.headers_mut().insert(
        LOCATION,
        HeaderValue::from_static(page_path_of(INVENTORY_COMMAND_ID)),
    );
    response
}

/// Runs a marketplace form: CSRF, then the signed-in account, then `action`.
async fn run_market_form<F, Fut, T>(
    state: &AppState,
    context: &RequestContext,
    csrf_token: &str,
    action: F,
) -> Result<T, CommandError>
where
    F: FnOnce(i64) -> Fut,
    Fut: std::future::Future<Output = Result<T, CommandError>>,
{
    check_csrf(&context.csrf, Some(csrf_token))?;
    let account = require_account(state, context).await?;
    action(account.id).await
}

/// The answer of a marketplace form: 303 to the inventory, the error on `on_error`'s page for a refusal of
/// the marketplace rules, or the error page (CSRF, signed out, database).
async fn market_form_response<T>(
    state: &AppState,
    context: &RequestContext,
    result: Result<T, CommandError>,
    show_on_market: bool,
) -> Response {
    match result {
        Ok(_) => redirect_to_inventory(),
        Err(error) if is_market_refusal(error.code) => {
            let status = status_of_error(error.code);
            if show_on_market {
                market_response(state, context, "", status, Some(&error)).await
            } else {
                inventory_response(state, context, status, Some(&error)).await
            }
        }
        Err(error) => error_page(state, context, &error).await,
    }
}

/// Refusals a signed-in player can cause by acting on a stale page; shown on the page, not the error page.
fn is_market_refusal(code: &str) -> bool {
    !matches!(
        code,
        ERROR_CSRF_MISSING | ERROR_CSRF_MISMATCH | ERROR_NOT_SIGNED_IN | ERROR_DATABASE
    )
}

async fn list_form(
    State(state): State<AppState>,
    context: RequestContext,
    Path(item_id): Path<String>,
    Form(form): Form<ListForm>,
) -> Response {
    let result = run_market_form(&state, &context, &form.csrf_token, |seller| {
        let pool = state.pool.clone();
        async move {
            let item_id = parse_id(&item_id, "item")?;
            let price = parse_price(&form.price)?;
            list_item(&pool, seller, item_id, price).await
        }
    })
    .await;
    market_form_response(&state, &context, result, false).await
}

async fn cancel_form(
    State(state): State<AppState>,
    context: RequestContext,
    Path(listing_id): Path<String>,
    Form(form): Form<MarketActionForm>,
) -> Response {
    let result = run_market_form(&state, &context, &form.csrf_token, |actor| {
        let pool = state.pool.clone();
        async move {
            let listing_id = parse_id(&listing_id, "listing")?;
            cancel_listing(&pool, actor, listing_id).await
        }
    })
    .await;
    market_form_response(&state, &context, result, false).await
}

async fn buy_form(
    State(state): State<AppState>,
    context: RequestContext,
    Path(listing_id): Path<String>,
    Form(form): Form<MarketActionForm>,
) -> Response {
    let result = run_market_form(&state, &context, &form.csrf_token, |buyer| {
        let pool = state.pool.clone();
        async move {
            let listing_id = parse_id(&listing_id, "listing")?;
            buy_listing(&pool, buyer, listing_id).await
        }
    })
    .await;
    market_form_response(&state, &context, result, true).await
}

/// The server key of a game server request (`Authorization: Bearer <key>`).
fn server_key_of(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(crate::server_keys::bearer_key)
}

/// Parses the JSON body of an item API call; `usage` is the body shape the message shows.
pub fn parse_item_request<T: serde::de::DeserializeOwned>(
    body: &str,
    usage: &str,
) -> Result<T, CommandError> {
    serde_json::from_str(body).map_err(|error| CommandError {
        code: ERROR_INVALID_ITEM_REQUEST,
        message: format!("the body must be JSON {usage}: {error}"),
    })
}

pub const ITEM_TYPES_USAGE: &str = "{\"schema_version\": 1, \"types\": [{\"type_key\": \"iron_sword\", \"name\": \"Iron Sword\", \"tradable\": true}]}";
pub const ITEMS_GRANT_USAGE: &str = "{\"player_id\": \"p_...\", \"type_key\": \"iron_sword\", \"idempotency_key\": \"...\", \"attributes\": {}}";
pub const ITEMS_CONSUME_USAGE: &str =
    "{\"player_id\": \"p_...\", \"item_id\": 1, \"idempotency_key\": \"...\"}";

/// A game API answer: the value as JSON, or `{"error"}` with its status; never cached.
fn game_api_response<T: Serialize>(result: Result<T, CommandError>) -> Response {
    let mut response = match result {
        Ok(value) => (StatusCode::OK, Json(value)).into_response(),
        Err(error) => (
            status_of_error(error.code),
            Json(CommandErrorBody { error }),
        )
            .into_response(),
    };
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn item_types_api(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let result = match parse_item_request::<DeclareItemTypesRequest>(&body, ITEM_TYPES_USAGE) {
        Ok(request) => declare_item_types(&state.pool, server_key_of(&headers), &request).await,
        Err(error) => Err(error),
    };
    game_api_response(result)
}

async fn items_grant_api(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let result = match parse_item_request::<GrantItemRequest>(&body, ITEMS_GRANT_USAGE) {
        Ok(request) => {
            grant_item(
                &state.pool,
                &state.game_limits,
                server_key_of(&headers),
                &request,
            )
            .await
        }
        Err(error) => Err(error),
    };
    game_api_response(result)
}

async fn items_consume_api(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let result = match parse_item_request::<ConsumeItemRequest>(&body, ITEMS_CONSUME_USAGE) {
        Ok(request) => consume_item(&state.pool, server_key_of(&headers), &request).await,
        Err(error) => Err(error),
    };
    game_api_response(result)
}

/// Parses the JSON body of a rankings API call; `usage` is the body shape the message shows.
pub fn parse_board_request<T: serde::de::DeserializeOwned>(
    body: &str,
    usage: &str,
) -> Result<T, CommandError> {
    serde_json::from_str(body).map_err(|error| CommandError {
        code: ERROR_INVALID_BOARD_REQUEST,
        message: format!("the body must be JSON {usage}: {error}"),
    })
}

pub const BOARDS_USAGE: &str = "{\"schema_version\": 1, \"boards\": [{\"board_key\": \"best_score\", \"name\": \"Best score\", \"order\": \"higher_is_better\", \"scope\": \"all_time\", \"min_value\": 0, \"max_value\": 1000000}]}";
pub const SCORES_USAGE: &str = "{\"player_id\": \"p_...\", \"board_key\": \"best_score\", \"value\": 1200, \"idempotency_key\": \"...\"}";

async fn boards_api(State(state): State<AppState>, headers: HeaderMap, body: String) -> Response {
    let result = match parse_board_request::<DeclareBoardsRequest>(&body, BOARDS_USAGE) {
        Ok(request) => declare_boards(&state.pool, server_key_of(&headers), &request).await,
        Err(error) => Err(error),
    };
    game_api_response(result)
}

async fn scores_api(State(state): State<AppState>, headers: HeaderMap, body: String) -> Response {
    let result = match parse_board_request::<ReportScoreRequest>(&body, SCORES_USAGE) {
        Ok(request) => {
            report_score(
                &state.pool,
                &state.game_limits,
                server_key_of(&headers),
                &request,
            )
            .await
        }
        Err(error) => Err(error),
    };
    game_api_response(result)
}

/// Query of `GET /api/v1/game/items`.
#[derive(Debug, Clone, Deserialize)]
pub struct ItemsQuery {
    #[serde(default)]
    pub player: String,
}

async fn items_list_api(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ItemsQuery>,
) -> Response {
    game_api_response(list_player_items(&state.pool, server_key_of(&headers), &query.player).await)
}

/// Headers of every answer that carries a play token: never cached, never leaked as a Referer.
fn add_secret_page_headers(response: &mut Response) {
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
        .headers_mut()
        .insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
}

/// Fields of the Play form.
#[derive(Debug, Clone, Deserialize)]
pub struct PlayForm {
    #[serde(default)]
    pub csrf_token: String,
}

async fn play_form(
    State(state): State<AppState>,
    context: RequestContext,
    Path(slug): Path<String>,
    Form(form): Form<PlayForm>,
) -> Response {
    let result = match check_csrf(&context.csrf, Some(&form.csrf_token)) {
        Ok(()) => start_play(&state, &context, &slug).await,
        Err(error) => Err(error),
    };
    match result {
        Ok(started) => {
            let mut response = (StatusCode::OK, Html(started.html)).into_response();
            add_secret_page_headers(&mut response);
            response
        }
        Err(error) => error_page(&state, &context, &error).await,
    }
}

async fn build_file(
    State(state): State<AppState>,
    context: RequestContext,
    Path(path): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    // A game server connected to the relay says where it is; its file on disk, if any, is the fallback.
    if let Some(folder) = path.strip_suffix(&format!("/{SERVER_OFFER_FILE_NAME}"))
        && build_file_path(&state.builds_dir, &path).is_some()
        && let Some(offer) = connected_server_offer(&state, folder).await
    {
        return (
            [
                (header::CONTENT_TYPE, "application/json"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            offer,
        )
            .into_response();
    }
    let file = build_file_path(&state.builds_dir, &path)
        .and_then(|file| content_type_of(&file).map(|content_type| (file, content_type)));
    let Some((file, content_type)) = file else {
        return not_found(State(state), context, uri).await;
    };
    let accepted = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    match read_build_file(&file, accepted).await {
        Ok((bytes, encoding)) => {
            let mut response = ([(header::CONTENT_TYPE, content_type)], bytes).into_response();
            response
                .headers_mut()
                .insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
            response
                .headers_mut()
                .insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
            if let Some(encoding) = encoding {
                response
                    .headers_mut()
                    .insert(header::CONTENT_ENCODING, HeaderValue::from_static(encoding));
            }
            if crate::game_builds::is_never_cached(&file) {
                response
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            }
            response
        }
        Err(_) => not_found(State(state), context, uri).await,
    }
}

/// The bytes to send for `file`: its best compressed copy the browser accepts (with its `Content-Encoding`), else the
/// file itself. A copy without its file is never sent.
async fn read_build_file(
    file: &std::path::Path,
    accept_encoding: &str,
) -> std::io::Result<(Vec<u8>, Option<&'static str>)> {
    if tokio::fs::metadata(file).await?.is_file() {
        for (encoding, suffix) in COMPRESSED_COPIES {
            if accepts_encoding(accept_encoding, encoding)
                && let Ok(bytes) = tokio::fs::read(compressed_copy(file, suffix)).await
            {
                return Ok((bytes, Some(encoding)));
            }
        }
    }
    Ok((tokio::fs::read(file).await?, None))
}

/// Body of `POST /api/v1/game/verify-token`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifyTokenRequest {
    pub token: String,
    /// Optional: a verify retried with the same key gets the same allow instead of `token_used`.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

/// Answer of `POST /api/v1/game/verify-token`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum VerifyTokenAnswer {
    Allow { player_id: String },
    Deny { error: CommandError },
}

async fn verify_token_api(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let server_key = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(crate::server_keys::bearer_key);
    let result = match serde_json::from_str::<VerifyTokenRequest>(&body) {
        Ok(request) => {
            verify_play_token(
                &state.pool,
                &state.game_limits,
                server_key,
                &request.token,
                request.idempotency_key.as_deref(),
            )
            .await
        }
        Err(error) => Err(CommandError {
            code: ERROR_TOKEN_INVALID,
            message: format!(
                "the body must be JSON {{\"token\": \"<play token>\", \"idempotency_key\": \"<optional>\"}}: {error}"
            ),
        }),
    };
    let (status, answer) = match result {
        Ok(VerifiedPlayer { player_id }) => {
            (StatusCode::OK, VerifyTokenAnswer::Allow { player_id })
        }
        Err(error) => (
            status_of_error(error.code),
            VerifyTokenAnswer::Deny { error },
        ),
    };
    let mut response = (status, Json(answer)).into_response();
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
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

async fn play_js() -> Response {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        PLAY_JS,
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CommandOutcome {
    /// The command opens this page; a browser or script then loads `path`.
    Page { path: String },
    /// The health report.
    Health { report: HealthReport },
    /// The signed-in account (`site.account.whoami`).
    Account { account: AccountSummary },
    /// The Play page (`site.game.play`): rendered for this session (it cannot be fetched again: a page
    /// load would need a new token), with the token it carries, which an agent playing in place of a
    /// browser hands to the game.
    PlayPage {
        path: String,
        play_token: String,
        html: String,
    },
    /// A game server's verify answer (`site.game.verify_token`): allowed as this per-game player id.
    PlayerVerified { player_id: String },
    /// `site.owner.games_seed`, `site.owner.games_load`.
    GamesLoaded { loaded: GamesLoaded },
    /// `site.owner.server_key_create`: the key is shown this once.
    ServerKeyCreated { created: CreatedServerKey },
    /// `site.owner.server_key_revoke`.
    ServerKeysRevoked { revoked: RevokedServerKeys },
    /// `site.owner.ledger_check` when the ledger is consistent.
    LedgerChecked { report: IntegrityReport },
    /// `site.game.item_types_declare`: the same answer as `POST /api/v1/game/item-types`.
    ItemTypesDeclared { declared: ItemTypesDeclared },
    /// `site.game.items_grant`: the same answer as `POST /api/v1/game/items/grant`.
    ItemGranted { granted: GrantedItem },
    /// `site.game.items_consume`: the same answer as `POST /api/v1/game/items/consume`.
    ItemConsumed { consumed: ConsumedItem },
    /// `site.game.items_list`: the same answer as `GET /api/v1/game/items?player=P`.
    PlayerItems { player_items: PlayerItems },
    /// `site.market.list`: the listing (`replayed` when the same list request was repeated).
    Listed { listed: ListedItem },
    /// `site.market.cancel`.
    ListingCancelled { cancelled: CancelledListing },
    /// `site.market.buy`: the trade (`replayed` when this buyer had bought it already).
    Purchased { purchase: Purchase },
    /// `site.game.boards_declare`: the same answer as `POST /api/v1/game/boards`.
    BoardsDeclared { declared: BoardsDeclared },
    /// `site.game.scores_report`: the same answer as `POST /api/v1/game/scores`.
    ScoreReported { reported: ReportedScore },
    /// `site.game.rankings`: one board's current top N, as the game page shows it.
    Rankings { ranking: BoardRanking },
}

/// A command's outcome plus the cookies it sets (session cookie after sign-in, cleared after sign-out).
#[derive(Debug, Clone, PartialEq)]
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
    if call.command.action.is_owner_only() {
        return Err(owner_only_error(call.command.id));
    }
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
        CommandAction::FilterCatalog => {
            let filter = parse_catalog_filter(&arguments[0])?;
            let query = filter.to_query_string();
            let path = if query.is_empty() {
                CATALOG_PATH.to_string()
            } else {
                format!("{CATALOG_PATH}?{query}")
            };
            Ok(CommandResult::without_cookies(CommandOutcome::Page {
                path,
            }))
        }
        CommandAction::OpenGame => {
            let game = published_game(&state.pool, &arguments[0]).await?;
            Ok(CommandResult::without_cookies(CommandOutcome::Page {
                path: game_page_path(&game.slug),
            }))
        }
        CommandAction::PlayGame => {
            let started = start_play(state, context, &arguments[0]).await?;
            Ok(CommandResult::without_cookies(CommandOutcome::PlayPage {
                path: game_play_path(&started.game.slug),
                play_token: started.play_token,
                html: started.html,
            }))
        }
        CommandAction::VerifyPlayToken => {
            let verified = verify_play_token(
                &state.pool,
                &state.game_limits,
                Some(&arguments[0]),
                &arguments[1],
                None,
            )
            .await?;
            Ok(CommandResult::without_cookies(
                CommandOutcome::PlayerVerified {
                    player_id: verified.player_id,
                },
            ))
        }
        CommandAction::OpenWallet { path } => {
            require_account(state, context).await?;
            Ok(CommandResult::without_cookies(CommandOutcome::Page {
                path: path.to_string(),
            }))
        }
        CommandAction::ClaimFaucet { .. } => {
            let account = require_account(state, context).await?;
            claim_test_faucet(&state.pool, account.id).await?;
            Ok(CommandResult::without_cookies(CommandOutcome::Page {
                path: page_path_of(WALLET_COMMAND_ID).to_string(),
            }))
        }
        CommandAction::OpenInventory { path } => {
            require_account(state, context).await?;
            Ok(CommandResult::without_cookies(CommandOutcome::Page {
                path: path.to_string(),
            }))
        }
        CommandAction::DeclareItemTypes => {
            let request = parse_item_request(&arguments[1], ITEM_TYPES_USAGE)?;
            let declared = declare_item_types(&state.pool, Some(&arguments[0]), &request).await?;
            Ok(CommandResult::without_cookies(
                CommandOutcome::ItemTypesDeclared { declared },
            ))
        }
        CommandAction::GrantItem => {
            let request = parse_item_request(&arguments[1], ITEMS_GRANT_USAGE)?;
            let granted = grant_item(
                &state.pool,
                &state.game_limits,
                Some(&arguments[0]),
                &request,
            )
            .await?;
            Ok(CommandResult::without_cookies(
                CommandOutcome::ItemGranted { granted },
            ))
        }
        CommandAction::ConsumeItem => {
            let request = parse_item_request(&arguments[1], ITEMS_CONSUME_USAGE)?;
            let consumed = consume_item(&state.pool, Some(&arguments[0]), &request).await?;
            Ok(CommandResult::without_cookies(
                CommandOutcome::ItemConsumed { consumed },
            ))
        }
        CommandAction::ListPlayerItems => {
            let player_items =
                list_player_items(&state.pool, Some(&arguments[0]), &arguments[1]).await?;
            Ok(CommandResult::without_cookies(
                CommandOutcome::PlayerItems { player_items },
            ))
        }
        CommandAction::FilterMarket => {
            let query = parse_market_filter(&arguments[0])?.to_query_string();
            let path = if query.is_empty() {
                MARKET_PATH.to_string()
            } else {
                format!("{MARKET_PATH}?{query}")
            };
            Ok(CommandResult::without_cookies(CommandOutcome::Page {
                path,
            }))
        }
        CommandAction::ListItem => {
            let seller = require_account(state, context).await?;
            let item_id = parse_id(&arguments[0], "item")?;
            let price = parse_price(&arguments[1])?;
            let listed = list_item(&state.pool, seller.id, item_id, price).await?;
            Ok(CommandResult::without_cookies(CommandOutcome::Listed {
                listed,
            }))
        }
        CommandAction::CancelListing => {
            let actor = require_account(state, context).await?;
            let listing_id = parse_id(&arguments[0], "listing")?;
            let cancelled = cancel_listing(&state.pool, actor.id, listing_id).await?;
            Ok(CommandResult::without_cookies(
                CommandOutcome::ListingCancelled { cancelled },
            ))
        }
        CommandAction::BuyListing => {
            let buyer = require_account(state, context).await?;
            let listing_id = parse_id(&arguments[0], "listing")?;
            let purchase = buy_listing(&state.pool, buyer.id, listing_id).await?;
            Ok(CommandResult::without_cookies(CommandOutcome::Purchased {
                purchase,
            }))
        }
        CommandAction::OpenTrades { path } => {
            require_account(state, context).await?;
            Ok(CommandResult::without_cookies(CommandOutcome::Page {
                path: path.to_string(),
            }))
        }
        CommandAction::DeclareBoards => {
            let request = parse_board_request(&arguments[1], BOARDS_USAGE)?;
            let declared = declare_boards(&state.pool, Some(&arguments[0]), &request).await?;
            Ok(CommandResult::without_cookies(
                CommandOutcome::BoardsDeclared { declared },
            ))
        }
        CommandAction::ReportScore => {
            let request = parse_board_request(&arguments[1], SCORES_USAGE)?;
            let reported = report_score(
                &state.pool,
                &state.game_limits,
                Some(&arguments[0]),
                &request,
            )
            .await?;
            Ok(CommandResult::without_cookies(
                CommandOutcome::ScoreReported { reported },
            ))
        }
        CommandAction::ShowRankings => {
            let game = published_game(&state.pool, &arguments[0]).await?;
            let ranking = load_board_ranking(&state.pool, game.id, &arguments[1]).await?;
            Ok(CommandResult::without_cookies(CommandOutcome::Rankings {
                ranking,
            }))
        }
        CommandAction::SeedGames
        | CommandAction::LoadGames
        | CommandAction::CreateServerKey
        | CommandAction::RevokeServerKey
        | CommandAction::CheckLedger => Err(owner_only_error(call.command.id)),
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
            let carries_token = matches!(result.outcome, CommandOutcome::PlayPage { .. });
            let mut response = (StatusCode::OK, Json(result.outcome)).into_response();
            append_set_cookies(&mut response, &result.set_cookies);
            if carries_token {
                add_secret_page_headers(&mut response);
            }
            response
        }
        Err(error) => (
            status_of_error(error.code),
            Json(CommandErrorBody { error }),
        )
            .into_response(),
    }
}
