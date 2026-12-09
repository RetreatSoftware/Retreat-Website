//! Games against PostgreSQL (build step 3): loading a games file (the owner's registration, decision D6),
//! the seeded game list, the catalog entries and one game's page data. Pure rules: `game_rules`,
//! `catalog_rules`.

use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};

use crate::account_rules::{
    database_error, normalize_email, validate_display_name, validate_email,
};
use crate::catalog_rules::CatalogEntry;
use crate::commands::CommandError;
use crate::game_rules::{
    ERROR_OWNER_NOT_FOUND, GameStatus, GamesFile, game_not_found_error, parse_games_file,
    validate_slug,
};

/// THE seeded game list for development, tests and scripts (`site.owner.games_seed`).
pub const SEED_GAMES_TOML: &str = include_str!("../seeds/games.toml");

/// What loading a games file did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GamesLoaded {
    /// The slugs written (created or updated), in file order.
    pub slugs: Vec<String>,
}

/// Loads the compiled-in seed list: creates its seed owner account (no password: nobody can sign in as
/// it) if missing, then loads the games. Idempotent.
pub async fn seed_games(pool: &PgPool) -> Result<GamesLoaded, CommandError> {
    let file = parse_games_file(SEED_GAMES_TOML, "seeds/games.toml")?;
    if let Some(owner) = &file.seed_owner {
        let email = validate_email(&owner.email)?;
        let display_name = validate_display_name(&owner.display_name)?;
        sqlx::query(
            "INSERT INTO account (display_name, email) VALUES ($1, $2) ON CONFLICT (email) DO NOTHING",
        )
        .bind(display_name)
        .bind(email)
        .execute(pool)
        .await
        .map_err(|error| database_error("creating the seed owner", error))?;
    }
    load_games(pool, &file).await
}

/// Reads a games file from disk and loads it (`site.owner.games_load <file>`). The file may not carry a
/// `seed_owner`: real owners sign up first.
pub async fn load_games_file(pool: &PgPool, path: &str) -> Result<GamesLoaded, CommandError> {
    let text = std::fs::read_to_string(path).map_err(|error| CommandError {
        code: crate::game_rules::ERROR_GAMES_FILE,
        message: format!(
            "cannot read the games file {path}: {error}; give the path of a .toml games file"
        ),
    })?;
    let file = parse_games_file(&text, path)?;
    if file.seed_owner.is_some() {
        return Err(CommandError {
            code: crate::game_rules::ERROR_GAMES_FILE,
            message: format!(
                "{path} has a [seed_owner]; only the compiled-in seed list may create an owner. Remove it and \
                 sign up the owner account first"
            ),
        });
    }
    load_games(pool, &file).await
}

/// Creates or updates every game of `file` (matched by slug) with its tags and media, all in one
/// transaction: either the whole file is applied or nothing. Loading the same file again changes nothing.
pub async fn load_games(pool: &PgPool, file: &GamesFile) -> Result<GamesLoaded, CommandError> {
    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| database_error("starting the games load", error))?;
    let mut slugs = Vec::new();
    for game in &file.games {
        let owner_email = normalize_email(&game.owner_email);
        let owner: Option<i64> = sqlx::query_scalar("SELECT id FROM account WHERE email = $1")
            .bind(&owner_email)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|error| database_error("reading the owner account", error))?;
        let Some(owner) = owner else {
            return Err(CommandError {
                code: ERROR_OWNER_NOT_FOUND,
                message: format!(
                    "game `{}`: no account has the email {owner_email}; sign that account up first, then load the \
                     file again",
                    game.slug
                ),
            });
        };
        let game_id: i64 = sqlx::query_scalar(
            "INSERT INTO game (slug, title, description, build_url, status, owner_account) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (slug) DO UPDATE SET title = EXCLUDED.title, description = EXCLUDED.description, \
               build_url = EXCLUDED.build_url, status = EXCLUDED.status, owner_account = EXCLUDED.owner_account, \
               updated_at = now() \
             RETURNING id",
        )
        .bind(&game.slug)
        .bind(game.title.trim())
        .bind(game.description.trim())
        .bind(&game.build_url)
        .bind(&game.status)
        .bind(owner)
        .fetch_one(&mut *transaction)
        .await
        .map_err(|error| database_error(&format!("writing game {}", game.slug), error))?;
        sqlx::query("DELETE FROM game_tag WHERE game_id = $1")
            .bind(game_id)
            .execute(&mut *transaction)
            .await
            .map_err(|error| database_error("replacing the tags", error))?;
        for tag in &game.tags {
            sqlx::query("INSERT INTO game_tag (game_id, tag) VALUES ($1, $2)")
                .bind(game_id)
                .bind(tag)
                .execute(&mut *transaction)
                .await
                .map_err(|error| database_error("writing a tag", error))?;
        }
        sqlx::query("DELETE FROM game_media WHERE game_id = $1")
            .bind(game_id)
            .execute(&mut *transaction)
            .await
            .map_err(|error| database_error("replacing the media", error))?;
        for (display_order, media) in game.media.iter().enumerate() {
            sqlx::query(
                "INSERT INTO game_media (game_id, display_order, kind, url, alt_text) VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(game_id)
            .bind(display_order as i32)
            .bind(&media.kind)
            .bind(&media.url)
            .bind(media.alt.trim())
            .execute(&mut *transaction)
            .await
            .map_err(|error| database_error("writing a media entry", error))?;
        }
        slugs.push(game.slug.clone());
    }
    transaction
        .commit()
        .await
        .map_err(|error| database_error("finishing the games load", error))?;
    Ok(GamesLoaded { slugs })
}

/// Every published game as a catalog entry (unfiltered; `catalog_rules::apply_catalog_filter` filters).
pub async fn published_catalog_entries(pool: &PgPool) -> Result<Vec<CatalogEntry>, CommandError> {
    let rows = sqlx::query(
        "SELECT g.slug, g.title, g.description, extract(epoch FROM g.created_at)::bigint, \
                coalesce((SELECT array_agg(t.tag ORDER BY t.tag) FROM game_tag t WHERE t.game_id = g.id), '{}'), \
                (SELECT m.url FROM game_media m WHERE m.game_id = g.id AND m.kind = 'screenshot' \
                 ORDER BY m.display_order LIMIT 1), \
                (SELECT m.alt_text FROM game_media m WHERE m.game_id = g.id AND m.kind = 'screenshot' \
                 ORDER BY m.display_order LIMIT 1) \
         FROM game g WHERE g.status = $1",
    )
    .bind(GameStatus::Published.as_str())
    .fetch_all(pool)
    .await
    .map_err(|error| database_error("reading the catalog", error))?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let url: Option<String> = row.get(5);
            let alt: Option<String> = row.get(6);
            CatalogEntry {
                slug: row.get(0),
                title: row.get(1),
                description: row.get(2),
                created_unix: row.get(3),
                tags: row.get(4),
                thumbnail: url.zip(alt),
            }
        })
        .collect())
}

/// A media entry of a game page, in display order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameMedia {
    pub kind: String,
    pub url: String,
    pub alt_text: String,
}

/// What a game page shows (and Play needs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedGame {
    pub id: i64,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub build_url: String,
    pub tags: Vec<String>,
    pub media: Vec<GameMedia>,
}

/// The published game with this slug, or `game_not_found` (also for draft and hidden games, and for a
/// malformed slug, which never reaches the database).
pub async fn published_game(pool: &PgPool, slug: &str) -> Result<PublishedGame, CommandError> {
    if validate_slug(slug).is_err() {
        return Err(game_not_found_error(slug));
    }
    let row = sqlx::query(
        "SELECT g.id, g.title, g.description, g.build_url, \
                coalesce((SELECT array_agg(t.tag ORDER BY t.tag) FROM game_tag t WHERE t.game_id = g.id), '{}') \
         FROM game g WHERE g.slug = $1 AND g.status = $2",
    )
    .bind(slug)
    .bind(GameStatus::Published.as_str())
    .fetch_optional(pool)
    .await
    .map_err(|error| database_error("reading the game", error))?
    .ok_or_else(|| game_not_found_error(slug))?;
    let id: i64 = row.get(0);
    let media = sqlx::query(
        "SELECT kind, url, alt_text FROM game_media WHERE game_id = $1 ORDER BY display_order",
    )
    .bind(id)
    .fetch_all(pool)
    .await
    .map_err(|error| database_error("reading the game media", error))?
    .into_iter()
    .map(|row| GameMedia {
        kind: row.get(0),
        url: row.get(1),
        alt_text: row.get(2),
    })
    .collect();
    Ok(PublishedGame {
        id,
        slug: slug.to_string(),
        title: row.get(1),
        description: row.get(2),
        build_url: row.get(3),
        tags: row.get(4),
        media,
    })
}

/// The id of the game with this slug in any status (the owner's key commands work on drafts too).
pub async fn game_id_of_slug(pool: &PgPool, slug: &str) -> Result<i64, CommandError> {
    validate_slug(slug)?;
    sqlx::query_scalar("SELECT id FROM game WHERE slug = $1")
        .bind(slug)
        .fetch_optional(pool)
        .await
        .map_err(|error| database_error("reading the game", error))?
        .ok_or_else(|| CommandError {
            code: crate::game_rules::ERROR_GAME_NOT_FOUND,
            message: format!(
                "no game has the slug `{slug}`; register it with `site.owner.games_load <file>` first"
            ),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_seed_list_is_valid_and_covers_every_status() {
        let file = parse_games_file(SEED_GAMES_TOML, "seeds/games.toml").expect("seed list parses");
        assert!(file.seed_owner.is_some(), "the seed list creates its owner");
        for status in GameStatus::ALL {
            assert!(
                file.games.iter().any(|game| game.status == status.as_str()),
                "the seed list has a {} game, so scripts can check it",
                status.as_str()
            );
        }
    }
}
