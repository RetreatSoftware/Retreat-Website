//! The Retreat website service (WEBSITE_SPEC.md). Build step 1, the skeleton: config, design tokens,
//! PostgreSQL with migrations, a health check, one server-rendered home page, the command registry and
//! the deterministic script runner with PNG page snapshots. Build step 2: accounts and sessions.
//!
//! Where things are:
//! - `config`: platform and currency names (one value each, from `config/site.toml`).
//! - `design_tokens`: the token CSS and its pure checks (raw values, text contrast).
//! - `html` and `pages`: the page shell (header with the one logo slot) and page bodies.
//! - `commands`: the command registry (every user-visible behavior has a command id).
//! - `app`: the HTTP router (pages, `/health`, `/assets/*`, `POST /api/v1/commands`).
//! - `database`: connection and migrations; `throwaway_postgres`: a private cluster per test or script run.
//! - `script_runner` and `browser_snapshot`: `.cmds` scripts and headless-browser PNGs.
//! - Accounts (step 2): `account_rules` (pure validation and error codes), `password_hashing` (Argon2id),
//!   `session_tokens` (tokens, cookies, session expiry), `csrf` (double-submit check and middleware),
//!   `rate_limit` (sign-up and sign-in limits), `accounts` (sign up, sign in, sign out against PostgreSQL).
//! - Games (step 3): pure `game_rules` (checks, refusal codes, games file), `catalog_rules` (search, sort,
//!   tags), `play_tokens` (signed 5-minute tokens), `player_ids` (per-game ids), `server_keys`,
//!   `game_builds` (static build files); against PostgreSQL `games` (registration, catalog, game page),
//!   `game_access` (server keys, issuing and verifying play tokens), `platform_secrets`; pages in
//!   `game_pages`; the owner's commands in `owner_commands`.
//! - Ledger and wallet (step 4): pure `ledger_rules` (test environment, faucet amount and window, sums,
//!   formatting, integrity check); against PostgreSQL `wallet` (faucet claim, wallet view, ledger check
//!   and its periodic job); the page in `wallet_pages`.
//! - Items and inventory (step 5): pure `item_rules` (shapes, schema-version rule, item states, consume
//!   rule, refusal codes); against PostgreSQL `items` (declare types, grant, consume, a player's items,
//!   the inventory, a game's tradable types); the page in `inventory_pages`.
//! - Marketplace (step 6): pure `market_rules` (listing state machine, prices, list/cancel/purchase rules,
//!   filter, trade keys and ledger reasons, refusal codes); against PostgreSQL `market` (list, cancel, buy
//!   in one transaction, open listings, trade history); the pages in `market_pages`.
//! - Rankings (step 7): pure `ranking_rules` (board shape, schema-version rule, bounds, best value per sort
//!   order, ISO weeks in UTC, top-N ordering and ties, refusal codes); against PostgreSQL `rankings`
//!   (declare boards, report scores, a game's top N); shown on the game page (`game_pages`).
//! - Connection-setup relay: `relay` (registry of connected game servers, messages) and `relay_http` (the
//!   server's WebSocket and the page's offer).

pub mod account_rules;
pub mod accounts;
pub mod app;
pub mod browser_snapshot;
pub mod catalog_rules;
pub mod commands;
pub mod config;
pub mod csrf;
pub mod database;
pub mod design_tokens;
pub mod game_access;
pub mod game_builds;
pub mod game_pages;
pub mod game_rules;
pub mod games;
pub mod html;
pub mod inventory_pages;
pub mod item_rules;
pub mod items;
pub mod ledger_rules;
pub mod market;
pub mod market_pages;
pub mod market_rules;
pub mod owner_commands;
pub mod pages;
pub mod password_hashing;
pub mod platform_secrets;
pub mod play_tokens;
pub mod player_ids;
pub mod ranking_rules;
pub mod rankings;
pub mod rate_limit;
pub mod relay;
pub mod relay_http;
pub mod script_runner;
pub mod server_keys;
pub mod session_tokens;
pub mod throwaway_postgres;
pub mod wallet;
pub mod wallet_pages;
