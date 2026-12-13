//! The one integration-test binary of `retreat_site` (root CLAUDE.md build-size rules: never a `.rs`
//! directly under `tests/`). Each file is one area; tests that need PostgreSQL start a throwaway cluster.

mod accounts;
mod commands;
mod config;
mod database;
mod design_tokens;
mod games;
mod items;
mod market;
mod pages;
mod rankings;
mod relay;
mod script_runner;
mod support;
mod wallet;
