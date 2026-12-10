//! Build step 5 against a real PostgreSQL (one throwaway cluster per test): item type declarations (schema
//! version rule), grants (declared type, per-game rate limit, idempotent also under two grants at once),
//! consumes (this game, this player, not listed, not consumed; idempotent), a player's items, the inventory
//! page and the game page's tradable types, and the negative cases: undeclared type, another game's type,
//! item or player, wrong player, revoked or missing key, a reused idempotency key, and that no item call
//! touches a balance or moves an item between accounts.

use std::collections::BTreeMap;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use retreat_site::account_rules::ERROR_NOT_SIGNED_IN;
use retreat_site::app::{AppState, router};
use retreat_site::config::SiteConfig;
use retreat_site::database::{connect, run_migrations};
use retreat_site::game_rules::{ERROR_SERVER_KEY_MISSING, ERROR_SERVER_KEY_REVOKED};
use retreat_site::item_rules::{
    ERROR_IDEMPOTENCY_KEY_REUSED, ERROR_INVALID_ITEM_REQUEST, ERROR_ITEM_CONSUMED,
    ERROR_ITEM_LISTED, ERROR_ITEM_NOT_FOUND, ERROR_ITEM_NOT_OWNED, ERROR_ITEM_TYPE_NOT_DECLARED,
    ERROR_PLAYER_UNKNOWN, ERROR_SCHEMA_VERSION_NOT_INCREASED,
};
use retreat_site::owner_commands::execute_owner_command;
use retreat_site::rate_limit::{GameRateLimits, RateLimit, VERIFY_PER_KEY};
use retreat_site::session_tokens::{CSRF_COOKIE, CSRF_HEADER};
use retreat_site::throwaway_postgres::ThrowawayPostgres;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

/// Shared with `rankings.rs` (one binary, one set of helpers).
pub(crate) struct Site {
    _postgres: ThrowawayPostgres,
    pub(crate) pool: PgPool,
    pub(crate) state: AppState,
    pub(crate) router: Router,
}

/// A site with the seed game list loaded; `game_limits` replaces the game rate limits when given.
pub(crate) async fn start_site(game_limits: Option<GameRateLimits>) -> Site {
    let postgres = tokio::task::spawn_blocking(ThrowawayPostgres::start)
        .await
        .unwrap()
        .expect("throwaway PostgreSQL");
    let pool = connect(&postgres.database_url()).await.expect("connect");
    run_migrations(&pool).await.expect("migrations");
    let mut state = AppState::new(SiteConfig::compiled().unwrap(), pool.clone());
    if let Some(limits) = game_limits {
        state.game_limits = std::sync::Arc::new(limits);
    }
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

pub(crate) async fn new_server_key(site: &Site, slug: &str) -> String {
    let outcome =
        execute_owner_command(&site.state, &format!("site.owner.server_key_create {slug}"))
            .await
            .unwrap();
    serde_json::to_value(outcome).unwrap()["created"]["server_key"]
        .as_str()
        .unwrap()
        .to_string()
}

pub(crate) struct Answer {
    pub(crate) status: StatusCode,
    pub(crate) body: String,
}

impl Answer {
    pub(crate) fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("not JSON: {}", self.body))
    }

    pub(crate) fn error_code(&self) -> String {
        self.json()["error"]["code"]
            .as_str()
            .unwrap_or_else(|| panic!("no error: {}", self.body))
            .to_string()
    }
}

async fn send(
    router: &Router,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: String,
    cookies: &mut BTreeMap<String, String>,
) -> Answer {
    let mut request = Request::builder().method(method).uri(path);
    if !cookies.is_empty() {
        let cookie: Vec<String> = cookies.iter().map(|(k, v)| format!("{k}={v}")).collect();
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
            cookies.remove(name);
        } else {
            cookies.insert(name.to_string(), value.to_string());
        }
    }
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    Answer {
        status,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

/// A game server call with `key` as `Authorization: Bearer`.
pub(crate) async fn game_call(
    router: &Router,
    method: Method,
    path: &str,
    key: Option<&str>,
    body: Value,
) -> Answer {
    let bearer = key.map(|key| format!("Bearer {key}"));
    let mut headers = vec![("content-type", "application/json")];
    if let Some(bearer) = &bearer {
        headers.push(("authorization", bearer.as_str()));
    }
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    send(router, method, path, &headers, body, &mut BTreeMap::new()).await
}

async fn declare(router: &Router, key: &str, body: Value) -> Answer {
    game_call(
        router,
        Method::POST,
        "/api/v1/game/item-types",
        Some(key),
        body,
    )
    .await
}

async fn grant(router: &Router, key: Option<&str>, body: Value) -> Answer {
    game_call(router, Method::POST, "/api/v1/game/items/grant", key, body).await
}

async fn consume(router: &Router, key: &str, body: Value) -> Answer {
    game_call(
        router,
        Method::POST,
        "/api/v1/game/items/consume",
        Some(key),
        body,
    )
    .await
}

async fn player_items(router: &Router, key: &str, player: &str) -> Answer {
    game_call(
        router,
        Method::GET,
        &format!("/api/v1/game/items?player={player}"),
        Some(key),
        Value::Null,
    )
    .await
}

/// One browser with its own cookies.
#[derive(Default)]
pub(crate) struct Browser {
    cookies: BTreeMap<String, String>,
}

impl Browser {
    pub(crate) async fn get(&mut self, router: &Router, path: &str) -> Answer {
        send(
            router,
            Method::GET,
            path,
            &[],
            String::new(),
            &mut self.cookies,
        )
        .await
    }

    pub(crate) async fn command(&mut self, router: &Router, line: &str) -> Answer {
        if !self.cookies.contains_key(CSRF_COOKIE) {
            self.get(router, "/api/v1/session").await;
        }
        let csrf = self.cookies[CSRF_COOKIE].clone();
        let body = json!({ "line": line }).to_string();
        send(
            router,
            Method::POST,
            "/api/v1/commands",
            &[("content-type", "application/json"), (CSRF_HEADER, &csrf)],
            body,
            &mut self.cookies,
        )
        .await
    }

    /// Signs up, presses Play on `slug`, and has the game server verify the token: the player id the game
    /// knows this account by.
    pub(crate) async fn sign_up_and_play(
        &mut self,
        site: &Site,
        email: &str,
        slug: &str,
        key: &str,
    ) -> String {
        let signed_up = self
            .command(
                &site.router,
                &format!("site.account.signup {email} Player long-password-1"),
            )
            .await;
        assert_eq!(signed_up.status, StatusCode::OK, "{}", signed_up.body);
        self.play(site, slug, key).await
    }

    pub(crate) async fn play(&mut self, site: &Site, slug: &str, key: &str) -> String {
        let played = self
            .command(&site.router, &format!("site.game.play {slug}"))
            .await;
        let token = played.json()["play_token"].as_str().unwrap().to_string();
        let verified = game_call(
            &site.router,
            Method::POST,
            "/api/v1/game/verify-token",
            Some(key),
            json!({ "token": token }),
        )
        .await;
        assert_eq!(verified.status, StatusCode::OK, "{}", verified.body);
        verified.json()["player_id"].as_str().unwrap().to_string()
    }
}

fn arena_types(version: i64) -> Value {
    json!({
        "schema_version": version,
        "types": [
            {"type_key": "iron_sword", "name": "Iron Sword", "tradable": true},
            {"type_key": "quest_key", "name": "Quest Key", "tradable": false}
        ]
    })
}

pub(crate) async fn count(pool: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

#[tokio::test]
async fn a_game_declares_types_grants_lists_and_consumes_and_the_inventory_shows_it() {
    let site = start_site(None).await;
    let key = new_server_key(&site, "arena").await;
    let mut browser = Browser::default();
    let player = browser
        .sign_up_and_play(&site, "ada@example.com", "arena", &key)
        .await;

    let empty = browser.get(&site.router, "/inventory").await;
    assert_eq!(empty.status, StatusCode::OK);
    assert!(
        empty.body.contains("data-inventory-empty"),
        "{}",
        empty.body
    );
    assert!(
        empty
            .body
            .contains("data-command=\"site.inventory.open\">Inventory<")
    );

    let declared = declare(&site.router, &key, arena_types(1)).await;
    assert_eq!(declared.status, StatusCode::OK, "{}", declared.body);
    assert_eq!(declared.json()["inserted"], 2);

    let sword = grant(
        &site.router,
        Some(&key),
        json!({"player_id": player, "type_key": "iron_sword", "idempotency_key": "drop-1",
               "attributes": {"damage": 12, "color": "grey"}}),
    )
    .await;
    assert_eq!(sword.status, StatusCode::OK, "{}", sword.body);
    let sword = sword.json();
    assert_eq!(sword["replayed"], false);
    assert_eq!(sword["item"]["state"], "owned");
    assert_eq!(sword["item"]["available"], true);
    assert_eq!(sword["item"]["attributes"]["damage"], 12);
    // A non-tradable type is grantable: tradable governs only listing (step 6).
    let quest_key = grant(
        &site.router,
        Some(&key),
        json!({"player_id": player, "type_key": "quest_key", "idempotency_key": "drop-2"}),
    )
    .await;
    assert_eq!(quest_key.status, StatusCode::OK, "{}", quest_key.body);
    let quest_key_id = quest_key.json()["item"]["item_id"].as_i64().unwrap();

    let listed = player_items(&site.router, &key, &player).await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    assert_eq!(listed.json()["items"].as_array().unwrap().len(), 2);

    let inventory = browser.get(&site.router, "/inventory").await;
    assert!(inventory.body.contains("data-inventory-game=\"arena\""));
    assert!(inventory.body.contains("Iron Sword"));
    assert!(inventory.body.contains("Quest Key"));
    assert!(inventory.body.contains("data-item-tradable=\"false\""));
    assert!(inventory.body.contains("damage"));
    assert_eq!(
        inventory.body.matches("data-item-action=\"list\"").count(),
        1,
        "only the tradable sword can be listed, not the quest key"
    );

    let game_page = browser.get(&site.router, "/games/arena").await;
    assert!(game_page.body.contains("Tradable items"));
    assert!(game_page.body.contains("data-item-type=\"iron_sword\""));
    assert!(
        !game_page.body.contains("Quest Key"),
        "only tradable types are shown"
    );
    let other_page = browser.get(&site.router, "/games/block-garden").await;
    assert!(
        !other_page.body.contains("Tradable items"),
        "no empty section"
    );

    let consumed = consume(
        &site.router,
        &key,
        json!({"player_id": player, "item_id": quest_key_id, "idempotency_key": "use-1"}),
    )
    .await;
    assert_eq!(consumed.status, StatusCode::OK, "{}", consumed.body);
    assert_eq!(consumed.json()["replayed"], false);
    let after = player_items(&site.router, &key, &player).await.json();
    assert_eq!(after["items"].as_array().unwrap().len(), 1);
    let inventory = browser.get(&site.router, "/inventory").await;
    assert!(
        !inventory.body.contains("Quest Key"),
        "consumed items are not shown"
    );
    assert_eq!(
        count(&site.pool, "SELECT count(*) FROM item_event").await,
        3,
        "two grants and a consume, each recorded once"
    );
}

#[tokio::test]
async fn declarations_need_a_higher_schema_version_to_change_a_type() {
    let site = start_site(None).await;
    let key = new_server_key(&site, "arena").await;
    assert_eq!(
        declare(&site.router, &key, arena_types(2)).await.status,
        StatusCode::OK
    );
    let retried = declare(&site.router, &key, arena_types(2)).await;
    assert_eq!(retried.status, StatusCode::OK, "a retry is idempotent");
    assert_eq!(retried.json()["unchanged"], 2);

    let renamed_same_version = declare(
        &site.router,
        &key,
        json!({"schema_version": 2, "types": [{"type_key": "iron_sword", "name": "Steel Sword", "tradable": true}]}),
    )
    .await;
    assert_eq!(renamed_same_version.status, StatusCode::CONFLICT);
    assert_eq!(
        renamed_same_version.error_code(),
        ERROR_SCHEMA_VERSION_NOT_INCREASED
    );
    let older = declare(&site.router, &key, arena_types(1)).await;
    assert_eq!(older.error_code(), ERROR_SCHEMA_VERSION_NOT_INCREASED);

    // All or nothing: a refused type keeps the new type of the same call out too.
    let mixed = declare(
        &site.router,
        &key,
        json!({"schema_version": 2, "types": [
            {"type_key": "gem", "name": "Gem", "tradable": true},
            {"type_key": "iron_sword", "name": "Steel Sword", "tradable": true}]}),
    )
    .await;
    assert_eq!(mixed.status, StatusCode::CONFLICT);
    assert_eq!(
        count(
            &site.pool,
            "SELECT count(*) FROM item_type WHERE type_key = 'gem'"
        )
        .await,
        0
    );

    let updated = declare(
        &site.router,
        &key,
        json!({"schema_version": 3, "types": [{"type_key": "quest_key", "name": "Quest Key", "tradable": true}]}),
    )
    .await;
    assert_eq!(updated.json()["updated"], 1);
    let page = Browser::default().get(&site.router, "/games/arena").await;
    assert!(page.body.contains("data-item-type=\"quest_key\""));

    for bad in [
        json!({"schema_version": 0, "types": [{"type_key": "a", "name": "A", "tradable": true}]}),
        json!({"schema_version": 4, "types": []}),
        json!({"schema_version": 4, "types": [{"type_key": "Bad Key", "name": "A", "tradable": true}]}),
        json!({"schema_version": 4}),
    ] {
        let refused = declare(&site.router, &key, bad.clone()).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(refused.error_code(), ERROR_INVALID_ITEM_REQUEST, "{bad}");
    }
}

#[tokio::test]
async fn grants_are_refused_for_undeclared_types_unknown_players_and_bad_keys() {
    let site = start_site(None).await;
    let arena_key = new_server_key(&site, "arena").await;
    let crawler_key = new_server_key(&site, "dungeon-crawler").await;
    let mut browser = Browser::default();
    let arena_player = browser
        .sign_up_and_play(&site, "ada@example.com", "arena", &arena_key)
        .await;
    let crawler_player = browser.play(&site, "dungeon-crawler", &crawler_key).await;
    assert_ne!(arena_player, crawler_player, "player ids are per game");
    declare(&site.router, &arena_key, arena_types(1)).await;

    let undeclared = grant(
        &site.router,
        Some(&arena_key),
        json!({"player_id": arena_player, "type_key": "dragon_egg", "idempotency_key": "g1"}),
    )
    .await;
    assert_eq!(undeclared.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(undeclared.error_code(), ERROR_ITEM_TYPE_NOT_DECLARED);
    // Another game's type: the crawler never declared iron_sword.
    let foreign_type = grant(
        &site.router,
        Some(&crawler_key),
        json!({"player_id": crawler_player, "type_key": "iron_sword", "idempotency_key": "g1"}),
    )
    .await;
    assert_eq!(foreign_type.error_code(), ERROR_ITEM_TYPE_NOT_DECLARED);
    // Another game's player id is unknown to this game.
    let foreign_player = grant(
        &site.router,
        Some(&arena_key),
        json!({"player_id": crawler_player, "type_key": "iron_sword", "idempotency_key": "g2"}),
    )
    .await;
    assert_eq!(foreign_player.status, StatusCode::NOT_FOUND);
    assert_eq!(foreign_player.error_code(), ERROR_PLAYER_UNKNOWN);
    let never_played = grant(
        &site.router,
        Some(&arena_key),
        json!({"player_id": format!("p_{}", "0".repeat(32)), "type_key": "iron_sword", "idempotency_key": "g3"}),
    )
    .await;
    assert_eq!(never_played.error_code(), ERROR_PLAYER_UNKNOWN);
    // The account id is never a player id.
    let account_id = grant(
        &site.router,
        Some(&arena_key),
        json!({"player_id": "1", "type_key": "iron_sword", "idempotency_key": "g4"}),
    )
    .await;
    assert_eq!(account_id.error_code(), ERROR_INVALID_ITEM_REQUEST);
    let bad_attributes = grant(
        &site.router,
        Some(&arena_key),
        json!({"player_id": arena_player, "type_key": "iron_sword", "idempotency_key": "g5", "attributes": [1]}),
    )
    .await;
    assert_eq!(bad_attributes.error_code(), ERROR_INVALID_ITEM_REQUEST);
    let no_key = grant(
        &site.router,
        None,
        json!({"player_id": arena_player, "type_key": "iron_sword", "idempotency_key": "g6"}),
    )
    .await;
    assert_eq!(no_key.status, StatusCode::UNAUTHORIZED);
    assert_eq!(no_key.error_code(), ERROR_SERVER_KEY_MISSING);
    execute_owner_command(&site.state, "site.owner.server_key_revoke arena")
        .await
        .unwrap();
    let revoked = grant(
        &site.router,
        Some(&arena_key),
        json!({"player_id": arena_player, "type_key": "iron_sword", "idempotency_key": "g7"}),
    )
    .await;
    assert_eq!(revoked.status, StatusCode::UNAUTHORIZED);
    assert_eq!(revoked.error_code(), ERROR_SERVER_KEY_REVOKED);
    let revoked_list = player_items(&site.router, &arena_key, &arena_player).await;
    assert_eq!(revoked_list.error_code(), ERROR_SERVER_KEY_REVOKED);
    assert_eq!(count(&site.pool, "SELECT count(*) FROM item").await, 0);
}

#[tokio::test]
async fn a_repeated_grant_key_never_grants_twice_also_at_the_same_time() {
    let site = start_site(None).await;
    let key = new_server_key(&site, "arena").await;
    let mut browser = Browser::default();
    let player = browser
        .sign_up_and_play(&site, "ada@example.com", "arena", &key)
        .await;
    declare(&site.router, &key, arena_types(1)).await;

    let body = json!({"player_id": player, "type_key": "iron_sword", "idempotency_key": "drop-7",
                      "attributes": {"damage": 3}});
    let first = grant(&site.router, Some(&key), body.clone()).await.json();
    let retry = grant(&site.router, Some(&key), body.clone()).await;
    assert_eq!(retry.status, StatusCode::OK, "{}", retry.body);
    let retry = retry.json();
    assert_eq!(retry["replayed"], true);
    assert_eq!(retry["item"]["item_id"], first["item"]["item_id"]);
    let different = grant(
        &site.router,
        Some(&key),
        json!({"player_id": player, "type_key": "quest_key", "idempotency_key": "drop-7"}),
    )
    .await;
    assert_eq!(different.status, StatusCode::CONFLICT);
    assert_eq!(different.error_code(), ERROR_IDEMPOTENCY_KEY_REUSED);
    assert_eq!(count(&site.pool, "SELECT count(*) FROM item").await, 1);

    for round in 0..5 {
        let body = json!({"player_id": player, "type_key": "iron_sword",
                          "idempotency_key": format!("race-{round}")});
        let (a, b) = tokio::join!(
            grant(&site.router, Some(&key), body.clone()),
            grant(&site.router, Some(&key), body.clone())
        );
        assert_eq!(a.status, StatusCode::OK, "{}", a.body);
        assert_eq!(b.status, StatusCode::OK, "{}", b.body);
        assert_eq!(a.json()["item"]["item_id"], b.json()["item"]["item_id"]);
        assert_ne!(
            a.json()["replayed"],
            b.json()["replayed"],
            "one granted, one replayed"
        );
    }
    assert_eq!(count(&site.pool, "SELECT count(*) FROM item").await, 6);
    assert_eq!(
        count(&site.pool, "SELECT count(*) FROM item_event").await,
        6
    );
}

#[tokio::test]
async fn consumes_need_this_game_this_player_and_an_owned_item_and_are_idempotent() {
    let site = start_site(None).await;
    let arena_key = new_server_key(&site, "arena").await;
    let crawler_key = new_server_key(&site, "dungeon-crawler").await;
    let mut ada = Browser::default();
    let ada_player = ada
        .sign_up_and_play(&site, "ada@example.com", "arena", &arena_key)
        .await;
    let ada_crawler = ada.play(&site, "dungeon-crawler", &crawler_key).await;
    let mut bob = Browser::default();
    let bob_player = bob
        .sign_up_and_play(&site, "bob@example.com", "arena", &arena_key)
        .await;
    declare(&site.router, &arena_key, arena_types(1)).await;
    let mut items = Vec::new();
    for n in 0..3 {
        let granted = grant(
            &site.router,
            Some(&arena_key),
            json!({"player_id": ada_player, "type_key": "iron_sword", "idempotency_key": format!("d{n}")}),
        )
        .await;
        items.push(granted.json()["item"]["item_id"].as_i64().unwrap());
    }

    let other_game = consume(
        &site.router,
        &crawler_key,
        json!({"player_id": ada_crawler, "item_id": items[0], "idempotency_key": "c1"}),
    )
    .await;
    assert_eq!(other_game.status, StatusCode::NOT_FOUND);
    assert_eq!(other_game.error_code(), ERROR_ITEM_NOT_FOUND);
    let wrong_player = consume(
        &site.router,
        &arena_key,
        json!({"player_id": bob_player, "item_id": items[0], "idempotency_key": "c1"}),
    )
    .await;
    assert_eq!(wrong_player.status, StatusCode::FORBIDDEN);
    assert_eq!(wrong_player.error_code(), ERROR_ITEM_NOT_OWNED);
    let missing = consume(
        &site.router,
        &arena_key,
        json!({"player_id": ada_player, "item_id": 999_999, "idempotency_key": "c1"}),
    )
    .await;
    assert_eq!(missing.error_code(), ERROR_ITEM_NOT_FOUND);

    // A listed item (put up for sale on the marketplace) is unavailable and cannot be consumed.
    let listed_now = ada
        .command(&site.router, &format!("site.market.list {} 50", items[1]))
        .await;
    assert_eq!(listed_now.status, StatusCode::OK, "{}", listed_now.body);
    let listed = consume(
        &site.router,
        &arena_key,
        json!({"player_id": ada_player, "item_id": items[1], "idempotency_key": "c2"}),
    )
    .await;
    assert_eq!(listed.status, StatusCode::CONFLICT);
    assert_eq!(listed.error_code(), ERROR_ITEM_LISTED);
    let seen = player_items(&site.router, &arena_key, &ada_player)
        .await
        .json();
    let listed_entry = seen["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["item_id"] == items[1])
        .unwrap();
    assert_eq!(listed_entry["state"], "listed");
    assert_eq!(listed_entry["available"], false);
    let inventory = ada.get(&site.router, "/inventory").await;
    assert!(inventory.body.contains("data-item-state=\"listed\""));

    let used = consume(
        &site.router,
        &arena_key,
        json!({"player_id": ada_player, "item_id": items[0], "idempotency_key": "c3"}),
    )
    .await;
    assert_eq!(used.status, StatusCode::OK, "{}", used.body);
    let retried = consume(
        &site.router,
        &arena_key,
        json!({"player_id": ada_player, "item_id": items[0], "idempotency_key": "c3"}),
    )
    .await;
    assert_eq!(retried.json()["replayed"], true);
    let again = consume(
        &site.router,
        &arena_key,
        json!({"player_id": ada_player, "item_id": items[0], "idempotency_key": "c4"}),
    )
    .await;
    assert_eq!(again.error_code(), ERROR_ITEM_CONSUMED);
    let reused = consume(
        &site.router,
        &arena_key,
        json!({"player_id": ada_player, "item_id": items[2], "idempotency_key": "c3"}),
    )
    .await;
    assert_eq!(reused.error_code(), ERROR_IDEMPOTENCY_KEY_REUSED);

    // Two consumes of one item with one key at the same time: both succeed, one consumes.
    let body = json!({"player_id": ada_player, "item_id": items[2], "idempotency_key": "c5"});
    let (a, b) = tokio::join!(
        consume(&site.router, &arena_key, body.clone()),
        consume(&site.router, &arena_key, body.clone())
    );
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    assert_eq!(b.status, StatusCode::OK, "{}", b.body);
    assert_ne!(a.json()["replayed"], b.json()["replayed"]);
    assert_eq!(
        count(
            &site.pool,
            "SELECT count(*) FROM item_event WHERE kind = 'consumed'"
        )
        .await,
        2
    );
    // No call moved an item to another account.
    assert_eq!(
        count(&site.pool, "SELECT count(DISTINCT owner_account) FROM item").await,
        1
    );
}

#[tokio::test]
async fn grants_are_rate_limited_per_game() {
    let site = start_site(Some(GameRateLimits::with_limits(
        VERIFY_PER_KEY,
        RateLimit {
            max_events: 3,
            window_secs: 60,
        },
    )))
    .await;
    let key = new_server_key(&site, "arena").await;
    let mut browser = Browser::default();
    let player = browser
        .sign_up_and_play(&site, "ada@example.com", "arena", &key)
        .await;
    declare(&site.router, &key, arena_types(1)).await;
    for n in 0..3 {
        let granted = grant(
            &site.router,
            Some(&key),
            json!({"player_id": player, "type_key": "iron_sword", "idempotency_key": format!("r{n}")}),
        )
        .await;
        assert_eq!(granted.status, StatusCode::OK, "{}", granted.body);
    }
    // A new key (rotation) does not reset the game's limit.
    let rotated = new_server_key(&site, "arena").await;
    let limited = grant(
        &site.router,
        Some(&rotated),
        json!({"player_id": player, "type_key": "iron_sword", "idempotency_key": "r3"}),
    )
    .await;
    assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(count(&site.pool, "SELECT count(*) FROM item").await, 3);
}

#[tokio::test]
async fn item_calls_never_touch_balances_and_history_is_append_only() {
    let site = start_site(None).await;
    let key = new_server_key(&site, "arena").await;
    let mut browser = Browser::default();
    let player = browser
        .sign_up_and_play(&site, "ada@example.com", "arena", &key)
        .await;
    browser.command(&site.router, "site.wallet.faucet").await;
    declare(&site.router, &key, arena_types(1)).await;
    let granted = grant(
        &site.router,
        Some(&key),
        json!({"player_id": player, "type_key": "iron_sword", "idempotency_key": "b1"}),
    )
    .await
    .json();
    consume(
        &site.router,
        &key,
        json!({"player_id": player, "item_id": granted["item"]["item_id"], "idempotency_key": "b2"}),
    )
    .await;
    assert_eq!(
        count(&site.pool, "SELECT count(*) FROM ledger_entry").await,
        1
    );
    let report = execute_owner_command(&site.state, "site.owner.ledger_check")
        .await
        .unwrap();
    let report = serde_json::to_value(report).unwrap();
    assert_eq!(report["report"]["total_supply"], 1000);
    // There is no game API for balances or transfers.
    for path in ["/api/v1/game/balance", "/api/v1/game/items/transfer"] {
        let answer = game_call(&site.router, Method::POST, path, Some(&key), json!({})).await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{path}");
    }
    let changed = sqlx::query("UPDATE item_event SET kind = 'granted'")
        .execute(&site.pool)
        .await;
    assert!(
        changed.unwrap_err().to_string().contains("append-only"),
        "item history cannot be rewritten"
    );
}

#[tokio::test]
async fn the_inventory_needs_an_account_and_scripts_drive_the_item_api() {
    let site = start_site(None).await;
    let key = new_server_key(&site, "arena").await;
    let mut browser = Browser::default();
    let page = browser.get(&site.router, "/inventory").await;
    assert_eq!(page.status, StatusCode::UNAUTHORIZED);
    let command = browser.command(&site.router, "site.inventory.open").await;
    assert_eq!(command.error_code(), ERROR_NOT_SIGNED_IN);

    let player = browser
        .sign_up_and_play(&site, "ada@example.com", "arena", &key)
        .await;
    let declared = browser
        .command(
            &site.router,
            &format!(
                "site.game.item_types_declare {key} {{\"schema_version\": 1, \"types\": [{{\"type_key\": \"iron_sword\", \"name\": \"Iron Sword\", \"tradable\": true}}]}}"
            ),
        )
        .await;
    assert_eq!(declared.status, StatusCode::OK, "{}", declared.body);
    assert_eq!(declared.json()["declared"]["inserted"], 1);
    let granted = browser
        .command(
            &site.router,
            &format!(
                "site.game.items_grant {key} {{\"player_id\": \"{player}\", \"type_key\": \"iron_sword\", \"idempotency_key\": \"s1\"}}"
            ),
        )
        .await;
    assert_eq!(granted.json()["granted"]["item"]["state"], "owned");
    let listed = browser
        .command(
            &site.router,
            &format!("site.game.items_list {key} {player}"),
        )
        .await;
    assert_eq!(
        listed.json()["player_items"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let bad_json = browser
        .command(
            &site.router,
            &format!("site.game.items_grant {key} not json"),
        )
        .await;
    assert_eq!(bad_json.error_code(), ERROR_INVALID_ITEM_REQUEST);
    let opened = browser.command(&site.router, "site.inventory.open").await;
    assert_eq!(opened.json()["path"], "/inventory");
}
