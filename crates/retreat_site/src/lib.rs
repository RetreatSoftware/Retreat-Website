//! The Retreat website service (WEBSITE_SPEC.md). Build step 1, the skeleton: config, design tokens,
//! PostgreSQL with migrations, a health check, one server-rendered home page, the command registry and
//! the deterministic script runner with PNG page snapshots.
//!
//! Where things are:
//! - `config`: platform and currency names (one value each, from `config/site.toml`).
//! - `design_tokens`: the token CSS and its pure checks (raw values, text contrast).
//! - `html` and `pages`: the page shell (header with the one logo slot) and page bodies.
//! - `commands`: the command registry (every user-visible behavior has a command id).
//! - `app`: the HTTP router (pages, `/health`, `/assets/*`, `POST /api/v1/commands`).
//! - `database`: connection and migrations; `throwaway_postgres`: a private cluster per test or script run.
//! - `script_runner` and `browser_snapshot`: `.cmds` scripts and headless-browser PNGs.

pub mod app;
pub mod browser_snapshot;
pub mod commands;
pub mod config;
pub mod database;
pub mod design_tokens;
pub mod html;
pub mod pages;
pub mod script_runner;
pub mod throwaway_postgres;
