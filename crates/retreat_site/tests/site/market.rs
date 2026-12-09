//! Build step 6 against a real PostgreSQL (one throwaway cluster per test): the marketplace success path
//! (spec section 4 and PLATFORM.md section 11), the negative checks of spec section 10 (double spend with two
//! buyers and with one buyer whose balance covers one listing, buy own listing, list a non-tradable,
//! listed, consumed or someone else's item, cancel someone else's listing, buy a sold or cancelled listing,
//! too little balance, repeated requests), the invariants the database enforces on its own, the forms and
//! the pages. The ledger integrity check passes after every scenario.

use std::collections::BTreeMap;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use retreat_site::account_rules::{ERROR_CSRF_MISSING, ERROR_NOT_SIGNED_IN};
use retreat_site::app::{AppState, router};
use retreat_site::config::SiteConfig;
use retreat_site::database::{connect, run_migrations};
use retreat_site::item_rules::{
    ERROR_ITEM_CONSUMED, ERROR_ITEM_LISTED, ERROR_ITEM_NOT_FOUND, ERROR_ITEM_NOT_OWNED,
};
use retreat_site::market_rules::{
    ERROR_BUY_OWN_LISTING, ERROR_INSUFFICIENT_BALANCE, ERROR_INVALID_MARKET_FILTER,
    ERROR_INVALID_MARKET_REQUEST, ERROR_INVALID_PRICE, ERROR_ITEM_NOT_TRADABLE,
    ERROR_LISTING_CANCELLED, ERROR_LISTING_NOT_FOUND, ERROR_LISTING_NOT_YOURS, ERROR_LISTING_SOLD,
};
use retreat_site::owner_commands::execute_owner_command;
use retreat_site::session_tokens::{CSRF_COOKIE, CSRF_HEADER};
use retreat_site::throwaway_postgres::ThrowawayPostgres;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

struct Site {
    _postgres: ThrowawayPostgres,
    pool: PgPool,
    state: AppState,
    router: Router,
    /// The arena's server key.
    key: String,
}

/// A site with the seed games, the arena's server key and its item types: `iron_sword` (tradable) and
/// `quest_key` (not tradable).
async fn start_site() -> Site {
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
    let created = execute_owner_command(&state, "site.owner.server_key_create arena")
        .await
        .unwrap();
    let key = serde_json::to_value(created).unwrap()["created"]["server_key"]
        .as_str()
        .unwrap()
        .to_string();
    let site = Site {
        _postgres: postgres,
        pool,
        router: router(state.clone()),
        state,
        key,
    };
    let declared = site
        .game_call(
            Method::POST,
            "/api/v1/game/item-types",
            json!({"schema_version": 1, "types": [
                {"type_key": "iron_sword", "name": "Iron Sword", "tradable": true},
                {"type_key": "quest_key", "name": "Quest Key", "tradable": false}
            ]}),
        )
        .await;
    assert_eq!(declared.status, StatusCode::OK, "{}", declared.body);
    site
}

struct Answer {
    status: StatusCode,
    body: String,
    location: Option<String>,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("not JSON: {}", self.body))
    }

    fn error_code(&self) -> String {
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
    let location = response
        .headers()
        .get("location")
        .map(|value| value.to_str().unwrap().to_string());
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    Answer {
        status,
        body: String::from_utf8_lossy(&bytes).into_owned(),
        location,
    }
}

impl Site {
    /// A call of the arena's game server.
    async fn game_call(&self, method: Method, path: &str, body: Value) -> Answer {
        let bearer = format!("Bearer {}", self.key);
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        send(
            &self.router,
            method,
            path,
            &[
                ("content-type", "application/json"),
                ("authorization", &bearer),
            ],
            body,
            &mut BTreeMap::new(),
        )
        .await
    }

    /// The arena grants `player` an item of `type_key`; answers its id.
    async fn grant(&self, player: &str, type_key: &str, key: &str) -> i64 {
        let granted = self
            .game_call(
                Method::POST,
                "/api/v1/game/items/grant",
                json!({"player_id": player, "type_key": type_key, "idempotency_key": key, "attributes": {"damage": 12}}),
            )
            .await;
        assert_eq!(granted.status, StatusCode::OK, "{}", granted.body);
        granted.json()["item"]["item_id"].as_i64().unwrap()
    }

    /// What the arena's server is told `player` holds.
    async fn game_items(&self, player: &str) -> Value {
        self.game_call(
            Method::GET,
            &format!("/api/v1/game/items?player={player}"),
            Value::Null,
        )
        .await
        .json()
    }

    async fn ledger_check(&self) -> Value {
        let outcome = execute_owner_command(&self.state, "site.owner.ledger_check")
            .await
            .unwrap_or_else(|error| panic!("ledger inconsistent: {}", error.message));
        serde_json::to_value(outcome).unwrap()
    }
}

/// One browser with its own cookies.
#[derive(Default, Clone)]
struct Browser {
    cookies: BTreeMap<String, String>,
}

impl Browser {
    async fn get(&mut self, router: &Router, path: &str) -> Answer {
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

    async fn csrf(&mut self, router: &Router) -> String {
        if !self.cookies.contains_key(CSRF_COOKIE) {
            self.get(router, "/api/v1/session").await;
        }
        self.cookies[CSRF_COOKIE].clone()
    }

    async fn command(&mut self, router: &Router, line: &str) -> Answer {
        let csrf = self.csrf(router).await;
        send(
            router,
            Method::POST,
            "/api/v1/commands",
            &[("content-type", "application/json"), (CSRF_HEADER, &csrf)],
            json!({ "line": line }).to_string(),
            &mut self.cookies,
        )
        .await
    }

    async fn ok(&mut self, router: &Router, line: &str) -> Value {
        let answer = self.command(router, line).await;
        assert_eq!(answer.status, StatusCode::OK, "{line}: {}", answer.body);
        answer.json()
    }

    async fn refused(&mut self, router: &Router, line: &str) -> (StatusCode, String) {
        let answer = self.command(router, line).await;
        assert_ne!(answer.status, StatusCode::OK, "{line} must be refused");
        (answer.status, answer.error_code())
    }

    async fn post_form(&mut self, router: &Router, path: &str, fields: &str) -> Answer {
        let csrf = self.csrf(router).await;
        let body = if fields.is_empty() {
            format!("csrf_token={csrf}")
        } else {
            format!("csrf_token={csrf}&{fields}")
        };
        send(
            router,
            Method::POST,
            path,
            &[("content-type", "application/x-www-form-urlencoded")],
            body,
            &mut self.cookies,
        )
        .await
    }

    async fn sign_up(&mut self, site: &Site, email: &str, name: &str) {
        self.ok(
            &site.router,
            &format!("site.account.signup {email} {name} long-password-1"),
        )
        .await;
    }

    /// Presses Play on the arena and has its server verify the token: the arena's player id of this account.
    async fn play_arena(&mut self, site: &Site) -> String {
        let played = self.ok(&site.router, "site.game.play arena").await;
        let token = played["play_token"].as_str().unwrap().to_string();
        let verified = site
            .game_call(
                Method::POST,
                "/api/v1/game/verify-token",
                json!({ "token": token }),
            )
            .await;
        assert_eq!(verified.status, StatusCode::OK, "{}", verified.body);
        verified.json()["player_id"].as_str().unwrap().to_string()
    }

    async fn list(&mut self, site: &Site, item: i64, price: i64) -> i64 {
        let listed = self
            .ok(&site.router, &format!("site.market.list {item} {price}"))
            .await;
        listed["listed"]["listing_id"].as_i64().unwrap()
    }
}

async fn account_id(pool: &PgPool, email: &str) -> i64 {
    sqlx::query_scalar("SELECT id FROM account WHERE email = $1")
        .bind(email)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn balance(pool: &PgPool, account: i64) -> i64 {
    sqlx::query_scalar::<_, Option<i64>>("SELECT balance FROM ledger_balance WHERE account_id = $1")
        .bind(account)
        .fetch_optional(pool)
        .await
        .unwrap()
        .flatten()
        .unwrap_or(0)
}

async fn count(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Everything a refused or repeated request must leave as it was.
async fn economic_state(pool: &PgPool) -> Vec<i64> {
    let mut state = Vec::new();
    for sql in [
        "SELECT count(*) FROM ledger_entry",
        "SELECT count(*) FROM ledger_tx",
        "SELECT count(*) FROM trade",
        "SELECT count(*) FROM listing",
        "SELECT count(*) FROM listing WHERE state = 'open'",
        "SELECT count(*) FROM item_event",
        "SELECT COALESCE(sum(owner_account * id), 0)::bigint FROM item",
        "SELECT count(*) FROM item WHERE state = 'listed'",
    ] {
        state.push(count(pool, sql).await);
    }
    state
}

#[tokio::test]
async fn the_success_path_moves_the_price_and_the_item_in_one_trade() {
    let site = start_site().await;
    let router = &site.router;
    // A signs up, plays the arena and is granted a tradable sword.
    let mut ada = Browser::default();
    ada.sign_up(&site, "ada@example.com", "Ada").await;
    let ada_player = ada.play_arena(&site).await;
    let sword = site.grant(&ada_player, "iron_sword", "drop-1").await;
    let ada_id = account_id(&site.pool, "ada@example.com").await;

    // The inventory offers "List for sale"; A lists the sword for 300.
    let inventory = ada.get(router, "/inventory").await;
    assert!(inventory.body.contains("data-item-action=\"list\""));
    assert!(inventory.body.contains("data-test-balance-label"));
    let listing = ada.list(&site, sword, 300).await;
    let inventory = ada.get(router, "/inventory").await;
    assert!(inventory.body.contains("data-item-state=\"listed\""));
    assert!(inventory.body.contains("data-listing-price=\"300\""));
    assert!(inventory.body.contains("data-item-action=\"cancel\""));
    // Escrow: the game sees the sword as unavailable.
    let seen = site.game_items(&ada_player).await;
    assert_eq!(seen["items"][0]["state"], "listed");
    assert_eq!(seen["items"][0]["available"], false);

    // The marketplace and the game page show the listing.
    let market = Browser::default().get(router, "/market").await;
    assert_eq!(market.status, StatusCode::OK);
    assert!(
        market
            .body
            .contains(&format!("data-listing-id=\"{listing}\""))
    );
    assert!(market.body.contains("Sign in to buy"));
    assert!(market.body.contains("data-test-balance-label"));
    let game_page = Browser::default().get(router, "/games/arena").await;
    assert!(game_page.body.contains("Open listings"));
    assert!(
        game_page
            .body
            .contains(&format!("data-listing-id=\"{listing}\""))
    );
    let own_view = ada.get(router, "/market").await;
    assert!(own_view.body.contains("data-listing-action=\"cancel\""));

    // B claims the faucet and buys it.
    let mut bob = Browser::default();
    bob.sign_up(&site, "bob@example.com", "Bob").await;
    let bob_id = account_id(&site.pool, "bob@example.com").await;
    bob.ok(router, "site.wallet.faucet").await;
    let bob_market = bob.get(router, "/market").await;
    assert!(bob_market.body.contains("data-listing-action=\"buy\""));
    assert!(bob_market.body.contains("data-market-balance=\"1000\""));
    let bought = bob.ok(router, &format!("site.market.buy {listing}")).await;
    assert_eq!(bought["purchase"]["replayed"], false);
    assert_eq!(bought["purchase"]["price"], 300);
    assert_eq!(bought["purchase"]["item_id"], sword);

    // A's balance went up, B's down; the item is B's, owned, still of the arena.
    assert_eq!(balance(&site.pool, ada_id).await, 300);
    assert_eq!(balance(&site.pool, bob_id).await, 700);
    let (owner, state, game): (i64, String, String) = sqlx::query_as(
        "SELECT i.owner_account, i.state, g.slug FROM item i JOIN game g ON g.id = i.game_id WHERE i.id = $1",
    )
    .bind(sword)
    .fetch_one(&site.pool)
    .await
    .unwrap();
    assert_eq!(
        (owner, state.as_str(), game.as_str()),
        (bob_id, "owned", "arena")
    );
    let bob_inventory = bob.get(router, "/inventory").await;
    assert!(
        bob_inventory
            .body
            .contains(&format!("data-item-id=\"{sword}\""))
    );
    assert!(
        ada.get(router, "/inventory")
            .await
            .body
            .contains("data-inventory-empty")
    );

    // Both see the trade; the wallets show the entries.
    let bob_trades = bob.get(router, "/trades").await;
    assert!(bob_trades.body.contains("data-trade-side=\"bought\""));
    assert!(bob_trades.body.contains("data-test-balance-label"));
    let ada_trades = ada.get(router, "/trades").await;
    assert!(ada_trades.body.contains("data-trade-side=\"sold\""));
    assert!(ada_trades.body.contains("Bob"));
    assert!(
        bob.get(router, "/wallet")
            .await
            .body
            .contains("Marketplace purchase")
    );
    assert!(
        ada.get(router, "/wallet")
            .await
            .body
            .contains("Marketplace sale")
    );

    // The game sees the item as B's: available to B's player, gone from A's.
    let bob_player = bob.play_arena(&site).await;
    let bob_items = site.game_items(&bob_player).await;
    assert_eq!(bob_items["items"][0]["item_id"], sword);
    assert_eq!(bob_items["items"][0]["available"], true);
    assert_eq!(site.game_items(&ada_player).await["items"], json!([]));

    // A repeated buy changes nothing.
    let before = economic_state(&site.pool).await;
    let again = bob.ok(router, &format!("site.market.buy {listing}")).await;
    assert_eq!(again["purchase"]["replayed"], true);
    assert_eq!(
        again["purchase"]["trade_id"],
        bought["purchase"]["trade_id"]
    );
    assert_eq!(economic_state(&site.pool).await, before);
    assert_eq!(balance(&site.pool, bob_id).await, 700);

    // The buyer can list it again: the item moves on, its history keeps every step.
    let relisted = bob.list(&site, sword, 450).await;
    assert_ne!(relisted, listing);
    let history: Vec<String> =
        sqlx::query_scalar("SELECT kind FROM item_event WHERE item_id = $1 ORDER BY id")
            .bind(sword)
            .fetch_all(&site.pool)
            .await
            .unwrap();
    assert_eq!(history, ["granted", "listed", "sold", "listed"]);

    let report = site.ledger_check().await;
    assert_eq!(report["report"]["total_supply"], 1000);
}

#[tokio::test]
async fn two_buys_of_one_listing_at_once_have_exactly_one_winner() {
    let site = start_site().await;
    let router = &site.router;
    let mut ada = Browser::default();
    ada.sign_up(&site, "ada@example.com", "Ada").await;
    let ada_player = ada.play_arena(&site).await;
    let mut bob = Browser::default();
    bob.sign_up(&site, "bob@example.com", "Bob").await;
    bob.ok(router, "site.wallet.faucet").await;
    let mut cy = Browser::default();
    cy.sign_up(&site, "cy@example.com", "Cyd").await;
    cy.ok(router, "site.wallet.faucet").await;
    let ada_id = account_id(&site.pool, "ada@example.com").await;
    let bob_id = account_id(&site.pool, "bob@example.com").await;
    let cy_id = account_id(&site.pool, "cy@example.com").await;
    for round in 0..5 {
        let item = site
            .grant(&ada_player, "iron_sword", &format!("drop-{round}"))
            .await;
        let listing = ada.list(&site, item, 100).await;
        let line = format!("site.market.buy {listing}");
        let (first, second) = tokio::join!(bob.command(router, &line), cy.command(router, &line));
        let statuses = [first.status, second.status];
        assert!(
            statuses.contains(&StatusCode::OK) && statuses.contains(&StatusCode::CONFLICT),
            "round {round}: {} / {}",
            first.body,
            second.body
        );
        let loser = if first.status == StatusCode::OK {
            second
        } else {
            first
        };
        assert_eq!(loser.error_code(), ERROR_LISTING_SOLD, "round {round}");
        assert_eq!(
            count(
                &site.pool,
                &format!("SELECT count(*) FROM trade WHERE listing_id = {listing}")
            )
            .await,
            1
        );
    }
    // Five sales of 100: the seller got 500, the buyers paid 500 together, nothing more.
    assert_eq!(balance(&site.pool, ada_id).await, 500);
    assert_eq!(
        balance(&site.pool, bob_id).await + balance(&site.pool, cy_id).await,
        1500
    );
    assert_eq!(count(&site.pool, "SELECT count(*) FROM trade").await, 5);
    site.ledger_check().await;
}

#[tokio::test]
async fn one_buyer_whose_balance_covers_one_listing_buys_only_one_of_two_at_once() {
    let site = start_site().await;
    let router = &site.router;
    let mut ada = Browser::default();
    ada.sign_up(&site, "ada@example.com", "Ada").await;
    let ada_player = ada.play_arena(&site).await;
    let mut bob = Browser::default();
    bob.sign_up(&site, "bob@example.com", "Bob").await;
    bob.ok(router, "site.wallet.faucet").await;
    let bob_id = account_id(&site.pool, "bob@example.com").await;
    let first_item = site.grant(&ada_player, "iron_sword", "drop-1").await;
    let second_item = site.grant(&ada_player, "iron_sword", "drop-2").await;
    let first = ada.list(&site, first_item, 600).await;
    let second = ada.list(&site, second_item, 600).await;
    // Two tabs of one browser buy both at once: 1000 covers one.
    let mut twin = bob.clone();
    let (buy_first, buy_second) = (
        format!("site.market.buy {first}"),
        format!("site.market.buy {second}"),
    );
    let (a, b) = tokio::join!(
        bob.command(router, &buy_first),
        twin.command(router, &buy_second)
    );
    let statuses = [a.status, b.status];
    assert!(
        statuses.contains(&StatusCode::OK) && statuses.contains(&StatusCode::CONFLICT),
        "{} / {}",
        a.body,
        b.body
    );
    let loser = if a.status == StatusCode::OK { b } else { a };
    assert_eq!(loser.error_code(), ERROR_INSUFFICIENT_BALANCE);
    assert_eq!(balance(&site.pool, bob_id).await, 400);
    assert_eq!(
        count(
            &site.pool,
            "SELECT count(*) FROM listing WHERE state = 'open'"
        )
        .await,
        1,
        "the refused buy left its listing open"
    );
    site.ledger_check().await;
}

#[tokio::test]
async fn refused_list_cancel_and_buy_requests_change_nothing() {
    let site = start_site().await;
    let router = &site.router;
    let mut ada = Browser::default();
    ada.sign_up(&site, "ada@example.com", "Ada").await;
    let ada_player = ada.play_arena(&site).await;
    let mut bob = Browser::default();
    bob.sign_up(&site, "bob@example.com", "Bob").await;
    let bob_player = bob.play_arena(&site).await;
    let sword = site.grant(&ada_player, "iron_sword", "drop-1").await;
    let quest_key = site.grant(&ada_player, "quest_key", "drop-2").await;
    let used = site.grant(&ada_player, "iron_sword", "drop-3").await;
    let consumed = site
        .game_call(
            Method::POST,
            "/api/v1/game/items/consume",
            json!({"player_id": ada_player, "item_id": used, "idempotency_key": "use-1"}),
        )
        .await;
    assert_eq!(consumed.status, StatusCode::OK, "{}", consumed.body);
    let bob_sword = site.grant(&bob_player, "iron_sword", "drop-4").await;
    let listing = ada.list(&site, sword, 300).await;
    let start = economic_state(&site.pool).await;

    // Listing refusals.
    let cases = [
        (
            format!("site.market.list {quest_key} 10"),
            ERROR_ITEM_NOT_TRADABLE,
        ),
        (format!("site.market.list {sword} 999"), ERROR_ITEM_LISTED),
        (format!("site.market.list {used} 10"), ERROR_ITEM_CONSUMED),
        (
            format!("site.market.list {bob_sword} 10"),
            ERROR_ITEM_NOT_OWNED,
        ),
        (
            "site.market.list 999999 10".to_string(),
            ERROR_ITEM_NOT_FOUND,
        ),
        (format!("site.market.list {sword} 0"), ERROR_INVALID_PRICE),
        (format!("site.market.list {sword} 1.5"), ERROR_INVALID_PRICE),
        (
            "site.market.list abc 10".to_string(),
            ERROR_INVALID_MARKET_REQUEST,
        ),
        (
            "site.market.buy 999999".to_string(),
            ERROR_LISTING_NOT_FOUND,
        ),
        (
            "site.market.cancel 999999".to_string(),
            ERROR_LISTING_NOT_FOUND,
        ),
    ];
    for (line, code) in cases {
        assert_eq!(ada.refused(router, &line).await.1, code, "{line}");
    }
    // Buy own listing; buy with too little balance (Bob has 0); cancel someone else's listing.
    let (status, code) = ada
        .refused(router, &format!("site.market.buy {listing}"))
        .await;
    assert_eq!(
        (status, code.as_str()),
        (StatusCode::FORBIDDEN, ERROR_BUY_OWN_LISTING)
    );
    let (status, code) = bob
        .refused(router, &format!("site.market.buy {listing}"))
        .await;
    assert_eq!(
        (status, code.as_str()),
        (StatusCode::CONFLICT, ERROR_INSUFFICIENT_BALANCE)
    );
    let (status, code) = bob
        .refused(router, &format!("site.market.cancel {listing}"))
        .await;
    assert_eq!(
        (status, code.as_str()),
        (StatusCode::FORBIDDEN, ERROR_LISTING_NOT_YOURS)
    );
    // Signed out, and without the CSRF token.
    let mut stranger = Browser::default();
    assert_eq!(
        stranger
            .refused(router, &format!("site.market.buy {listing}"))
            .await
            .1,
        ERROR_NOT_SIGNED_IN
    );
    let no_csrf = send(
        router,
        Method::POST,
        "/api/v1/commands",
        &[("content-type", "application/json")],
        json!({ "line": format!("site.market.buy {listing}") }).to_string(),
        &mut bob.cookies.clone(),
    )
    .await;
    assert_eq!(no_csrf.error_code(), ERROR_CSRF_MISSING);
    // A repeated list at the same price answers the same listing.
    let repeated = ada
        .ok(router, &format!("site.market.list {sword} 300"))
        .await;
    assert_eq!(repeated["listed"]["listing_id"], listing);
    assert_eq!(repeated["listed"]["replayed"], true);
    assert_eq!(economic_state(&site.pool).await, start, "nothing changed");
    // The listed item cannot be consumed by its game.
    let consume_listed = site
        .game_call(
            Method::POST,
            "/api/v1/game/items/consume",
            json!({"player_id": ada_player, "item_id": sword, "idempotency_key": "use-2"}),
        )
        .await;
    assert_eq!(consume_listed.error_code(), ERROR_ITEM_LISTED);

    // Cancel: the item is owned again; a repeated cancel changes nothing; it cannot be bought any more.
    let cancelled = ada
        .ok(router, &format!("site.market.cancel {listing}"))
        .await;
    assert_eq!(cancelled["cancelled"]["replayed"], false);
    let after_cancel = economic_state(&site.pool).await;
    let again = ada
        .ok(router, &format!("site.market.cancel {listing}"))
        .await;
    assert_eq!(again["cancelled"]["replayed"], true);
    assert_eq!(economic_state(&site.pool).await, after_cancel);
    assert_eq!(
        site.game_items(&ada_player).await["items"][0]["available"],
        true
    );
    bob.ok(router, "site.wallet.faucet").await;
    assert_eq!(
        bob.refused(router, &format!("site.market.buy {listing}"))
            .await
            .1,
        ERROR_LISTING_CANCELLED
    );

    // A sold listing: another buyer is refused, the seller cannot cancel it.
    let relisted = ada.list(&site, sword, 200).await;
    bob.ok(router, &format!("site.market.buy {relisted}")).await;
    let mut cy = Browser::default();
    cy.sign_up(&site, "cy@example.com", "Cyd").await;
    cy.ok(router, "site.wallet.faucet").await;
    let after_sale = economic_state(&site.pool).await;
    assert_eq!(
        cy.refused(router, &format!("site.market.buy {relisted}"))
            .await
            .1,
        ERROR_LISTING_SOLD
    );
    assert_eq!(
        ada.refused(router, &format!("site.market.cancel {relisted}"))
            .await
            .1,
        ERROR_LISTING_SOLD
    );
    // The old seller can no longer list the sold item.
    assert_eq!(
        ada.refused(router, &format!("site.market.list {sword} 10"))
            .await
            .1,
        ERROR_ITEM_NOT_OWNED
    );
    assert_eq!(economic_state(&site.pool).await, after_sale);
    site.ledger_check().await;
}

/// A statement run outside the code; answers the database's refusal.
async fn database_refuses(pool: &PgPool, statements: &[&str]) -> String {
    let mut transaction = pool.begin().await.unwrap();
    for statement in statements {
        if let Err(error) = sqlx::query(sqlx::AssertSqlSafe(statement.to_string()))
            .execute(&mut *transaction)
            .await
        {
            return error.to_string();
        }
    }
    match transaction.commit().await {
        Ok(()) => panic!("the database accepted {statements:?}"),
        Err(error) => error.to_string(),
    }
}

#[tokio::test]
async fn the_database_enforces_one_open_listing_the_state_machine_and_escrow() {
    let site = start_site().await;
    let router = &site.router;
    let mut ada = Browser::default();
    ada.sign_up(&site, "ada@example.com", "Ada").await;
    let ada_player = ada.play_arena(&site).await;
    let mut bob = Browser::default();
    bob.sign_up(&site, "bob@example.com", "Bob").await;
    bob.ok(router, "site.wallet.faucet").await;
    let ada_id = account_id(&site.pool, "ada@example.com").await;
    let sword = site.grant(&ada_player, "iron_sword", "drop-1").await;
    let other = site.grant(&ada_player, "iron_sword", "drop-2").await;
    let listing = ada.list(&site, sword, 300).await;

    let second_open = database_refuses(
        &site.pool,
        &[&format!(
            "INSERT INTO listing (item_id, seller, price) VALUES ({sword}, {ada_id}, 5)"
        )],
    )
    .await;
    assert!(
        second_open.contains("listing_one_open_per_item"),
        "{second_open}"
    );
    let price_change = database_refuses(
        &site.pool,
        &[&format!(
            "UPDATE listing SET price = 1 WHERE id = {listing}"
        )],
    )
    .await;
    assert!(price_change.contains("never change"), "{price_change}");
    let deleted = database_refuses(
        &site.pool,
        &[&format!("DELETE FROM listing WHERE id = {listing}")],
    )
    .await;
    assert!(deleted.contains("never deleted"), "{deleted}");
    let unlisted_by_hand = database_refuses(
        &site.pool,
        &[&format!(
            "UPDATE item SET state = 'owned' WHERE id = {sword}"
        )],
    )
    .await;
    assert!(
        unlisted_by_hand.contains("open listing"),
        "{unlisted_by_hand}"
    );
    let listed_by_hand = database_refuses(
        &site.pool,
        &[&format!(
            "UPDATE item SET state = 'listed' WHERE id = {other}"
        )],
    )
    .await;
    assert!(listed_by_hand.contains("open listing"), "{listed_by_hand}");
    let bad_price = database_refuses(
        &site.pool,
        &[&format!(
            "INSERT INTO listing (item_id, seller, price) VALUES ({other}, {ada_id}, 0)"
        )],
    )
    .await;
    assert!(bad_price.contains("listing_price_positive"), "{bad_price}");

    bob.ok(router, &format!("site.market.buy {listing}")).await;
    let reopened = database_refuses(
        &site.pool,
        &[&format!(
            "UPDATE listing SET state = 'open', closed_at = NULL WHERE id = {listing}"
        )],
    )
    .await;
    assert!(reopened.contains("can no longer change"), "{reopened}");
    let trade_changed = database_refuses(&site.pool, &["UPDATE trade SET price = 1"]).await;
    assert!(trade_changed.contains("append-only"), "{trade_changed}");
    site.ledger_check().await;
}

#[tokio::test]
async fn the_forms_list_cancel_and_buy_and_show_refusals_on_the_page() {
    let site = start_site().await;
    let router = &site.router;
    let mut ada = Browser::default();
    ada.sign_up(&site, "ada@example.com", "Ada").await;
    let ada_player = ada.play_arena(&site).await;
    let sword = site.grant(&ada_player, "iron_sword", "drop-1").await;
    let mut bob = Browser::default();
    bob.sign_up(&site, "bob@example.com", "Bob").await;

    let bad = ada
        .post_form(
            router,
            &format!("/inventory/items/{sword}/list"),
            "price=abc",
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert!(bad.body.contains("data-error-code=\"invalid_price\""));
    assert!(bad.body.contains("Inventory"), "shown on the inventory");
    let listed = ada
        .post_form(
            router,
            &format!("/inventory/items/{sword}/list"),
            "price=250",
        )
        .await;
    assert_eq!(listed.status, StatusCode::SEE_OTHER, "{}", listed.body);
    assert_eq!(listed.location.as_deref(), Some("/inventory"));
    let listing: i64 = count(&site.pool, "SELECT max(id) FROM listing").await;

    // Bob has no balance yet: the refusal is shown on the marketplace.
    let poor = bob
        .post_form(router, &format!("/market/listings/{listing}/buy"), "")
        .await;
    assert_eq!(poor.status, StatusCode::CONFLICT);
    assert!(
        poor.body
            .contains("data-error-code=\"insufficient_balance\"")
    );
    assert!(poor.body.contains("Marketplace"));
    // Without the CSRF token: the error page, nothing bought.
    let forged = send(
        router,
        Method::POST,
        &format!("/market/listings/{listing}/buy"),
        &[("content-type", "application/x-www-form-urlencoded")],
        String::new(),
        &mut bob.cookies.clone(),
    )
    .await;
    assert_eq!(forged.status, StatusCode::FORBIDDEN);

    let cancelled = ada
        .post_form(router, &format!("/market/listings/{listing}/cancel"), "")
        .await;
    assert_eq!(cancelled.status, StatusCode::SEE_OTHER);
    let relisted = ada
        .post_form(
            router,
            &format!("/inventory/items/{sword}/list"),
            "price=250",
        )
        .await;
    assert_eq!(relisted.status, StatusCode::SEE_OTHER);
    let listing: i64 = count(&site.pool, "SELECT max(id) FROM listing").await;
    bob.ok(router, "site.wallet.faucet").await;
    let bought = bob
        .post_form(router, &format!("/market/listings/{listing}/buy"), "")
        .await;
    assert_eq!(bought.status, StatusCode::SEE_OTHER, "{}", bought.body);
    assert!(
        bob.get(router, "/inventory")
            .await
            .body
            .contains(&format!("data-item-id=\"{sword}\""))
    );
    let sold = ada
        .post_form(router, &format!("/market/listings/{listing}/cancel"), "")
        .await;
    assert_eq!(sold.status, StatusCode::CONFLICT);
    assert!(sold.body.contains("data-error-code=\"listing_sold\""));
    site.ledger_check().await;
}

#[tokio::test]
async fn the_marketplace_filters_by_game_type_and_search_and_never_implies_real_money() {
    let site = start_site().await;
    let router = &site.router;
    let mut ada = Browser::default();
    ada.sign_up(&site, "ada@example.com", "Ada").await;
    let ada_player = ada.play_arena(&site).await;
    let sword = site.grant(&ada_player, "iron_sword", "drop-1").await;
    ada.list(&site, sword, 1250).await;

    let all = ada.get(router, "/market").await;
    assert!(all.body.contains("data-market-count=\"1\""));
    assert!(all.body.contains("1,250 RET"));
    for query in ["game=arena", "type=iron_sword", "q=iron", "q=ARENA"] {
        let page = ada.get(router, &format!("/market?{query}")).await;
        assert!(page.body.contains("data-market-count=\"1\""), "{query}");
    }
    for query in ["game=block-garden", "type=quest_key", "q=potion"] {
        let page = ada.get(router, &format!("/market?{query}")).await;
        assert!(page.body.contains("data-market-empty"), "{query}");
    }
    let filtered = ada
        .ok(router, "site.market.filter game=arena&type=iron_sword")
        .await;
    assert_eq!(filtered["path"], "/market?game=arena&type=iron_sword");
    assert_eq!(
        ada.refused(router, "site.market.filter sort=price").await.1,
        ERROR_INVALID_MARKET_FILTER
    );
    assert_eq!(
        Browser::default()
            .refused(router, "site.trades.open")
            .await
            .1,
        ERROR_NOT_SIGNED_IN
    );

    for page in [
        all.body,
        ada.get(router, "/inventory").await.body,
        ada.get(router, "/games/arena").await.body,
        ada.get(router, "/trades").await.body,
    ] {
        assert!(page.contains("data-test-balance-label"));
        for real_money in [
            "$", "€", "£", "USD", "EUR", "Withdraw", "Cash out", "Deposit",
        ] {
            assert!(!page.contains(real_money), "a page shows `{real_money}`");
        }
    }
}
