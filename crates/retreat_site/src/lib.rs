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

pub mod account_rules;
pub mod accounts;
pub mod app;
pub mod browser_snapshot;
pub mod commands;
pub mod config;
pub mod csrf;
pub mod database;
pub mod design_tokens;
pub mod html;
pub mod pages;
pub mod password_hashing;
pub mod rate_limit;
pub mod script_runner;
pub mod session_tokens;
pub mod throwaway_postgres;
