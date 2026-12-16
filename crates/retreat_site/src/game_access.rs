//! Who may play and who is playing (WEBSITE_SPEC.md sections 5.1, 5.2, 9), against PostgreSQL: game server
//! keys (create, revoke, authenticate), issuing play tokens, and verifying them for a game server.
//! Pure rules: `server_keys`, `play_tokens`, `player_ids`.
//!
//! Verify order: server key (missing, unknown, revoked), then the token's signature, game and expiry
//! (pure, with the database clock), then the single-use spend: one `UPDATE ... WHERE used_at IS NULL`, so
//! of two verifies at once exactly one succeeds. A refused token is never spent.

use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};

use crate::account_rules::{database_error, too_many_attempts_error};
use crate::commands::CommandError;
use crate::game_rules::{
    ERROR_SERVER_KEY_MISSING, ERROR_SERVER_KEY_REVOKED, ERROR_SERVER_KEY_UNKNOWN,
    ERROR_TOKEN_EXPIRED, ERROR_TOKEN_INVALID, ERROR_TOKEN_USED, ERROR_TOKEN_WRONG_GAME,
};
use crate::games::game_id_of_slug;
use crate::platform_secrets::{PLAY_TOKEN_SIGNING, PLAYER_ID_DERIVATION, platform_secret};
use crate::play_tokens::{
    NONCE_BYTES, PLAY_TOKEN_LIFETIME_SECS, PlayTokenRefusal, check_play_token, sign_play_token,
};
use crate::player_ids::derive_player_id;
use crate::rate_limit::{GameRateLimits, lock};
use crate::server_keys::{is_well_formed_server_key, new_server_key, server_key_sha256};
use crate::session_tokens::token_sha256;

/// Longest idempotency key accepted on a verify.
pub const IDEMPOTENCY_KEY_MAX_CHARS: usize = 128;

/// A server key just created. `server_key` is shown this once; only its hash is stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedServerKey {
    pub slug: String,
    pub server_key: String,
    /// How many older keys of the game this revoked (0 or 1).
    pub revoked_previous: u64,
}

/// Creates a new server key for the game `slug` and revokes its active one, in one transaction.
pub async fn create_server_key(
    pool: &PgPool,
    slug: &str,
) -> Result<CreatedServerKey, CommandError> {
    let game_id = game_id_of_slug(pool, slug).await?;
    let key = new_server_key().map_err(|error| database_error("making a server key", error))?;
    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| database_error("starting the key creation", error))?;
    let revoked = sqlx::query(
        "UPDATE game_server_key SET revoked_at = now() WHERE game_id = $1 AND revoked_at IS NULL",
    )
    .bind(game_id)
    .execute(&mut *transaction)
    .await
    .map_err(|error| database_error("revoking the previous key", error))?
    .rows_affected();
    sqlx::query("INSERT INTO game_server_key (game_id, key_sha256) VALUES ($1, $2)")
        .bind(game_id)
        .bind(server_key_sha256(&key))
        .execute(&mut *transaction)
        .await
        .map_err(|error| database_error("storing the server key", error))?;
    transaction
        .commit()
        .await
        .map_err(|error| database_error("finishing the key creation", error))?;
    Ok(CreatedServerKey {
        slug: slug.to_string(),
        server_key: key,
        revoked_previous: revoked,
    })
}

/// What revoking did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokedServerKeys {
    pub slug: String,
    /// 0 when the game had no active key (revoking is idempotent).
    pub revoked: u64,
}

/// Revokes the active server key of the game `slug`. Its game server is refused from then on.
pub async fn revoke_server_keys(
    pool: &PgPool,
    slug: &str,
) -> Result<RevokedServerKeys, CommandError> {
    let game_id = game_id_of_slug(pool, slug).await?;
    let revoked = sqlx::query(
        "UPDATE game_server_key SET revoked_at = now() WHERE game_id = $1 AND revoked_at IS NULL",
    )
    .bind(game_id)
    .execute(pool)
    .await
    .map_err(|error| database_error("revoking the server key", error))?
    .rows_affected();
    Ok(RevokedServerKeys {
        slug: slug.to_string(),
        revoked,
    })
}

/// The game a server key belongs to, or the refusal (missing, unknown, revoked).
pub async fn authenticate_server_key(
    pool: &PgPool,
    key: Option<&str>,
) -> Result<i64, CommandError> {
    let Some(key) = key.filter(|key| !key.is_empty()) else {
        return Err(CommandError {
            code: ERROR_SERVER_KEY_MISSING,
            message: "no server key; send the game's key as `Authorization: Bearer rsk_...` (the owner creates it \
                      with `site.owner.server_key_create <slug>`)"
                .to_string(),
        });
    };
    let unknown = || {
        CommandError {
        code: ERROR_SERVER_KEY_UNKNOWN,
        message: "the server key is not a key of any game; check the game server's configuration, or ask the \
                  owner for a new key (`site.owner.server_key_create <slug>`)"
            .to_string(),
    }
    };
    if !is_well_formed_server_key(key) {
        return Err(unknown());
    }
    let row = sqlx::query(
        "SELECT game_id, revoked_at IS NOT NULL FROM game_server_key WHERE key_sha256 = $1",
    )
    .bind(server_key_sha256(key))
    .fetch_optional(pool)
    .await
    .map_err(|error| database_error("reading the server key", error))?
    .ok_or_else(unknown)?;
    let revoked: bool = row.get(1);
    if revoked {
        return Err(CommandError {
            code: ERROR_SERVER_KEY_REVOKED,
            message: "the server key was revoked; ask the owner for the game's new key \
                      (`site.owner.server_key_create <slug>`)"
                .to_string(),
        });
    }
    Ok(row.get(0))
}

/// A play token just issued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedPlayToken {
    pub token: String,
    pub expires_unix: i64,
}

/// Issues a play token for `account_id` to play `game_id` (5 minutes, single use). Also deletes tokens
/// that expired more than a day ago, so the table stays small.
pub async fn issue_play_token(
    pool: &PgPool,
    account_id: i64,
    game_id: i64,
) -> Result<IssuedPlayToken, CommandError> {
    let key = platform_secret(pool, PLAY_TOKEN_SIGNING).await?;
    let mut nonce = [0u8; NONCE_BYTES];
    getrandom::fill(&mut nonce).map_err(|error| database_error("making a play token", error))?;
    let now: i64 = sqlx::query_scalar("SELECT extract(epoch FROM now())::bigint")
        .fetch_one(pool)
        .await
        .map_err(|error| database_error("reading the clock", error))?;
    let expires_unix = now + PLAY_TOKEN_LIFETIME_SECS;
    let token = sign_play_token(&key, game_id, expires_unix, &nonce);
    sqlx::query("DELETE FROM play_token WHERE expires_at < now() - interval '1 day'")
        .execute(pool)
        .await
        .map_err(|error| database_error("removing old play tokens", error))?;
    sqlx::query(
        "INSERT INTO play_token (token_sha256, account_id, game_id, expires_at) \
         VALUES ($1, $2, $3, to_timestamp($4))",
    )
    .bind(token_sha256(&token))
    .bind(account_id)
    .bind(game_id)
    .bind(expires_unix as f64)
    .execute(pool)
    .await
    .map_err(|error| database_error("storing the play token", error))?;
    Ok(IssuedPlayToken {
        token,
        expires_unix,
    })
}

/// The answer to a game server: the player is allowed in as `player_id` (stable per game).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedPlayer {
    pub player_id: String,
}

fn token_error(code: &'static str, message: &str) -> CommandError {
    CommandError {
        code,
        message: message.to_string(),
    }
}

fn refusal_error(refusal: PlayTokenRefusal) -> CommandError {
    match refusal {
        PlayTokenRefusal::Invalid => token_error(
            ERROR_TOKEN_INVALID,
            "the play token is not one this platform issued (malformed or wrong signature); deny the player and \
             let them press Play again",
        ),
        PlayTokenRefusal::WrongGame => token_error(
            ERROR_TOKEN_WRONG_GAME,
            "the play token was issued for another game; the player must press Play on this game's page",
        ),
        PlayTokenRefusal::Expired => expired_error(),
    }
}

fn expired_error() -> CommandError {
    token_error(
        ERROR_TOKEN_EXPIRED,
        "the play token expired (tokens live 5 minutes); the player must press Play again",
    )
}

fn used_error() -> CommandError {
    token_error(
        ERROR_TOKEN_USED,
        "the play token was already used (tokens are single-use); the player must press Play again. To retry a \
         verify safely, send the same idempotency_key",
    )
}

/// Verifies `token` for the game of `server_key` and spends it. `idempotency_key`: a verify retried with
/// the same key after a lost answer gets the same allow instead of `token_used`.
pub async fn verify_play_token(
    pool: &PgPool,
    limits: &GameRateLimits,
    server_key: Option<&str>,
    token: &str,
    idempotency_key: Option<&str>,
) -> Result<VerifiedPlayer, CommandError> {
    // The key is checked first: a limit keyed by what an unknown caller sends would grow without bound.
    let game_id = authenticate_server_key(pool, server_key).await?;
    lock(&limits.verify_per_key)
        .check_and_record(&game_id.to_string(), limits.now_secs())
        .map_err(|retry| too_many_attempts_error("token verify", retry))?;
    if idempotency_key
        .is_some_and(|key| key.is_empty() || key.chars().count() > IDEMPOTENCY_KEY_MAX_CHARS)
    {
        return Err(token_error(
            crate::game_rules::ERROR_TOKEN_INVALID,
            "the idempotency_key must have 1-128 characters; leave it out or send one that identifies this verify",
        ));
    }
    let signing_key = platform_secret(pool, PLAY_TOKEN_SIGNING).await?;
    let now: i64 = sqlx::query_scalar("SELECT extract(epoch FROM now())::bigint")
        .fetch_one(pool)
        .await
        .map_err(|error| database_error("reading the clock", error))?;
    check_play_token(&signing_key, token, game_id, now).map_err(refusal_error)?;
    let hash = token_sha256(token);
    let spent: Option<i64> = sqlx::query_scalar(
        "UPDATE play_token SET used_at = now(), used_idempotency_key = $3 \
         WHERE token_sha256 = $1 AND game_id = $2 AND used_at IS NULL AND expires_at > now() \
         RETURNING account_id",
    )
    .bind(&hash)
    .bind(game_id)
    .bind(idempotency_key)
    .fetch_optional(pool)
    .await
    .map_err(|error| database_error("spending the play token", error))?;
    let account_id = match spent {
        Some(account_id) => account_id,
        None => explain_unspendable(pool, &hash, game_id, idempotency_key).await?,
    };
    let derivation = platform_secret(pool, PLAYER_ID_DERIVATION).await?;
    let player_id = derive_player_id(&derivation, game_id, account_id);
    remember_game_player(pool, game_id, &player_id, account_id).await?;
    Ok(VerifiedPlayer { player_id })
}

/// Records which account a per-game player id belongs to (`game_player`), the first time the platform hands
/// the id to the game. The id cannot be reversed (an HMAC), so this map is how the item API finds the
/// account of a player the game names; a game can only address players that played it.
async fn remember_game_player(
    pool: &PgPool,
    game_id: i64,
    player_id: &str,
    account_id: i64,
) -> Result<(), CommandError> {
    sqlx::query(
        "INSERT INTO game_player (game_id, player_id, account_id) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
    )
    .bind(game_id)
    .bind(player_id)
    .bind(account_id)
    .execute(pool)
    .await
    .map_err(|error| database_error("recording the player id", error))?;
    Ok(())
}

/// The account of the per-game `player_id` of `game_id`, or `player_unknown` (the game never verified a
/// play token of this player, or the id is another game's).
pub async fn account_of_player(
    pool: &PgPool,
    game_id: i64,
    player_id: &str,
) -> Result<i64, CommandError> {
    sqlx::query_scalar("SELECT account_id FROM game_player WHERE game_id = $1 AND player_id = $2")
        .bind(game_id)
        .bind(player_id)
        .fetch_optional(pool)
        .await
        .map_err(|error| database_error("reading the player id", error))?
        .ok_or_else(|| crate::item_rules::player_unknown_error(player_id))
}

/// Why a signed token could not be spent; or its account when this is a retry of the verify that spent it
/// (same idempotency key).
async fn explain_unspendable(
    pool: &PgPool,
    hash: &[u8],
    game_id: i64,
    idempotency_key: Option<&str>,
) -> Result<i64, CommandError> {
    let row = sqlx::query(
        "SELECT account_id, used_at IS NOT NULL, used_idempotency_key, expires_at <= now() \
         FROM play_token WHERE token_sha256 = $1 AND game_id = $2",
    )
    .bind(hash)
    .bind(game_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| database_error("reading the play token", error))?;
    let Some(row) = row else {
        // Signed by this platform but never stored (e.g. issued by a database that was reset).
        return Err(refusal_error(PlayTokenRefusal::Invalid));
    };
    let used: bool = row.get(1);
    let used_with: Option<String> = row.get(2);
    let expired: bool = row.get(3);
    if used {
        return match (idempotency_key, used_with.as_deref()) {
            (Some(retry), Some(original)) if retry == original => Ok(row.get(0)),
            _ => Err(used_error()),
        };
    }
    if expired {
        return Err(expired_error());
    }
    // Neither used nor expired, yet not spendable: only a concurrent spend in between explains it.
    Err(used_error())
}
