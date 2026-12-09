//! Random secrets the service keeps in its own database (`platform_secret`), made on first use. Kept in
//! the database (not in config) so every process of the service and every restart use the same values
//! with nothing to configure; a database backup therefore holds them too.
//!
//! - `PLAY_TOKEN_SIGNING`: the HMAC key of play tokens (`play_tokens.rs`). Replacing it only invalidates
//!   tokens issued in the last 5 minutes.
//! - `PLAYER_ID_DERIVATION`: the HMAC key of per-game player ids (`player_ids.rs`). It must NEVER change:
//!   every game's player ids would change with it.

use sqlx::PgPool;

use crate::account_rules::database_error;
use crate::commands::CommandError;

pub const PLAY_TOKEN_SIGNING: &str = "play_token_signing";
pub const PLAYER_ID_DERIVATION: &str = "player_id_derivation";
/// Random bytes in a new secret.
pub const SECRET_BYTES: usize = 32;

/// The secret `name`, created (random) if it does not exist yet. Two processes creating it at once both
/// read the one value that won (`ON CONFLICT DO NOTHING`, then read).
pub async fn platform_secret(pool: &PgPool, name: &str) -> Result<Vec<u8>, CommandError> {
    let mut fresh = [0u8; SECRET_BYTES];
    getrandom::fill(&mut fresh)
        .map_err(|error| database_error(&format!("making the secret {name}"), error))?;
    sqlx::query(
        "INSERT INTO platform_secret (name, value) VALUES ($1, $2) ON CONFLICT (name) DO NOTHING",
    )
    .bind(name)
    .bind(fresh.as_slice())
    .execute(pool)
    .await
    .map_err(|error| database_error(&format!("creating the secret {name}"), error))?;
    sqlx::query_scalar("SELECT value FROM platform_secret WHERE name = $1")
        .bind(name)
        .fetch_one(pool)
        .await
        .map_err(|error| database_error(&format!("reading the secret {name}"), error))
}
