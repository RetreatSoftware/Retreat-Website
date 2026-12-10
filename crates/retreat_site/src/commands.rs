//! THE command registry of the website (root CLAUDE.md "Everything is a command"; ids from
//! WEBSITE_SPEC.md section 4). Every user-visible behavior has an id here; the UI links, the HTTP
//! endpoint `POST /api/v1/commands` and `.cmds` scripts all dispatch by these ids.
//!
//! This module is pure: it parses a command line and says what the command does. `app::execute_command`
//! performs it. Commands of later build steps are registered as `NotImplemented` so scripts and agents get
//! a clear error naming the step that brings them (since step 7 none is left: step 8 adds no command).

use serde::Serialize;

/// The build step this repository is at (WEBSITE_SPEC.md section 12). Raised by the step that implements more.
pub const CURRENT_BUILD_STEP: u8 = 7;

/// The id of the home page command; the header logo dispatches it.
pub const HOME_COMMAND_ID: &str = "site.home.open";
/// Account command ids (build step 2); the header and the account forms dispatch them.
pub const SIGNUP_PAGE_COMMAND_ID: &str = "site.signup_page.open";
pub const LOGIN_PAGE_COMMAND_ID: &str = "site.login_page.open";
pub const SIGNUP_COMMAND_ID: &str = "site.account.signup";
pub const LOGIN_COMMAND_ID: &str = "site.account.login";
pub const LOGOUT_COMMAND_ID: &str = "site.account.logout";
pub const WHOAMI_COMMAND_ID: &str = "site.account.whoami";

/// Game command ids (build step 3).
pub const CATALOG_COMMAND_ID: &str = "site.catalog.open";
pub const CATALOG_FILTER_COMMAND_ID: &str = "site.catalog.filter";
pub const GAME_OPEN_COMMAND_ID: &str = "site.game.open";
pub const GAME_PLAY_COMMAND_ID: &str = "site.game.play";
pub const VERIFY_TOKEN_COMMAND_ID: &str = "site.game.verify_token";
/// Owner (operator) command ids: run from the `retreat_site owner` CLI and `.cmds` scripts only.
pub const GAMES_SEED_COMMAND_ID: &str = "site.owner.games_seed";
pub const GAMES_LOAD_COMMAND_ID: &str = "site.owner.games_load";
pub const SERVER_KEY_CREATE_COMMAND_ID: &str = "site.owner.server_key_create";
pub const SERVER_KEY_REVOKE_COMMAND_ID: &str = "site.owner.server_key_revoke";
/// Wallet command ids (build step 4).
pub const WALLET_COMMAND_ID: &str = "site.wallet.open";
pub const FAUCET_COMMAND_ID: &str = "site.wallet.faucet";
/// Owner only: the ledger integrity check (WEBSITE_SPEC.md section 9).
pub const LEDGER_CHECK_COMMAND_ID: &str = "site.owner.ledger_check";

/// Inventory and item command ids (build step 5). The `site.game.item*` ones act as a game server, with the
/// game's server key, like `site.game.verify_token`.
pub const INVENTORY_COMMAND_ID: &str = "site.inventory.open";
pub const ITEM_TYPES_DECLARE_COMMAND_ID: &str = "site.game.item_types_declare";
pub const ITEMS_GRANT_COMMAND_ID: &str = "site.game.items_grant";
pub const ITEMS_CONSUME_COMMAND_ID: &str = "site.game.items_consume";
pub const ITEMS_LIST_COMMAND_ID: &str = "site.game.items_list";

/// Marketplace command ids (build step 6). List, cancel and buy act for the signed-in account.
pub const MARKET_COMMAND_ID: &str = "site.market.open";
pub const MARKET_FILTER_COMMAND_ID: &str = "site.market.filter";
pub const MARKET_LIST_COMMAND_ID: &str = "site.market.list";
pub const MARKET_CANCEL_COMMAND_ID: &str = "site.market.cancel";
pub const MARKET_BUY_COMMAND_ID: &str = "site.market.buy";
pub const TRADES_COMMAND_ID: &str = "site.trades.open";

/// Rankings command ids (build step 7). `boards_declare` and `scores_report` act as a game server with the
/// game's server key; `rankings` reads a board's top N like the game page shows it.
pub const BOARDS_DECLARE_COMMAND_ID: &str = "site.game.boards_declare";
pub const SCORES_REPORT_COMMAND_ID: &str = "site.game.scores_report";
pub const RANKINGS_COMMAND_ID: &str = "site.game.rankings";

/// The game server rankings API (`Authorization: Bearer <server key>`): declare boards (`POST`), report a
/// score (`POST`).
pub const BOARDS_PATH: &str = "/api/v1/game/boards";
pub const SCORES_PATH: &str = "/api/v1/game/scores";

/// The marketplace page (`GET`, query `q`, `game`, `type`: `market_rules::parse_market_filter`) and the
/// trade history page (`GET`, signed in).
pub const MARKET_PATH: &str = "/market";
pub const TRADES_PATH: &str = "/trades";
/// Route patterns of the marketplace forms (`POST`, CSRF, signed in): list an inventory item, cancel and buy
/// a listing. Success answers 303 to the inventory; a refusal shows the page the form was on with the error.
pub const LIST_ITEM_ROUTE: &str = "/inventory/items/{item_id}/list";
pub const CANCEL_LISTING_ROUTE: &str = "/market/listings/{listing_id}/cancel";
pub const BUY_LISTING_ROUTE: &str = "/market/listings/{listing_id}/buy";

/// The list form path of an item (matches `LIST_ITEM_ROUTE`).
pub fn list_item_path(item_id: i64) -> String {
    format!("{INVENTORY_PATH}/items/{item_id}/list")
}

/// The cancel form path of a listing (matches `CANCEL_LISTING_ROUTE`).
pub fn cancel_listing_path(listing_id: i64) -> String {
    format!("{MARKET_PATH}/listings/{listing_id}/cancel")
}

/// The buy form path of a listing (matches `BUY_LISTING_ROUTE`).
pub fn buy_listing_path(listing_id: i64) -> String {
    format!("{MARKET_PATH}/listings/{listing_id}/buy")
}

/// The inventory page (`GET`, signed in).
pub const INVENTORY_PATH: &str = "/inventory";
/// The game server item API (`Authorization: Bearer <server key>`): declare types (`POST`), grant (`POST`),
/// consume (`POST`), a player's items (`GET ?player=<player id>`).
pub const ITEM_TYPES_PATH: &str = "/api/v1/game/item-types";
pub const ITEMS_GRANT_PATH: &str = "/api/v1/game/items/grant";
pub const ITEMS_CONSUME_PATH: &str = "/api/v1/game/items/consume";
pub const ITEMS_PATH: &str = "/api/v1/game/items";

/// The wallet page (`GET`, signed in) and its faucet form (`POST`, CSRF, signed in; then the wallet).
pub const WALLET_PATH: &str = "/wallet";
pub const FAUCET_PATH: &str = "/wallet/faucet";

/// The catalog page (`GET`, query `q`, `sort`, `tag`: `catalog_rules`).
pub const CATALOG_PATH: &str = "/games";
/// Route patterns of a game's page (`GET`) and its Play form (`POST`, answers the Play page).
pub const GAME_PAGE_ROUTE: &str = "/games/{slug}";
pub const GAME_PLAY_ROUTE: &str = "/games/{slug}/play";
/// The game server API: verify a play token (`Authorization: Bearer <server key>`).
pub const VERIFY_TOKEN_PATH: &str = "/api/v1/game/verify-token";

/// The page path of the game `slug` (matches `GAME_PAGE_ROUTE`). The slug must be valid.
pub fn game_page_path(slug: &str) -> String {
    format!("{CATALOG_PATH}/{slug}")
}

/// The Play form path of the game `slug` (matches `GAME_PLAY_ROUTE`). The slug must be valid.
pub fn game_play_path(slug: &str) -> String {
    format!("{CATALOG_PATH}/{slug}/play")
}

/// Where the account pages live. `GET` shows the form, `POST` submits it (the same path), so a form's
/// `action` and its command's page are one value.
pub const SIGNUP_PATH: &str = "/signup";
pub const LOGIN_PATH: &str = "/login";
/// `POST` only: the sign-out form of the header.
pub const LOGOUT_PATH: &str = "/logout";

/// What a command does when executed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandAction {
    /// Opens a server-rendered page at this path.
    OpenPage { path: &'static str },
    /// Reports the service and database health (same data as `GET /health`).
    CheckHealth,
    /// Creates an account and signs it in (`accounts::sign_up`); its HTML form posts to `form_path`.
    SignUp { form_path: &'static str },
    /// Signs in (`accounts::log_in`); its HTML form posts to `form_path`.
    LogIn { form_path: &'static str },
    /// Signs out (`accounts::log_out`); its HTML form posts to `form_path`.
    LogOut { form_path: &'static str },
    /// Reports the signed-in account, or fails with `not_signed_in`.
    WhoAmI,
    /// Opens the catalog with a filter (`site.catalog.filter <query>`, `catalog_rules`).
    FilterCatalog,
    /// Opens a published game's page (`game_not_found` otherwise).
    OpenGame,
    /// Issues a play token for the signed-in account and opens the Play page (`game_access`).
    PlayGame,
    /// What a game server does: verifies and spends a play token with the game's server key, the same
    /// function as `POST /api/v1/game/verify-token`.
    VerifyPlayToken,
    /// Owner only: loads the compiled-in seed game list (`games::seed_games`).
    SeedGames,
    /// Owner only: registers or updates the games of a games file (`games::load_games_file`).
    LoadGames,
    /// Owner only: creates a game's server key (shown once) and revokes its previous one.
    CreateServerKey,
    /// Owner only: revokes a game's server key.
    RevokeServerKey,
    /// Opens the signed-in account's wallet page at `path` (`not_signed_in` otherwise).
    OpenWallet { path: &'static str },
    /// Claims the test faucet for the signed-in account (`wallet::claim_test_faucet`), then opens the
    /// wallet; its HTML form posts to `form_path`.
    ClaimFaucet { form_path: &'static str },
    /// Owner only: runs the ledger integrity check (`wallet::run_ledger_check`).
    CheckLedger,
    /// Opens the signed-in account's inventory page at `path` (`not_signed_in` otherwise).
    OpenInventory { path: &'static str },
    /// As a game server: declares or updates item types (`items::declare_item_types`, the same function
    /// as `POST /api/v1/game/item-types`; the request argument is that JSON body).
    DeclareItemTypes,
    /// As a game server: grants a player an item (`items::grant_item`, `POST /api/v1/game/items/grant`).
    GrantItem,
    /// As a game server: consumes a player's item (`items::consume_item`, `POST /api/v1/game/items/consume`).
    ConsumeItem,
    /// As a game server: lists what a player holds in the game (`items::list_player_items`,
    /// `GET /api/v1/game/items?player=<player id>`).
    ListPlayerItems,
    /// Opens the marketplace with a filter (`site.market.filter <query>`, `market_rules::parse_market_filter`).
    FilterMarket,
    /// Lists the signed-in account's item for a price (`market::list_item`); answers the listing.
    ListItem,
    /// Cancels the signed-in account's listing (`market::cancel_listing`); answers the cancel.
    CancelListing,
    /// Buys a listing for the signed-in account in one transaction (`market::buy_listing`); answers the trade.
    BuyListing,
    /// Opens the signed-in account's trade history at `path` (`not_signed_in` otherwise).
    OpenTrades { path: &'static str },
    /// As a game server: declares or updates boards (`rankings::declare_boards`, the same function as
    /// `POST /api/v1/game/boards`; the request argument is that JSON body).
    DeclareBoards,
    /// As a game server: reports a player's score (`rankings::report_score`, `POST /api/v1/game/scores`).
    ReportScore,
    /// Reads a published game's board: its current top N (`rankings::load_board_ranking`).
    ShowRankings,
    /// Registered for a later build step; executing it fails with `not_implemented`.
    NotImplemented { build_step: u8 },
}

impl CommandAction {
    /// True for commands that change state. They need the CSRF token (`csrf.rs`): the `x-retreat-csrf`
    /// header through the command API, the `csrf_token` field in a form.
    pub fn changes_state(self) -> bool {
        match self {
            CommandAction::SignUp { .. }
            | CommandAction::LogIn { .. }
            | CommandAction::LogOut { .. }
            | CommandAction::PlayGame
            | CommandAction::VerifyPlayToken
            | CommandAction::SeedGames
            | CommandAction::LoadGames
            | CommandAction::CreateServerKey
            | CommandAction::RevokeServerKey
            | CommandAction::ClaimFaucet { .. }
            | CommandAction::DeclareItemTypes
            | CommandAction::GrantItem
            | CommandAction::ConsumeItem
            | CommandAction::ListItem
            | CommandAction::CancelListing
            | CommandAction::BuyListing
            | CommandAction::DeclareBoards
            | CommandAction::ReportScore => true,
            // The ledger check only reads.
            CommandAction::OpenPage { .. }
            | CommandAction::CheckHealth
            | CommandAction::WhoAmI
            | CommandAction::FilterCatalog
            | CommandAction::OpenGame
            | CommandAction::OpenWallet { .. }
            | CommandAction::OpenInventory { .. }
            | CommandAction::ListPlayerItems
            | CommandAction::CheckLedger
            | CommandAction::FilterMarket
            | CommandAction::OpenTrades { .. }
            | CommandAction::ShowRankings
            | CommandAction::NotImplemented { .. } => false,
        }
    }

    /// True for the owner's commands (decision D6: only the owner registers games and manages keys). They
    /// run only from the `retreat_site owner` CLI and `.cmds` scripts (`owner_commands.rs`), which act on the
    /// database directly; `POST /api/v1/commands` refuses them with `operator_only`.
    pub fn is_owner_only(self) -> bool {
        match self {
            CommandAction::SeedGames
            | CommandAction::LoadGames
            | CommandAction::CreateServerKey
            | CommandAction::RevokeServerKey
            | CommandAction::CheckLedger => true,
            CommandAction::OpenPage { .. }
            | CommandAction::CheckHealth
            | CommandAction::OpenWallet { .. }
            | CommandAction::ClaimFaucet { .. }
            | CommandAction::SignUp { .. }
            | CommandAction::LogIn { .. }
            | CommandAction::LogOut { .. }
            | CommandAction::WhoAmI
            | CommandAction::FilterCatalog
            | CommandAction::OpenGame
            | CommandAction::PlayGame
            | CommandAction::VerifyPlayToken
            | CommandAction::OpenInventory { .. }
            | CommandAction::DeclareItemTypes
            | CommandAction::GrantItem
            | CommandAction::ConsumeItem
            | CommandAction::ListPlayerItems
            | CommandAction::FilterMarket
            | CommandAction::ListItem
            | CommandAction::CancelListing
            | CommandAction::BuyListing
            | CommandAction::OpenTrades { .. }
            | CommandAction::DeclareBoards
            | CommandAction::ReportScore
            | CommandAction::ShowRankings
            | CommandAction::NotImplemented { .. } => false,
        }
    }
}

/// One registered command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SiteCommand {
    /// Stable id, e.g. `site.catalog.open`.
    pub id: &'static str,
    /// Names of the positional arguments, in order (e.g. `["slug"]`). A last name ending in `...`
    /// (`REST_ARGUMENT_SUFFIX`, e.g. `"request..."`) takes the rest of the line, spaces included: how a
    /// JSON request body is passed (`site.game.items_grant <server_key> <request...>`).
    pub arguments: &'static [&'static str],
    /// One line saying what the command does.
    pub summary: &'static str,
    pub action: CommandAction,
}

/// Every command of the site, in the order of WEBSITE_SPEC.md section 4.
pub const SITE_COMMANDS: &[SiteCommand] = &[
    SiteCommand {
        id: HOME_COMMAND_ID,
        arguments: &[],
        summary: "Open the home page",
        action: CommandAction::OpenPage { path: "/" },
    },
    SiteCommand {
        id: "site.health.check",
        arguments: &[],
        summary: "Report service and database health",
        action: CommandAction::CheckHealth,
    },
    SiteCommand {
        id: CATALOG_COMMAND_ID,
        arguments: &[],
        summary: "Open the catalog of published games",
        action: CommandAction::OpenPage { path: CATALOG_PATH },
    },
    // One argument without spaces: the catalog query string, e.g. `q=dungeon+crawler&sort=title&tag=rpg`.
    SiteCommand {
        id: CATALOG_FILTER_COMMAND_ID,
        arguments: &["query"],
        summary: "Open the catalog searched, sorted or filtered by tag (query: q=..&sort=newest|title&tag=..)",
        action: CommandAction::FilterCatalog,
    },
    SiteCommand {
        id: GAME_OPEN_COMMAND_ID,
        arguments: &["slug"],
        summary: "Open a game's page",
        action: CommandAction::OpenGame,
    },
    SiteCommand {
        id: GAME_PLAY_COMMAND_ID,
        arguments: &["slug"],
        summary: "Play a game in the browser (signed in; issues a 5-minute single-use play token)",
        action: CommandAction::PlayGame,
    },
    SiteCommand {
        id: VERIFY_TOKEN_COMMAND_ID,
        arguments: &["server_key", "token"],
        summary: "As a game server: verify and spend a play token (answers the per-game player id)",
        action: CommandAction::VerifyPlayToken,
    },
    SiteCommand {
        id: GAMES_SEED_COMMAND_ID,
        arguments: &[],
        summary: "Owner: register the seeded game list (development, tests, scripts)",
        action: CommandAction::SeedGames,
    },
    SiteCommand {
        id: GAMES_LOAD_COMMAND_ID,
        arguments: &["file"],
        summary: "Owner: register or update the games of a games file (.toml, format in seeds/games.toml)",
        action: CommandAction::LoadGames,
    },
    SiteCommand {
        id: SERVER_KEY_CREATE_COMMAND_ID,
        arguments: &["slug"],
        summary: "Owner: create a game's server key (shown once; revokes the previous key)",
        action: CommandAction::CreateServerKey,
    },
    SiteCommand {
        id: SERVER_KEY_REVOKE_COMMAND_ID,
        arguments: &["slug"],
        summary: "Owner: revoke a game's server key",
        action: CommandAction::RevokeServerKey,
    },
    SiteCommand {
        id: SIGNUP_PAGE_COMMAND_ID,
        arguments: &[],
        summary: "Open the sign-up page",
        action: CommandAction::OpenPage { path: SIGNUP_PATH },
    },
    SiteCommand {
        id: LOGIN_PAGE_COMMAND_ID,
        arguments: &[],
        summary: "Open the sign-in page",
        action: CommandAction::OpenPage { path: LOGIN_PATH },
    },
    // Command arguments are split on whitespace, so a display name given here has no spaces; the
    // sign-up form accepts spaces.
    SiteCommand {
        id: SIGNUP_COMMAND_ID,
        arguments: &["email", "display_name", "password"],
        summary: "Create an account and sign in (then opens the home page)",
        action: CommandAction::SignUp {
            form_path: SIGNUP_PATH,
        },
    },
    SiteCommand {
        id: LOGIN_COMMAND_ID,
        arguments: &["email", "password"],
        summary: "Sign in with email and password (then opens the home page)",
        action: CommandAction::LogIn {
            form_path: LOGIN_PATH,
        },
    },
    SiteCommand {
        id: LOGOUT_COMMAND_ID,
        arguments: &[],
        summary: "Sign out (then opens the home page)",
        action: CommandAction::LogOut {
            form_path: LOGOUT_PATH,
        },
    },
    SiteCommand {
        id: WHOAMI_COMMAND_ID,
        arguments: &[],
        summary: "Report the signed-in account",
        action: CommandAction::WhoAmI,
    },
    SiteCommand {
        id: WALLET_COMMAND_ID,
        arguments: &[],
        summary: "Open the wallet: test balance, ledger history, test faucet (signed in)",
        action: CommandAction::OpenWallet { path: WALLET_PATH },
    },
    SiteCommand {
        id: FAUCET_COMMAND_ID,
        arguments: &[],
        summary: "Claim the test faucet: test RET once per account per UTC day (signed in; then opens the wallet)",
        action: CommandAction::ClaimFaucet {
            form_path: FAUCET_PATH,
        },
    },
    SiteCommand {
        id: LEDGER_CHECK_COMMAND_ID,
        arguments: &[],
        summary: "Owner: check the ledger (per-account sums match the balance view, supply equals test mints)",
        action: CommandAction::CheckLedger,
    },
    SiteCommand {
        id: INVENTORY_COMMAND_ID,
        arguments: &[],
        summary: "Open the inventory: the account's items by game, with state (signed in)",
        action: CommandAction::OpenInventory {
            path: INVENTORY_PATH,
        },
    },
    SiteCommand {
        id: ITEM_TYPES_DECLARE_COMMAND_ID,
        arguments: &["server_key", "request..."],
        summary: "As a game server: declare or update item types; request is the JSON body of POST /api/v1/game/item-types",
        action: CommandAction::DeclareItemTypes,
    },
    SiteCommand {
        id: ITEMS_GRANT_COMMAND_ID,
        arguments: &["server_key", "request..."],
        summary: "As a game server: grant a player an item; request is the JSON body of POST /api/v1/game/items/grant",
        action: CommandAction::GrantItem,
    },
    SiteCommand {
        id: ITEMS_CONSUME_COMMAND_ID,
        arguments: &["server_key", "request..."],
        summary: "As a game server: consume a player's item; request is the JSON body of POST /api/v1/game/items/consume",
        action: CommandAction::ConsumeItem,
    },
    SiteCommand {
        id: ITEMS_LIST_COMMAND_ID,
        arguments: &["server_key", "player_id"],
        summary: "As a game server: list what a player holds in the game (listed items are unavailable)",
        action: CommandAction::ListPlayerItems,
    },
    SiteCommand {
        id: MARKET_COMMAND_ID,
        arguments: &[],
        summary: "Open the marketplace: open listings with price in test RET, Buy",
        action: CommandAction::OpenPage { path: MARKET_PATH },
    },
    // One argument without spaces: the marketplace query string, e.g. `q=sword&game=arena&type=iron_sword`.
    SiteCommand {
        id: MARKET_FILTER_COMMAND_ID,
        arguments: &["query"],
        summary: "Open the marketplace searched or filtered by game and item type (query: q=..&game=<slug>&type=<type key>)",
        action: CommandAction::FilterMarket,
    },
    SiteCommand {
        id: MARKET_LIST_COMMAND_ID,
        arguments: &["item", "price"],
        summary: "List an owned tradable item of your inventory for sale at a price in whole test RET (signed in)",
        action: CommandAction::ListItem,
    },
    SiteCommand {
        id: MARKET_CANCEL_COMMAND_ID,
        arguments: &["listing"],
        summary: "Cancel your open listing; the item returns to your inventory (signed in)",
        action: CommandAction::CancelListing,
    },
    SiteCommand {
        id: MARKET_BUY_COMMAND_ID,
        arguments: &["listing"],
        summary: "Buy a marketplace listing with your test balance, in one transaction (signed in)",
        action: CommandAction::BuyListing,
    },
    SiteCommand {
        id: TRADES_COMMAND_ID,
        arguments: &[],
        summary: "Open the trade history: your purchases and sales (signed in)",
        action: CommandAction::OpenTrades { path: TRADES_PATH },
    },
    SiteCommand {
        id: BOARDS_DECLARE_COMMAND_ID,
        arguments: &["server_key", "request..."],
        summary: "As a game server: declare or update ranking boards; request is the JSON body of POST /api/v1/game/boards",
        action: CommandAction::DeclareBoards,
    },
    SiteCommand {
        id: SCORES_REPORT_COMMAND_ID,
        arguments: &["server_key", "request..."],
        summary: "As a game server: report a player's score for a board; request is the JSON body of POST /api/v1/game/scores",
        action: CommandAction::ReportScore,
    },
    SiteCommand {
        id: RANKINGS_COMMAND_ID,
        arguments: &["slug", "board_key"],
        summary: "Read a game's board: its current top entries (ranking_rules::RANKING_TOP_N; this ISO week in UTC for a weekly board) with display names",
        action: CommandAction::ShowRankings,
    },
];

/// A parsed command line: a registered command and its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandCall {
    pub command: SiteCommand,
    pub arguments: Vec<String>,
}

/// Why a command could not run. `code` is stable (scripts match it with `expect_error <code>`);
/// `message` says what went wrong and what to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandError {
    pub code: &'static str,
    pub message: String,
}

pub const ERROR_EMPTY_LINE: &str = "empty_line";
pub const ERROR_UNKNOWN_COMMAND: &str = "unknown_command";
pub const ERROR_WRONG_ARGUMENTS: &str = "wrong_arguments";
pub const ERROR_NOT_IMPLEMENTED: &str = "not_implemented";
pub const ERROR_HEALTH_FAILED: &str = "health_failed";

/// Finds a registered command by id.
pub fn find_command(id: &str) -> Option<&'static SiteCommand> {
    SITE_COMMANDS.iter().find(|command| command.id == id)
}

/// The page path of an `OpenPage`, `OpenWallet`, `OpenInventory` or `OpenTrades` command. Panics on any other id: that is a bug in the
/// caller's constant, not a runtime condition.
pub fn page_path_of(id: &str) -> &'static str {
    match find_command(id).map(|command| command.action) {
        Some(
            CommandAction::OpenPage { path }
            | CommandAction::OpenWallet { path }
            | CommandAction::OpenInventory { path }
            | CommandAction::OpenTrades { path },
        ) => path,
        other => {
            panic!("page_path_of({id}): not an OpenPage command in SITE_COMMANDS (found {other:?})")
        }
    }
}

/// The form path of a `SignUp`, `LogIn`, `LogOut` or `ClaimFaucet` command. Panics on any other id: a bug in the
/// caller's constant, not a runtime condition.
pub fn form_path_of(id: &str) -> &'static str {
    match find_command(id).map(|command| command.action) {
        Some(
            CommandAction::SignUp { form_path }
            | CommandAction::LogIn { form_path }
            | CommandAction::LogOut { form_path }
            | CommandAction::ClaimFaucet { form_path },
        ) => form_path,
        other => {
            panic!("form_path_of({id}): not a form command in SITE_COMMANDS (found {other:?})")
        }
    }
}

/// The suffix of an argument name that takes the rest of the line (see `SiteCommand::arguments`).
pub const REST_ARGUMENT_SUFFIX: &str = "...";

/// True when the command's last argument takes the rest of the line.
pub fn takes_rest_of_line(command: &SiteCommand) -> bool {
    command
        .arguments
        .last()
        .is_some_and(|name| name.ends_with(REST_ARGUMENT_SUFFIX))
}

/// Splits `text` into at most `count` arguments: whitespace-separated words, the last one taking the rest
/// of the text (trimmed). Pure.
fn split_with_rest(text: &str, count: usize) -> Vec<String> {
    let mut arguments = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        if arguments.len() + 1 == count {
            arguments.push(rest.trim_end().to_string());
            break;
        }
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        arguments.push(rest[..end].to_string());
        rest = rest[end..].trim_start();
    }
    arguments
}

/// Parses `<id> [arguments...]` (whitespace-separated) and checks the id and the argument count.
pub fn parse_command_line(line: &str) -> Result<CommandCall, CommandError> {
    let trimmed = line.trim_start();
    let id_end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let after_id = &trimmed[id_end..];
    let mut words = trimmed[..id_end].split_whitespace();
    let Some(id) = words.next() else {
        return Err(CommandError {
            code: ERROR_EMPTY_LINE,
            message: "the command line is empty; send a command id such as `site.home.open`"
                .to_string(),
        });
    };
    let Some(command) = find_command(id) else {
        let known: Vec<&str> = SITE_COMMANDS.iter().map(|command| command.id).collect();
        return Err(CommandError {
            code: ERROR_UNKNOWN_COMMAND,
            message: format!(
                "unknown command `{id}`; known commands: {}",
                known.join(", ")
            ),
        });
    };
    let arguments: Vec<String> = if takes_rest_of_line(command) {
        split_with_rest(after_id, command.arguments.len())
    } else {
        after_id.split_whitespace().map(str::to_string).collect()
    };
    if arguments.len() != command.arguments.len() {
        return Err(CommandError {
            code: ERROR_WRONG_ARGUMENTS,
            message: format!(
                "`{id}` takes {} argument(s) ({}), got {}: usage `{}`",
                command.arguments.len(),
                command.arguments.join(", "),
                arguments.len(),
                usage_of(command)
            ),
        });
    }
    Ok(CommandCall {
        command: *command,
        arguments,
    })
}

/// `site.game.open <slug>`: the id followed by its argument names.
pub fn usage_of(command: &SiteCommand) -> String {
    let mut usage = command.id.to_string();
    for argument in command.arguments {
        usage.push_str(&format!(" <{argument}>"));
    }
    usage
}

/// The error for a command registered for a later build step.
pub fn not_implemented_error(command: &SiteCommand, build_step: u8) -> CommandError {
    CommandError {
        code: ERROR_NOT_IMPLEMENTED,
        message: format!(
            "`{}` is not implemented in build step {CURRENT_BUILD_STEP}; it arrives in build step {build_step} \
             (WEBSITE_SPEC.md section 12)",
            command.id
        ),
    }
}
