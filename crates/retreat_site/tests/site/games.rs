//! Build step 3 against a real PostgreSQL (one throwaway cluster per test): the seeded catalog, game
//! pages, Play with a play token, the verify-token API and every refusal (reused, expired, wrong game,
//! forged token; missing, unknown and revoked key), single use under two verifies at once, the owner's
//! commands, and the static build files.

use std::collections::BTreeMap;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::BodyExt;
use retreat_site::account_rules::ERROR_NOT_SIGNED_IN;
use retreat_site::app::{AppState, router};
use retreat_site::config::SiteConfig;
use retreat_site::database::{connect, run_migrations};
use retreat_site::game_rules::{
    ERROR_GAME_NOT_FOUND, ERROR_INVALID_CATALOG_FILTER, ERROR_OWNER_NOT_FOUND,
    ERROR_SERVER_KEY_MISSING, ERROR_SERVER_KEY_REVOKED, ERROR_SERVER_KEY_UNKNOWN,
    ERROR_TOKEN_EXPIRED, ERROR_TOKEN_INVALID, ERROR_TOKEN_USED, ERROR_TOKEN_WRONG_GAME,
};
use retreat_site::owner_commands::execute_owner_command;
use retreat_site::session_tokens::{CSRF_COOKIE, CSRF_HEADER};
use retreat_site::throwaway_postgres::ThrowawayPostgres;
use sqlx::PgPool;

use crate::support::state_without_database;
use tower::ServiceExt;

struct Site {
    _postgres: ThrowawayPostgres,
    pool: PgPool,
    state: AppState,
    router: Router,
}

/// A site with the seed game list loaded.
async fn start_seeded_site() -> Site {
    let postgres = tokio::task::spawn_blocking(ThrowawayPostgres::start)
        .await
        .unwrap()
        .expect("throwaway PostgreSQL");
    let pool = connect(&postgres.database_url()).await.expect("connect");
    run_migrations(&pool).await.expect("migrations");
    let state = AppState::new(SiteConfig::compiled().unwrap(), pool.clone());
    execute_owner_command(&state, "site.owner.games_seed")
        .await
        .expect("seed games");
    Site {
        _postgres: postgres,
        pool,
        router: router(state.clone()),
        state,
    }
}

async fn owner(site: &Site, line: &str) -> serde_json::Value {
    let outcome = execute_owner_command(&site.state, line)
        .await
        .unwrap_or_else(|error| panic!("{line}: {error:?}"));
    serde_json::to_value(outcome).unwrap()
}

async fn new_server_key(site: &Site, slug: &str) -> String {
    let answer = owner(site, &format!("site.owner.server_key_create {slug}")).await;
    answer["created"]["server_key"]
        .as_str()
        .unwrap()
        .to_string()
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Answer {
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("not JSON: {}", self.body))
    }
}

/// One browser: keeps cookies, sends its CSRF token with commands.
#[derive(Default, Clone)]
struct Browser {
    cookies: BTreeMap<String, String>,
}

impl Browser {
    async fn send(
        &mut self,
        router: &Router,
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
        body: String,
    ) -> Answer {
        let mut request = Request::builder().method(method).uri(path);
        if !self.cookies.is_empty() {
            let cookie: Vec<String> = self
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            request = request.header("cookie", cookie.join("; "));
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = router
            .clone()
            .oneshot(request.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        for set_cookie in response.headers().get_all("set-cookie") {
            let text = set_cookie.to_str().unwrap();
            let (name, rest) = text.split_once('=').unwrap();
            let value = rest.split(';').next().unwrap();
            if value.is_empty() || text.contains("Max-Age=0") {
                self.cookies.remove(name);
            } else {
                self.cookies.insert(name.to_string(), value.to_string());
            }
        }
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        Answer {
            status,
            headers,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        }
    }

    async fn get(&mut self, router: &Router, path: &str) -> Answer {
        self.send(router, Method::GET, path, &[], String::new())
            .await
    }

    async fn command(&mut self, router: &Router, line: &str) -> Answer {
        if !self.cookies.contains_key(CSRF_COOKIE) {
            self.get(router, "/api/v1/session").await;
        }
        let csrf = self.cookies[CSRF_COOKIE].clone();
        let body = serde_json::json!({ "line": line }).to_string();
        self.send(
            router,
            Method::POST,
            "/api/v1/commands",
            &[("content-type", "application/json"), (CSRF_HEADER, &csrf)],
            body,
        )
        .await
    }

    /// Signs up a fresh account (signed in afterwards).
    async fn sign_up(&mut self, router: &Router, email: &str) {
        let answer = self
            .command(
                router,
                &format!("site.account.signup {email} Player long-password-1"),
            )
            .await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    }

    /// Presses Play through the command and returns the play token.
    async fn play(&mut self, router: &Router, slug: &str) -> String {
        let answer = self
            .command(router, &format!("site.game.play {slug}"))
            .await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        answer.json()["play_token"].as_str().unwrap().to_string()
    }
}

/// `POST /api/v1/game/verify-token` as a game server.
async fn verify(router: &Router, key: Option<&str>, body: serde_json::Value) -> Answer {
    let bearer = key.map(|key| format!("Bearer {key}"));
    let mut headers = vec![("content-type", "application/json")];
    if let Some(bearer) = &bearer {
        headers.push(("authorization", bearer.as_str()));
    }
    Browser::default()
        .send(
            router,
            Method::POST,
            "/api/v1/game/verify-token",
            &headers,
            body.to_string(),
        )
        .await
}

fn deny_code(answer: &Answer) -> String {
    let json = answer.json();
    assert_eq!(json["result"], "deny", "{}", answer.body);
    json["error"]["code"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn catalog_lists_only_published_games_and_filters_sorts_and_tags() {
    let site = start_seeded_site().await;
    let mut browser = Browser::default();
    let page = browser.get(&site.router, "/games").await;
    assert_eq!(page.status, StatusCode::OK);
    for published in ["arena", "dungeon-crawler", "block-garden"] {
        assert!(
            page.body
                .contains(&format!("data-game-slug=\"{published}\"")),
            "{published}"
        );
    }
    for unlisted in ["forge-demo", "old-prototype"] {
        assert!(!page.body.contains(unlisted), "{unlisted} is not published");
    }
    assert!(page.body.contains("data-catalog-count=\"3\""));
    assert!(page.body.contains("data-command=\"site.catalog.filter\""));

    let tagged = browser.get(&site.router, "/games?tag=puzzle").await;
    assert!(tagged.body.contains("data-catalog-count=\"1\""));
    assert!(tagged.body.contains("data-game-slug=\"block-garden\""));
    assert!(tagged.body.contains("aria-current=\"page\">puzzle<"));

    let searched = browser.get(&site.router, "/games?q=MINES").await;
    assert!(searched.body.contains("data-catalog-count=\"1\""));
    assert!(searched.body.contains("data-game-slug=\"dungeon-crawler\""));

    let by_title = browser.get(&site.router, "/games?sort=title").await;
    let order: Vec<usize> = ["arena", "block-garden", "dungeon-crawler"]
        .iter()
        .map(|slug| {
            by_title
                .body
                .find(&format!("data-game-slug=\"{slug}\""))
                .unwrap()
        })
        .collect();
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "A-Z order");

    let none = browser
        .get(&site.router, "/games?q=nothing-like-this")
        .await;
    assert!(none.body.contains("data-catalog-empty"));

    let bad = browser.get(&site.router, "/games?sort=price").await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert!(bad.body.contains(ERROR_INVALID_CATALOG_FILTER));

    // The command gives the same page path as the form.
    let command = browser
        .command(
            &site.router,
            "site.catalog.filter q=dungeon+crawler&tag=rpg",
        )
        .await;
    assert_eq!(command.json()["path"], "/games?q=dungeon+crawler&tag=rpg");
    let refused = browser
        .command(&site.router, "site.catalog.filter sort=price")
        .await;
    assert_eq!(
        refused.json()["error"]["code"],
        ERROR_INVALID_CATALOG_FILTER
    );
}

#[tokio::test]
async fn game_page_shows_published_games_only_with_media_and_play() {
    let site = start_seeded_site().await;
    let mut browser = Browser::default();
    let page = browser.get(&site.router, "/games/arena").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("data-game-slug=\"arena\">Arena<"));
    let first = page.body.find("arena-1.svg").unwrap();
    let second = page.body.find("arena-2.svg").unwrap();
    assert!(first < second, "media in display order");
    assert!(
        page.body.contains("Sign in to play"),
        "signed out: a sign-in link, not the Play form"
    );
    assert!(
        !page.body.contains("Ranking") && !page.body.contains("Listing"),
        "later steps are not shown"
    );

    for hidden in ["forge-demo", "old-prototype", "no-such-game", "Bad_Slug"] {
        let answer = browser.get(&site.router, &format!("/games/{hidden}")).await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{hidden}");
        let command = browser
            .command(&site.router, &format!("site.game.open {hidden}"))
            .await;
        assert_eq!(
            command.json()["error"]["code"],
            ERROR_GAME_NOT_FOUND,
            "{hidden}"
        );
    }
    let opened = browser.command(&site.router, "site.game.open arena").await;
    assert_eq!(opened.json()["path"], "/games/arena");

    browser.sign_up(&site.router, "gamer@example.com").await;
    let signed_in = browser.get(&site.router, "/games/arena").await;
    assert!(signed_in.body.contains("action=\"/games/arena/play\""));
    assert!(signed_in.body.contains("data-command=\"site.game.play\""));
}

#[tokio::test]
async fn play_needs_sign_in_and_a_published_game() {
    let site = start_seeded_site().await;
    let mut browser = Browser::default();
    let answer = browser.command(&site.router, "site.game.play arena").await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    assert_eq!(answer.json()["error"]["code"], ERROR_NOT_SIGNED_IN);
    browser.sign_up(&site.router, "p@example.com").await;
    let draft = browser
        .command(&site.router, "site.game.play forge-demo")
        .await;
    assert_eq!(draft.json()["error"]["code"], ERROR_GAME_NOT_FOUND);
}

#[tokio::test]
async fn play_form_issues_a_token_in_the_fragment_with_no_store_and_no_referrer() {
    let site = start_seeded_site().await;
    let mut browser = Browser::default();
    browser.sign_up(&site.router, "p@example.com").await;
    let csrf = browser.cookies[CSRF_COOKIE].clone();
    let missing_csrf = browser
        .send(
            &site.router,
            Method::POST,
            "/games/arena/play",
            &[("content-type", "application/x-www-form-urlencoded")],
            String::new(),
        )
        .await;
    assert_eq!(missing_csrf.status, StatusCode::FORBIDDEN);
    let page = browser
        .send(
            &site.router,
            Method::POST,
            "/games/arena/play",
            &[("content-type", "application/x-www-form-urlencoded")],
            format!("csrf_token={csrf}"),
        )
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.headers["cache-control"], "no-store");
    assert_eq!(page.headers["referrer-policy"], "no-referrer");
    assert!(
        page.body
            .contains("src=\"/builds/arena/index.html#play_token=rpt1."),
        "{}",
        page.body
    );
    assert!(page.body.contains("Playing Arena"));

    // The token on the page verifies for the arena.
    let start = page.body.find("#play_token=").unwrap() + "#play_token=".len();
    let token: String = page.body[start..]
        .chars()
        .take_while(|c| *c != '"')
        .collect();
    let key = new_server_key(&site, "arena").await;
    let allowed = verify(
        &site.router,
        Some(&key),
        serde_json::json!({ "token": token }),
    )
    .await;
    assert_eq!(allowed.status, StatusCode::OK, "{}", allowed.body);
}

#[tokio::test]
async fn verify_allows_once_with_a_stable_per_game_player_id() {
    let site = start_seeded_site().await;
    let arena_key = new_server_key(&site, "arena").await;
    let crawler_key = new_server_key(&site, "dungeon-crawler").await;
    let mut browser = Browser::default();
    browser.sign_up(&site.router, "p@example.com").await;

    let token = browser.play(&site.router, "arena").await;
    assert!(
        token.len() < 512,
        "fits the engine's MAX_IDENTITY_TOKEN_BYTES"
    );
    let allowed = verify(
        &site.router,
        Some(&arena_key),
        serde_json::json!({ "token": token }),
    )
    .await;
    assert_eq!(allowed.status, StatusCode::OK, "{}", allowed.body);
    let first_id = allowed.json()["player_id"].as_str().unwrap().to_string();
    assert!(first_id.starts_with("p_"));
    assert_eq!(allowed.headers["cache-control"], "no-store");

    // Reused token: denied.
    let again = verify(
        &site.router,
        Some(&arena_key),
        serde_json::json!({ "token": token }),
    )
    .await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    assert_eq!(deny_code(&again), ERROR_TOKEN_USED);

    // A second Play gives the same player id in the same game.
    let second = browser.play(&site.router, "arena").await;
    let allowed = verify(
        &site.router,
        Some(&arena_key),
        serde_json::json!({ "token": second }),
    )
    .await;
    assert_eq!(
        allowed.json()["player_id"],
        first_id.as_str(),
        "stable per game"
    );

    // Another game sees another id for the same account.
    let crawler_token = browser.play(&site.router, "dungeon-crawler").await;
    let crawler = verify(
        &site.router,
        Some(&crawler_key),
        serde_json::json!({ "token": crawler_token }),
    )
    .await;
    let crawler_id = crawler.json()["player_id"].as_str().unwrap().to_string();
    assert_ne!(crawler_id, first_id, "games cannot correlate accounts");

    // Another account gets another id in the arena.
    let mut other = Browser::default();
    other.sign_up(&site.router, "q@example.com").await;
    let other_token = other.play(&site.router, "arena").await;
    let other_allowed = verify(
        &site.router,
        Some(&arena_key),
        serde_json::json!({ "token": other_token }),
    )
    .await;
    assert_ne!(other_allowed.json()["player_id"], first_id.as_str());
}

#[tokio::test]
async fn verify_denies_wrong_game_expired_and_forged_tokens_without_spending_them() {
    let site = start_seeded_site().await;
    let arena_key = new_server_key(&site, "arena").await;
    let crawler_key = new_server_key(&site, "dungeon-crawler").await;
    let mut browser = Browser::default();
    browser.sign_up(&site.router, "p@example.com").await;
    let token = browser.play(&site.router, "arena").await;

    let wrong_game = verify(
        &site.router,
        Some(&crawler_key),
        serde_json::json!({ "token": token }),
    )
    .await;
    assert_eq!(wrong_game.status, StatusCode::FORBIDDEN);
    assert_eq!(deny_code(&wrong_game), ERROR_TOKEN_WRONG_GAME);
    // Not spent by the wrong game's attempt: the right game still gets it.
    let allowed = verify(
        &site.router,
        Some(&arena_key),
        serde_json::json!({ "token": token }),
    )
    .await;
    assert_eq!(allowed.status, StatusCode::OK);

    // Forged: a valid shape, a changed expiry (signature breaks).
    let fresh = browser.play(&site.router, "arena").await;
    let parts: Vec<&str> = fresh.split('.').collect();
    let forged = format!(
        "{}.{}.{}.{}.{}",
        parts[0],
        parts[1],
        parts[2].parse::<i64>().unwrap() + 3600,
        parts[3],
        parts[4]
    );
    for bad in [forged.as_str(), "", "rpt1.garbage"] {
        let denied = verify(
            &site.router,
            Some(&arena_key),
            serde_json::json!({ "token": bad }),
        )
        .await;
        assert_eq!(denied.status, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(deny_code(&denied), ERROR_TOKEN_INVALID, "{bad}");
    }
    let not_json = Browser::default()
        .send(
            &site.router,
            Method::POST,
            "/api/v1/game/verify-token",
            &[("authorization", &format!("Bearer {arena_key}"))],
            "token=x".to_string(),
        )
        .await;
    assert_eq!(deny_code(&not_json), ERROR_TOKEN_INVALID);

    // Expired (the database clock decides): the token row expires, the signed expiry has not passed.
    sqlx::query("UPDATE play_token SET expires_at = now() - interval '1 second'")
        .execute(&site.pool)
        .await
        .unwrap();
    let expired = verify(
        &site.router,
        Some(&arena_key),
        serde_json::json!({ "token": fresh }),
    )
    .await;
    assert_eq!(expired.status, StatusCode::GONE);
    assert_eq!(deny_code(&expired), ERROR_TOKEN_EXPIRED);
}

#[tokio::test]
async fn verify_refuses_missing_unknown_and_revoked_keys() {
    let site = start_seeded_site().await;
    let mut browser = Browser::default();
    browser.sign_up(&site.router, "p@example.com").await;
    let token = browser.play(&site.router, "arena").await;
    let body = serde_json::json!({ "token": token });

    let missing = verify(&site.router, None, body.clone()).await;
    assert_eq!(missing.status, StatusCode::UNAUTHORIZED);
    assert_eq!(deny_code(&missing), ERROR_SERVER_KEY_MISSING);
    let unknown_key = format!("rsk_{}", "0".repeat(64));
    for unknown in [unknown_key.as_str(), "rsk_short", "nonsense"] {
        let answer = verify(&site.router, Some(unknown), body.clone()).await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{unknown}");
        assert_eq!(deny_code(&answer), ERROR_SERVER_KEY_UNKNOWN, "{unknown}");
    }

    let first_key = new_server_key(&site, "arena").await;
    // A new key revokes the previous one.
    let second_key = new_server_key(&site, "arena").await;
    let old = verify(&site.router, Some(&first_key), body.clone()).await;
    assert_eq!(deny_code(&old), ERROR_SERVER_KEY_REVOKED);
    let revoked = owner(&site, "site.owner.server_key_revoke arena").await;
    assert_eq!(revoked["revoked"]["revoked"], 1);
    let after = verify(&site.router, Some(&second_key), body.clone()).await;
    assert_eq!(after.status, StatusCode::UNAUTHORIZED);
    assert_eq!(deny_code(&after), ERROR_SERVER_KEY_REVOKED);
    // Revoking again is idempotent.
    assert_eq!(
        owner(&site, "site.owner.server_key_revoke arena").await["revoked"]["revoked"],
        0
    );

    // The token was never spent by refused calls: a new key still verifies it.
    let third_key = new_server_key(&site, "arena").await;
    let allowed = verify(&site.router, Some(&third_key), body).await;
    assert_eq!(allowed.status, StatusCode::OK, "{}", allowed.body);

    // Only hashes are stored.
    let stored: Vec<Vec<u8>> = sqlx::query_scalar("SELECT key_sha256 FROM game_server_key")
        .fetch_all(&site.pool)
        .await
        .unwrap();
    assert!(stored.iter().all(|hash| {
        hash.len() == 32
            && !third_key
                .as_bytes()
                .windows(32)
                .any(|w| w == hash.as_slice())
    }));
}

#[tokio::test]
async fn two_verifies_at_once_allow_exactly_one() {
    let site = start_seeded_site().await;
    let key = new_server_key(&site, "arena").await;
    let mut browser = Browser::default();
    browser.sign_up(&site.router, "p@example.com").await;
    for round in 0..5 {
        let token = browser.play(&site.router, "arena").await;
        let body = serde_json::json!({ "token": token });
        let (first, second) = tokio::join!(
            verify(&site.router, Some(&key), body.clone()),
            verify(&site.router, Some(&key), body.clone())
        );
        let allowed = [&first, &second]
            .iter()
            .filter(|answer| answer.status == StatusCode::OK)
            .count();
        assert_eq!(
            allowed, 1,
            "round {round}: {} / {}",
            first.body, second.body
        );
        let denied = if first.status == StatusCode::OK {
            &second
        } else {
            &first
        };
        assert_eq!(deny_code(denied), ERROR_TOKEN_USED, "round {round}");
    }
}

#[tokio::test]
async fn a_retry_with_the_same_idempotency_key_gets_the_same_allow() {
    let site = start_seeded_site().await;
    let key = new_server_key(&site, "arena").await;
    let mut browser = Browser::default();
    browser.sign_up(&site.router, "p@example.com").await;
    let token = browser.play(&site.router, "arena").await;
    let first = verify(
        &site.router,
        Some(&key),
        serde_json::json!({ "token": token, "idempotency_key": "join-1" }),
    )
    .await;
    let retry = verify(
        &site.router,
        Some(&key),
        serde_json::json!({ "token": token, "idempotency_key": "join-1" }),
    )
    .await;
    assert_eq!(retry.status, StatusCode::OK, "{}", retry.body);
    assert_eq!(first.json()["player_id"], retry.json()["player_id"]);
    let other = verify(
        &site.router,
        Some(&key),
        serde_json::json!({ "token": token, "idempotency_key": "join-2" }),
    )
    .await;
    assert_eq!(deny_code(&other), ERROR_TOKEN_USED);
    let none = verify(
        &site.router,
        Some(&key),
        serde_json::json!({ "token": token }),
    )
    .await;
    assert_eq!(deny_code(&none), ERROR_TOKEN_USED);
}

#[tokio::test]
async fn the_verify_command_uses_the_same_rules() {
    let site = start_seeded_site().await;
    let key = new_server_key(&site, "arena").await;
    let mut browser = Browser::default();
    browser.sign_up(&site.router, "p@example.com").await;
    let token = browser.play(&site.router, "arena").await;
    let allowed = browser
        .command(
            &site.router,
            &format!("site.game.verify_token {key} {token}"),
        )
        .await;
    assert_eq!(allowed.status, StatusCode::OK, "{}", allowed.body);
    assert_eq!(allowed.json()["kind"], "player_verified");
    let again = browser
        .command(
            &site.router,
            &format!("site.game.verify_token {key} {token}"),
        )
        .await;
    assert_eq!(again.json()["error"]["code"], ERROR_TOKEN_USED);
}

#[tokio::test]
async fn owner_games_load_registers_and_updates_games_from_a_file() {
    let site = start_seeded_site().await;
    let folder = std::env::temp_dir().join(format!("retreat-games-load-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("games.toml");
    let write = |status: &str, owner: &str| {
        std::fs::write(
            &file,
            format!(
                "[[game]]\nslug = \"new-game\"\ntitle = \"New Game\"\ndescription = \"Fresh.\"\n\
                 build_url = \"/builds/stub/index.html\"\nstatus = \"{status}\"\nowner_email = \"{owner}\"\ntags = [\"fresh\"]\n"
            ),
        )
        .unwrap();
    };
    let path = file.display().to_string();
    write("published", "nobody@example.com");
    let refused = execute_owner_command(&site.state, &format!("site.owner.games_load {path}"))
        .await
        .unwrap_err();
    assert_eq!(refused.code, ERROR_OWNER_NOT_FOUND);

    write("published", "games-owner@example.com");
    let loaded = owner(&site, &format!("site.owner.games_load {path}")).await;
    assert_eq!(loaded["loaded"]["slugs"], serde_json::json!(["new-game"]));
    let mut browser = Browser::default();
    assert_eq!(
        browser.get(&site.router, "/games/new-game").await.status,
        StatusCode::OK
    );

    // Loading again with another status updates the same game (no second row).
    write("hidden", "games-owner@example.com");
    owner(&site, &format!("site.owner.games_load {path}")).await;
    assert_eq!(
        browser.get(&site.router, "/games/new-game").await.status,
        StatusCode::NOT_FOUND
    );
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM game WHERE slug = 'new-game'")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    assert_eq!(rows, 1);
    // Seeding twice changes nothing either.
    owner(&site, "site.owner.games_seed").await;
    let games: i64 = sqlx::query_scalar("SELECT count(*) FROM game")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    assert_eq!(games, 6);
    std::fs::remove_dir_all(&folder).unwrap();
}

#[tokio::test]
async fn build_files_are_served_and_paths_cannot_escape() {
    let site = start_seeded_site().await;
    let mut browser = Browser::default();
    let stub = browser.get(&site.router, "/builds/stub/index.html").await;
    assert_eq!(stub.status, StatusCode::OK);
    assert_eq!(stub.headers["content-type"], "text/html; charset=utf-8");
    assert_eq!(stub.headers["referrer-policy"], "no-referrer");
    assert!(stub.body.contains("play_token"));
    let svg = browser
        .get(&site.router, "/builds/stub/media/arena-1.svg")
        .await;
    assert_eq!(svg.headers["content-type"], "image/svg+xml");
    for bad in [
        "/builds/stub/../../Cargo.toml",
        "/builds/stub/%2e%2e/x.html",
        "/builds/stub/missing.html",
        "/builds/stub/",
    ] {
        assert_eq!(
            browser.get(&site.router, bad).await.status,
            StatusCode::NOT_FOUND,
            "{bad}"
        );
    }
}

#[tokio::test]
async fn a_compressed_build_copy_is_sent_to_a_browser_that_accepts_it() {
    let builds = std::env::temp_dir().join(format!("retreat-site-builds-{}", std::process::id()));
    std::fs::create_dir_all(builds.join("game")).unwrap();
    std::fs::write(builds.join("game/game.wasm"), "plain").unwrap();
    std::fs::write(builds.join("game/game.wasm.br"), "brotli").unwrap();
    std::fs::write(builds.join("game/game.wasm.gz"), "gzip").unwrap();
    std::fs::write(builds.join("game/orphan.js.br"), "brotli").unwrap();
    let mut state = state_without_database();
    state.builds_dir = builds.clone();
    let site = router(state);
    let get = |path: &str, accept: &str| {
        let request = Request::get(path)
            .header("accept-encoding", accept)
            .body(Body::empty())
            .unwrap();
        site.clone().oneshot(request)
    };
    for (accept, encoding, body) in [
        ("gzip, deflate, br", Some("br"), "brotli"),
        ("gzip, deflate", Some("gzip"), "gzip"),
        ("identity", None, "plain"),
    ] {
        let response = get("/builds/game/game.wasm", accept).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{accept}");
        assert_eq!(response.headers()["content-type"], "application/wasm");
        assert_eq!(response.headers()["vary"], "Accept-Encoding");
        assert_eq!(
            response
                .headers()
                .get("content-encoding")
                .map(|value| value.to_str().unwrap()),
            encoding,
            "{accept}"
        );
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(bytes.as_ref(), body.as_bytes());
    }
    for missing in ["/builds/game/orphan.js", "/builds/game/game.wasm.br"] {
        let response = get(missing, "br").await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{missing}");
    }
    std::fs::remove_dir_all(&builds).unwrap();
}
