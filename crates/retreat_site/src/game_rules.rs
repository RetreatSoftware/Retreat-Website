//! Pure rules for games (build step 3): slug, tag, status, build URL and media checks, and every refusal
//! code of games, play tokens and server keys. `app::status_of_error` maps the codes to HTTP statuses.

use crate::commands::CommandError;

pub const ERROR_GAME_NOT_FOUND: &str = "game_not_found";
pub const ERROR_INVALID_SLUG: &str = "invalid_slug";
pub const ERROR_INVALID_GAME: &str = "invalid_game";
pub const ERROR_OWNER_NOT_FOUND: &str = "owner_not_found";
pub const ERROR_INVALID_CATALOG_FILTER: &str = "invalid_catalog_filter";
pub const ERROR_OPERATOR_ONLY: &str = "operator_only";
pub const ERROR_GAMES_FILE: &str = "games_file_invalid";
pub const ERROR_TOKEN_INVALID: &str = "token_invalid";
pub const ERROR_TOKEN_EXPIRED: &str = "token_expired";
pub const ERROR_TOKEN_USED: &str = "token_used";
pub const ERROR_TOKEN_WRONG_GAME: &str = "token_wrong_game";
pub const ERROR_SERVER_KEY_MISSING: &str = "server_key_missing";
pub const ERROR_SERVER_KEY_UNKNOWN: &str = "server_key_unknown";
pub const ERROR_SERVER_KEY_REVOKED: &str = "server_key_revoked";

pub const SLUG_MAX_CHARS: usize = 40;
pub const TAG_MAX_CHARS: usize = 24;
pub const TITLE_MAX_CHARS: usize = 80;
pub const DESCRIPTION_MAX_CHARS: usize = 4000;
/// Where the website serves static game builds (decision D7; `game_builds.rs`).
pub const BUILDS_PATH_PREFIX: &str = "/builds/";

/// A game's visibility. Only `Published` games are in the catalog, have a game page and can be played;
/// `Draft` (not released yet) and `Hidden` (taken down) answer `game_not_found` to players.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameStatus {
    Draft,
    Published,
    Hidden,
}

impl GameStatus {
    pub const ALL: [GameStatus; 3] = [GameStatus::Draft, GameStatus::Published, GameStatus::Hidden];

    /// The stored text (`game.status`).
    pub fn as_str(self) -> &'static str {
        match self {
            GameStatus::Draft => "draft",
            GameStatus::Published => "published",
            GameStatus::Hidden => "hidden",
        }
    }

    pub fn parse(text: &str) -> Option<GameStatus> {
        GameStatus::ALL
            .into_iter()
            .find(|status| status.as_str() == text)
    }
}

/// The kind of a game media entry (`game_media.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Screenshot,
    Video,
}

impl MediaKind {
    pub const ALL: [MediaKind; 2] = [MediaKind::Screenshot, MediaKind::Video];

    pub fn as_str(self) -> &'static str {
        match self {
            MediaKind::Screenshot => "screenshot",
            MediaKind::Video => "video",
        }
    }

    pub fn parse(text: &str) -> Option<MediaKind> {
        MediaKind::ALL
            .into_iter()
            .find(|kind| kind.as_str() == text)
    }
}

/// True for lowercase ASCII letters and digits in words joined by single hyphens (`dungeon-crawler`).
fn is_hyphenated_word_list(text: &str, max_chars: usize) -> bool {
    !text.is_empty()
        && text.len() <= max_chars
        && text.split('-').all(|word| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

/// Checks a game slug (the id in URLs and commands).
pub fn validate_slug(slug: &str) -> Result<(), CommandError> {
    if is_hyphenated_word_list(slug, SLUG_MAX_CHARS) {
        Ok(())
    } else {
        Err(CommandError {
            code: ERROR_INVALID_SLUG,
            message: format!(
                "`{slug}` is not a game slug; a slug is 1-{SLUG_MAX_CHARS} lowercase letters and digits in words \
                 joined by single hyphens, e.g. `dungeon-crawler`"
            ),
        })
    }
}

/// Checks a tag (same shape as a slug, at most `TAG_MAX_CHARS`).
pub fn is_valid_tag(tag: &str) -> bool {
    is_hyphenated_word_list(tag, TAG_MAX_CHARS)
}

/// Checks a build URL: a path under `/builds/` without `..`, or an `https://` URL; never a `#` (the play
/// token is attached as the fragment), never whitespace, quotes or angle brackets.
pub fn is_valid_build_url(url: &str) -> bool {
    let safe_characters = !url
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '#' | '"' | '\'' | '<' | '>' | '\\'));
    let local = url.starts_with(BUILDS_PATH_PREFIX)
        && url.len() > BUILDS_PATH_PREFIX.len()
        && !url.split('/').any(|part| part == "..");
    let remote = url.starts_with("https://") && url.len() > "https://".len();
    safe_characters && (local || remote)
}

/// Checks a media URL: same rules as a build URL (a local `/builds/` file or an https URL).
pub fn is_valid_media_url(url: &str) -> bool {
    is_valid_build_url(url)
}

/// The refusal for a slug that has no playable (published) game.
pub fn game_not_found_error(slug: &str) -> CommandError {
    CommandError {
        code: ERROR_GAME_NOT_FOUND,
        message: format!(
            "no published game has the slug `{slug}`; open the catalog (`site.catalog.open`) to see the games"
        ),
    }
}

/// The refusal for a game definition (games file) that breaks a rule; `what` says which and how to fix it.
pub fn invalid_game_error(slug: &str, what: &str) -> CommandError {
    CommandError {
        code: ERROR_INVALID_GAME,
        message: format!("game `{slug}`: {what}"),
    }
}

/// Checks every field of a game definition. Pure; the games file loader calls it before writing.
pub fn validate_game_definition(definition: &GameDefinition) -> Result<(), CommandError> {
    validate_slug(&definition.slug)?;
    let slug = &definition.slug;
    let title_chars = definition.title.trim().chars().count();
    if title_chars == 0 || title_chars > TITLE_MAX_CHARS {
        return Err(invalid_game_error(
            slug,
            &format!("the title must have 1-{TITLE_MAX_CHARS} characters"),
        ));
    }
    if definition.description.chars().count() > DESCRIPTION_MAX_CHARS {
        return Err(invalid_game_error(
            slug,
            &format!("the description must have at most {DESCRIPTION_MAX_CHARS} characters"),
        ));
    }
    if GameStatus::parse(&definition.status).is_none() {
        return Err(invalid_game_error(
            slug,
            &format!(
                "status `{}` is unknown; use draft, published or hidden",
                definition.status
            ),
        ));
    }
    if !is_valid_build_url(&definition.build_url) {
        return Err(invalid_game_error(
            slug,
            &format!(
                "build_url `{}` must be a path under {BUILDS_PATH_PREFIX} or an https:// URL, without #, quotes \
                 or spaces",
                definition.build_url
            ),
        ));
    }
    for tag in &definition.tags {
        if !is_valid_tag(tag) {
            return Err(invalid_game_error(
                slug,
                &format!(
                    "tag `{tag}` must be 1-{TAG_MAX_CHARS} lowercase letters and digits joined by hyphens"
                ),
            ));
        }
    }
    let mut unique_tags = definition.tags.clone();
    unique_tags.sort();
    unique_tags.dedup();
    if unique_tags.len() != definition.tags.len() {
        return Err(invalid_game_error(slug, "a tag is listed twice"));
    }
    for media in &definition.media {
        if MediaKind::parse(&media.kind).is_none() {
            return Err(invalid_game_error(
                slug,
                &format!(
                    "media kind `{}` is unknown; use screenshot or video",
                    media.kind
                ),
            ));
        }
        if !is_valid_media_url(&media.url) {
            return Err(invalid_game_error(
                slug,
                &format!(
                    "media url `{}` must be a path under {BUILDS_PATH_PREFIX} or an https:// URL",
                    media.url
                ),
            ));
        }
        if media.alt.trim().is_empty() {
            return Err(invalid_game_error(
                slug,
                &format!("media `{}` needs an `alt` text (what it shows)", media.url),
            ));
        }
    }
    Ok(())
}

/// One game as the owner writes it in a games file (`site.owner.games_load`, `seeds/games.toml`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameDefinition {
    pub slug: String,
    pub title: String,
    pub description: String,
    pub build_url: String,
    pub status: String,
    /// The email of the owning account; the account must exist.
    pub owner_email: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// In display order: the first entry is `display_order` 0 (and the catalog thumbnail if a screenshot).
    #[serde(default)]
    pub media: Vec<MediaDefinition>,
}

/// One media entry of a game definition.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaDefinition {
    pub kind: String,
    pub url: String,
    pub alt: String,
}

/// A games file: the games, and for the seed file only, the owner account the seed command creates.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GamesFile {
    #[serde(default)]
    pub seed_owner: Option<SeedOwner>,
    #[serde(default, rename = "game")]
    pub games: Vec<GameDefinition>,
}

/// The account that owns the seeded games. It has no password, so nobody can sign in as it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedOwner {
    pub email: String,
    pub display_name: String,
}

/// Parses and checks a games file. `source` names the file in errors.
pub fn parse_games_file(text: &str, source: &str) -> Result<GamesFile, CommandError> {
    let file: GamesFile = toml::from_str(text).map_err(|error| CommandError {
        code: ERROR_GAMES_FILE,
        message: format!(
            "{source} is not a valid games file: {error}; see crates/retreat_site/seeds/games.toml for the format"
        ),
    })?;
    if file.games.is_empty() {
        return Err(CommandError {
            code: ERROR_GAMES_FILE,
            message: format!("{source} lists no [[game]]; add at least one"),
        });
    }
    let mut slugs: Vec<&str> = file.games.iter().map(|game| game.slug.as_str()).collect();
    slugs.sort();
    if let Some(pair) = slugs.windows(2).find(|pair| pair[0] == pair[1]) {
        return Err(CommandError {
            code: ERROR_GAMES_FILE,
            message: format!(
                "{source} lists the slug `{}` twice; slugs are unique",
                pair[0]
            ),
        });
    }
    for game in &file.games {
        validate_game_definition(game)?;
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_lowercase_hyphenated_words() {
        for good in ["arena", "dungeon-crawler", "a1-b2"] {
            assert!(validate_slug(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "Arena",
            "a--b",
            "-a",
            "a-",
            "a_b",
            "a b",
            &"a".repeat(41),
        ] {
            assert_eq!(
                validate_slug(bad).unwrap_err().code,
                ERROR_INVALID_SLUG,
                "{bad}"
            );
        }
    }

    #[test]
    fn build_urls_are_local_builds_or_https_without_fragment() {
        assert!(is_valid_build_url("/builds/stub/index.html"));
        assert!(is_valid_build_url(
            "https://cdn.example.com/arena/index.html"
        ));
        for bad in [
            "/builds/",
            "/builds/../secret",
            "/other/index.html",
            "http://example.com/x",
            "/builds/a#b",
            "/builds/a b",
            "/builds/\"x",
            "javascript:alert(1)",
        ] {
            assert!(!is_valid_build_url(bad), "{bad}");
        }
    }

    #[test]
    fn statuses_and_media_kinds_round_trip() {
        for status in GameStatus::ALL {
            assert_eq!(GameStatus::parse(status.as_str()), Some(status));
        }
        assert_eq!(GameStatus::parse("live"), None);
        for kind in MediaKind::ALL {
            assert_eq!(MediaKind::parse(kind.as_str()), Some(kind));
        }
    }

    fn definition() -> GameDefinition {
        GameDefinition {
            slug: "arena".into(),
            title: "Arena".into(),
            description: "Fight.".into(),
            build_url: "/builds/stub/index.html".into(),
            status: "published".into(),
            owner_email: "owner@example.com".into(),
            tags: vec!["shooter".into()],
            media: vec![MediaDefinition {
                kind: "screenshot".into(),
                url: "/builds/stub/media/a.svg".into(),
                alt: "A".into(),
            }],
        }
    }

    #[test]
    fn game_definitions_are_checked_field_by_field() {
        assert!(validate_game_definition(&definition()).is_ok());
        let mut bad_status = definition();
        bad_status.status = "live".into();
        assert!(
            validate_game_definition(&bad_status)
                .unwrap_err()
                .message
                .contains("status")
        );
        let mut bad_tag = definition();
        bad_tag.tags = vec!["Shooter".into()];
        assert!(
            validate_game_definition(&bad_tag)
                .unwrap_err()
                .message
                .contains("tag")
        );
        let mut duplicate_tag = definition();
        duplicate_tag.tags = vec!["a".into(), "a".into()];
        assert!(validate_game_definition(&duplicate_tag).is_err());
        let mut no_alt = definition();
        no_alt.media[0].alt = " ".into();
        assert!(
            validate_game_definition(&no_alt)
                .unwrap_err()
                .message
                .contains("alt")
        );
        let mut empty_title = definition();
        empty_title.title = "  ".into();
        assert_eq!(
            validate_game_definition(&empty_title).unwrap_err().code,
            ERROR_INVALID_GAME
        );
    }

    #[test]
    fn games_file_refuses_duplicates_and_empty_lists() {
        let one = "[[game]]\nslug = \"a\"\ntitle = \"A\"\ndescription = \"\"\nbuild_url = \"/builds/x/i.html\"\n\
                   status = \"draft\"\nowner_email = \"o@example.com\"\n";
        assert_eq!(parse_games_file(one, "f").unwrap().games.len(), 1);
        let twice = format!("{one}{one}");
        assert!(
            parse_games_file(&twice, "f")
                .unwrap_err()
                .message
                .contains("twice")
        );
        assert_eq!(
            parse_games_file("", "f").unwrap_err().code,
            ERROR_GAMES_FILE
        );
        assert_eq!(
            parse_games_file("[[game]]\nslug = 1", "f")
                .unwrap_err()
                .code,
            ERROR_GAMES_FILE
        );
    }
}
