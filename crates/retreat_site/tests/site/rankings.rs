//! Build step 7 against a real PostgreSQL (one throwaway cluster per test): board declarations (schema-version
//! rule, fixed order and scope), score reports (best value per account, board and period; worse and equal
//! reports change nothing; idempotent also under two reports at once; per-game rate limit), the game page's
//! rankings (top N, display names only, the current ISO week, empty boards) and `site.game.rankings`, and the
//! negative cases: undeclared board, another game's board or player, out-of-bounds value, unknown player,
//! revoked or missing key, a reused idempotency key, a schema version not increased.

use axum::http::{Method, StatusCode};
use retreat_site::game_rules::{
    ERROR_GAME_NOT_FOUND, ERROR_SERVER_KEY_MISSING, ERROR_SERVER_KEY_REVOKED,
};
use retreat_site::item_rules::{
    ERROR_IDEMPOTENCY_KEY_REUSED, ERROR_PLAYER_UNKNOWN, ERROR_SCHEMA_VERSION_NOT_INCREASED,
};
use retreat_site::owner_commands::execute_owner_command;
use retreat_site::ranking_rules::{
    ERROR_BOARD_DEFINITION_FIXED, ERROR_BOARD_NOT_DECLARED, ERROR_INVALID_BOARD_REQUEST,
    ERROR_SCORE_OUT_OF_BOUNDS, IsoWeek, RANKING_TOP_N,
};
use retreat_site::rate_limit::{GameRateLimits, RateLimit};
use serde_json::{Value, json};

use super::items::{Answer, Browser, Site, count, game_call, new_server_key, start_site};

async fn declare_boards(site: &Site, key: Option<&str>, body: Value) -> Answer {
    game_call(&site.router, Method::POST, "/api/v1/game/boards", key, body).await
}

async fn report(site: &Site, key: Option<&str>, body: Value) -> Answer {
    game_call(&site.router, Method::POST, "/api/v1/game/scores", key, body).await
}

/// An all-time board (higher is better) and a weekly board (lower is better).
fn arena_boards(version: i64) -> Value {
    json!({
        "schema_version": version,
        "boards": [
            {"board_key": "best_score", "name": "Best score", "order": "higher_is_better",
             "scope": "all_time", "min_value": 0, "max_value": 1000000},
            {"board_key": "fastest_run", "name": "Fastest run", "order": "lower_is_better",
             "scope": "weekly", "min_value": 1, "max_value": 3600000}
        ]
    })
}

fn score(player: &str, board: &str, value: i64, key: &str) -> Value {
    json!({"player_id": player, "board_key": board, "value": value, "idempotency_key": key})
}

/// Signs up with a display name of its own, presses Play on `slug` and has the game verify the token.
async fn player(site: &Site, browser: &mut Browser, name: &str, key: &str) -> String {
    let email = format!("{}@example.com", name.to_lowercase());
    let signed_up = browser
        .command(
            &site.router,
            &format!("site.account.signup {email} {name} long-password-1"),
        )
        .await;
    assert_eq!(signed_up.status, StatusCode::OK, "{}", signed_up.body);
    browser.play(site, "arena", key).await
}

async fn database_week(site: &Site) -> IsoWeek {
    let now: i64 = sqlx::query_scalar("SELECT floor(extract(epoch FROM now()))::bigint")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    IsoWeek::of_unix_secs(now)
}

/// The `<article data-board="key">` of the game page.
fn board_card<'a>(page: &'a str, board_key: &str) -> &'a str {
    let start = page
        .find(&format!("data-board=\"{board_key}\""))
        .unwrap_or_else(|| panic!("board {board_key} on the page"));
    let end = page[start..].find("</article>").unwrap() + start;
    &page[start..end]
}

#[tokio::test]
async fn the_best_value_per_account_and_board_is_kept_and_the_game_page_ranks_it() {
    let site = start_site(None).await;
    let key = new_server_key(&site, "arena").await;
    // Before any board, the game page has no rankings section.
    let mut ada = Browser::default();
    let page = ada.get(&site.router, "/games/arena").await;
    assert!(!page.body.contains("aria-label=\"Rankings\""));

    let declared = declare_boards(&site, Some(&key), arena_boards(1)).await;
    assert_eq!(declared.status, StatusCode::OK, "{}", declared.body);
    assert_eq!(declared.json()["inserted"], 2);

    let ada_id = player(&site, &mut ada, "Ada", &key).await;
    let mut bo = Browser::default();
    let bo_id = player(&site, &mut bo, "Bob", &key).await;
    let mut cy = Browser::default();
    let cy_id = player(&site, &mut cy, "Cyd", &key).await;

    // Higher is better: a worse and an equal report keep the best value; a better one replaces it.
    let first = report(&site, Some(&key), score(&ada_id, "best_score", 900, "a1")).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    assert_eq!(first.json()["improved"], true);
    assert_eq!(first.json()["period"], "all");
    let worse = report(&site, Some(&key), score(&ada_id, "best_score", 300, "a2")).await;
    assert_eq!(worse.json()["improved"], false);
    assert_eq!(worse.json()["best_value"], 900);
    let equal = report(&site, Some(&key), score(&ada_id, "best_score", 900, "a3")).await;
    assert_eq!(equal.json()["improved"], false);
    report(&site, Some(&key), score(&bo_id, "best_score", 1200, "b1")).await;
    report(&site, Some(&key), score(&cy_id, "best_score", 900, "c1")).await;
    let better = report(&site, Some(&key), score(&cy_id, "best_score", 1500, "c2")).await;
    assert_eq!(better.json()["best_value"], 1500);

    // Lower is better on the weekly board; the period is this ISO week in UTC.
    let week = database_week(&site).await;
    let run = report(
        &site,
        Some(&key),
        score(&ada_id, "fastest_run", 61_000, "a4"),
    )
    .await;
    assert_eq!(run.json()["period"], week.period());
    let slower = report(
        &site,
        Some(&key),
        score(&ada_id, "fastest_run", 75_000, "a5"),
    )
    .await;
    assert_eq!(slower.json()["best_value"], 61_000);
    report(
        &site,
        Some(&key),
        score(&bo_id, "fastest_run", 58_500, "b2"),
    )
    .await;

    // One row per account and board (and period); every report is kept in the history.
    assert_eq!(count(&site.pool, "SELECT count(*) FROM score").await, 5);
    assert_eq!(
        count(&site.pool, "SELECT count(*) FROM score_report").await,
        9
    );

    let page = ada.get(&site.router, "/games/arena").await;
    assert_eq!(page.status, StatusCode::OK);
    let best = board_card(&page.body, "best_score");
    let cy_at = best.find(">Cyd<").unwrap();
    let bo_at = best.find(">Bob<").unwrap();
    let ada_at = best.find(">Ada<").unwrap();
    assert!(cy_at < bo_at && bo_at < ada_at, "{best}");
    assert!(best.contains("1,500") && best.contains("1,200") && best.contains(">900<"));
    assert!(best.contains("All time"));
    let fastest = board_card(&page.body, "fastest_run");
    assert!(fastest.find(">Bob<").unwrap() < fastest.find(">Ada<").unwrap());
    assert!(fastest.contains("58,500") && !fastest.contains("75,000"));
    assert!(fastest.contains(&format!("data-board-period=\"{}\"", week.period())));
    assert!(fastest.contains(&week.monday_label()));
    // Display names only: never an email or an account id.
    assert!(!page.body.contains("@example.com"));
    assert!(!page.body.contains(&ada_id));
}

#[tokio::test]
async fn boards_show_the_top_n_of_the_current_week_and_empty_boards_say_so() {
    let site = start_site(None).await;
    let key = new_server_key(&site, "arena").await;
    declare_boards(&site, Some(&key), arena_boards(1)).await;
    let game_id: i64 = sqlx::query_scalar("SELECT id FROM game WHERE slug = 'arena'")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    // More accounts than the board shows (made directly: sign-up is rate-limited per IP).
    let shown = RANKING_TOP_N as i64;
    for n in 0..shown + 2 {
        let account: i64 = sqlx::query_scalar(
            "INSERT INTO account (display_name, email) VALUES ($1, $2) RETURNING id",
        )
        .bind(format!("Runner{n:02}"))
        .bind(format!("runner{n}@example.com"))
        .fetch_one(&site.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO score (game_id, board_key, period, account_id, value) VALUES ($1, 'best_score', 'all', $2, $3)",
        )
        .bind(game_id)
        .bind(account)
        .bind(100 * n)
        .execute(&site.pool)
        .await
        .unwrap();
        // A fast run of an old week must not show on this week's board.
        sqlx::query(
            "INSERT INTO score (game_id, board_key, period, account_id, value) VALUES ($1, 'fastest_run', '2000-W01', $2, 1)",
        )
        .bind(game_id)
        .bind(account)
        .execute(&site.pool)
        .await
        .unwrap();
    }
    let mut browser = Browser::default();
    let page = browser.get(&site.router, "/games/arena").await;
    let best = board_card(&page.body, "best_score");
    assert_eq!(best.matches("data-rank=").count(), RANKING_TOP_N);
    assert!(best.contains(&format!("Runner{:02}", shown + 1)));
    assert!(!best.contains("Runner00") && !best.contains("Runner01"));
    let fastest = board_card(&page.body, "fastest_run");
    assert!(fastest.contains("data-board-empty"), "{fastest}");
    assert!(!fastest.contains("data-rank="));

    // The read command answers the same top N with display names.
    let answer = browser
        .command(&site.router, "site.game.rankings arena best_score")
        .await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    let ranking = &answer.json()["ranking"];
    assert_eq!(ranking["entries"].as_array().unwrap().len(), RANKING_TOP_N);
    assert_eq!(ranking["entries"][0]["rank"], 1);
    assert_eq!(
        ranking["entries"][0]["display_name"],
        format!("Runner{:02}", shown + 1)
    );
    assert!(!answer.body.contains("@example.com") && !answer.body.contains("account"));
    let weekly = browser
        .command(&site.router, "site.game.rankings arena fastest_run")
        .await;
    assert_eq!(
        weekly.json()["ranking"]["period"],
        database_week(&site).await.period()
    );
    assert!(
        weekly.json()["ranking"]["entries"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let unknown = browser
        .command(&site.router, "site.game.rankings arena no_such_board")
        .await;
    assert_eq!(unknown.error_code(), ERROR_BOARD_NOT_DECLARED);
    let draft = browser
        .command(&site.router, "site.game.rankings forge-demo best_score")
        .await;
    assert_eq!(draft.error_code(), ERROR_GAME_NOT_FOUND);
}

#[tokio::test]
async fn declarations_need_a_higher_schema_version_and_keep_order_and_scope() {
    let site = start_site(None).await;
    let key = new_server_key(&site, "arena").await;
    declare_boards(&site, Some(&key), arena_boards(1)).await;
    let retried = declare_boards(&site, Some(&key), arena_boards(1)).await;
    assert_eq!(retried.json()["unchanged"], 2);

    let mut wider = arena_boards(1);
    wider["boards"][0]["max_value"] = json!(5000000);
    let same_version = declare_boards(&site, Some(&key), wider.clone()).await;
    assert_eq!(same_version.status, StatusCode::CONFLICT);
    assert_eq!(
        same_version.error_code(),
        ERROR_SCHEMA_VERSION_NOT_INCREASED
    );
    wider["schema_version"] = json!(2);
    let updated = declare_boards(&site, Some(&key), wider).await;
    assert_eq!(updated.json()["updated"], 2, "{}", updated.body);

    let mut reversed = arena_boards(3);
    reversed["boards"][0]["order"] = json!("lower_is_better");
    let fixed = declare_boards(&site, Some(&key), reversed).await;
    assert_eq!(fixed.status, StatusCode::CONFLICT);
    assert_eq!(fixed.error_code(), ERROR_BOARD_DEFINITION_FIXED);
    let mut rescoped = arena_boards(3);
    rescoped["boards"][1]["scope"] = json!("all_time");
    assert_eq!(
        declare_boards(&site, Some(&key), rescoped)
            .await
            .error_code(),
        ERROR_BOARD_DEFINITION_FIXED
    );
    // A refused declaration changes nothing (all or nothing).
    let max: i64 = sqlx::query_scalar("SELECT max_value FROM board WHERE board_key = 'best_score'")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    assert_eq!(max, 5_000_000);

    for bad in [
        json!({"schema_version": 1, "boards": []}),
        json!({"schema_version": 0, "boards": arena_boards(1)["boards"]}),
        json!({"schema_version": 4, "boards": [{"board_key": "x", "name": "X", "order": "up",
            "scope": "all_time", "min_value": 0, "max_value": 1}]}),
        json!({"schema_version": 4, "boards": [{"board_key": "x", "name": "X", "order": "higher_is_better",
            "scope": "daily", "min_value": 0, "max_value": 1}]}),
        json!({"schema_version": 4, "boards": [{"board_key": "x", "name": "X", "order": "higher_is_better",
            "scope": "all_time", "min_value": 5, "max_value": 1}]}),
        json!({"schema_version": 4, "boards": [{"board_key": "Bad-Key", "name": "X",
            "order": "higher_is_better", "scope": "all_time", "min_value": 0, "max_value": 1}]}),
    ] {
        let refused = declare_boards(&site, Some(&key), bad.clone()).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(refused.error_code(), ERROR_INVALID_BOARD_REQUEST, "{bad}");
    }
    assert_eq!(count(&site.pool, "SELECT count(*) FROM board").await, 2);
    // The database refuses an order or scope change even if the code tried.
    let changed = sqlx::query(
        "UPDATE board SET sort_order = 'lower_is_better' WHERE board_key = 'best_score'",
    )
    .execute(&site.pool)
    .await;
    assert!(changed.is_err());
}

#[tokio::test]
async fn reports_are_refused_for_other_boards_players_bounds_and_keys() {
    let site = start_site(None).await;
    let key = new_server_key(&site, "arena").await;
    let crawler_key = new_server_key(&site, "dungeon-crawler").await;
    declare_boards(&site, Some(&key), arena_boards(1)).await;
    let mut browser = Browser::default();
    let ada = player(&site, &mut browser, "Ada", &key).await;

    let undeclared = report(&site, Some(&key), score(&ada, "most_kills", 3, "k1")).await;
    assert_eq!(undeclared.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(undeclared.error_code(), ERROR_BOARD_NOT_DECLARED);
    // Another game can neither address the arena's player nor report to the arena's board.
    let other_player = report(
        &site,
        Some(&crawler_key),
        score(&ada, "best_score", 3, "k2"),
    )
    .await;
    assert_eq!(other_player.status, StatusCode::NOT_FOUND);
    assert_eq!(other_player.error_code(), ERROR_PLAYER_UNKNOWN);
    let crawler_player = browser.play(&site, "dungeon-crawler", &crawler_key).await;
    let other_board = report(
        &site,
        Some(&crawler_key),
        score(&crawler_player, "best_score", 3, "k3"),
    )
    .await;
    assert_eq!(other_board.error_code(), ERROR_BOARD_NOT_DECLARED);
    let never_seen = format!("p_{}", "ab".repeat(16));
    assert_eq!(
        report(&site, Some(&key), score(&never_seen, "best_score", 3, "k4"))
            .await
            .error_code(),
        ERROR_PLAYER_UNKNOWN
    );
    for (board, value) in [
        ("best_score", -1),
        ("best_score", 1_000_001),
        ("fastest_run", 0),
    ] {
        let out = report(&site, Some(&key), score(&ada, board, value, "k5")).await;
        assert_eq!(
            out.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{board} {value}"
        );
        assert_eq!(out.error_code(), ERROR_SCORE_OUT_OF_BOUNDS);
    }
    for bad in [
        json!({"player_id": ada, "board_key": "best_score", "value": 1.5, "idempotency_key": "k6"}),
        json!({"player_id": ada, "board_key": "best_score", "value": 1, "idempotency_key": ""}),
        json!({"player_id": "42", "board_key": "best_score", "value": 1, "idempotency_key": "k6"}),
        json!({"player_id": ada, "board_key": "best_score"}),
    ] {
        assert_eq!(
            report(&site, Some(&key), bad.clone()).await.error_code(),
            ERROR_INVALID_BOARD_REQUEST,
            "{bad}"
        );
    }
    let missing = report(&site, None, score(&ada, "best_score", 3, "k7")).await;
    assert_eq!(missing.status, StatusCode::UNAUTHORIZED);
    assert_eq!(missing.error_code(), ERROR_SERVER_KEY_MISSING);
    execute_owner_command(&site.state, "site.owner.server_key_revoke arena")
        .await
        .unwrap();
    let revoked = report(&site, Some(&key), score(&ada, "best_score", 3, "k8")).await;
    assert_eq!(revoked.error_code(), ERROR_SERVER_KEY_REVOKED);
    let revoked_declare = declare_boards(&site, Some(&key), arena_boards(2)).await;
    assert_eq!(revoked_declare.error_code(), ERROR_SERVER_KEY_REVOKED);
    // Nothing was stored by any refused call.
    assert_eq!(count(&site.pool, "SELECT count(*) FROM score").await, 0);
    assert_eq!(
        count(&site.pool, "SELECT count(*) FROM score_report").await,
        0
    );
}

#[tokio::test]
async fn a_repeated_report_key_changes_nothing_also_at_the_same_time() {
    let site = start_site(None).await;
    let key = new_server_key(&site, "arena").await;
    declare_boards(&site, Some(&key), arena_boards(1)).await;
    let mut browser = Browser::default();
    let ada = player(&site, &mut browser, "Ada", &key).await;

    let first = report(&site, Some(&key), score(&ada, "best_score", 500, "match-1")).await;
    assert_eq!(first.json()["replayed"], false);
    report(&site, Some(&key), score(&ada, "best_score", 800, "match-2")).await;
    // The retry of match-1 answers as the first time, even though the best is now 800.
    let retry = report(&site, Some(&key), score(&ada, "best_score", 500, "match-1")).await;
    assert_eq!(retry.status, StatusCode::OK);
    assert_eq!(retry.json()["replayed"], true);
    assert_eq!(retry.json()["best_value"], 500);
    assert_eq!(retry.json()["improved"], true);
    let reused = report(&site, Some(&key), score(&ada, "best_score", 999, "match-1")).await;
    assert_eq!(reused.status, StatusCode::CONFLICT);
    assert_eq!(reused.error_code(), ERROR_IDEMPOTENCY_KEY_REUSED);
    assert_eq!(
        count(&site.pool, "SELECT count(*) FROM score_report").await,
        2
    );

    // Two reports with one key at the same time: one report, the other a replay.
    for round in 0..5 {
        let body = score(&ada, "fastest_run", 1000 + round, &format!("race-{round}"));
        let (a, b) = tokio::join!(
            report(&site, Some(&key), body.clone()),
            report(&site, Some(&key), body)
        );
        assert_eq!(a.status, StatusCode::OK, "{}", a.body);
        assert_eq!(b.status, StatusCode::OK, "{}", b.body);
        let replays = [a.json()["replayed"].clone(), b.json()["replayed"].clone()];
        assert!(replays.contains(&json!(true)) && replays.contains(&json!(false)));
    }
    assert_eq!(
        count(&site.pool, "SELECT count(*) FROM score_report").await,
        7
    );
    // Two different first reports at the same time: one score row with the better value.
    let mut bo_browser = Browser::default();
    let bo = player(&site, &mut bo_browser, "Bob", &key).await;
    let (a, b) = tokio::join!(
        report(&site, Some(&key), score(&bo, "best_score", 40, "bo-1")),
        report(&site, Some(&key), score(&bo, "best_score", 70, "bo-2"))
    );
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    assert_eq!(b.status, StatusCode::OK, "{}", b.body);
    let best: i64 = sqlx::query_scalar(
        "SELECT s.value FROM score s JOIN account a ON a.id = s.account_id \
         WHERE a.display_name = 'Bob' AND s.board_key = 'best_score'",
    )
    .fetch_one(&site.pool)
    .await
    .unwrap();
    assert_eq!(best, 70);
    // The report history is append-only, and no score call touched the ledger.
    let changed = sqlx::query("UPDATE score_report SET value = 1")
        .execute(&site.pool)
        .await;
    assert!(changed.is_err());
    assert_eq!(
        count(&site.pool, "SELECT count(*) FROM ledger_entry").await,
        0
    );
}

#[tokio::test]
async fn reports_are_rate_limited_per_game() {
    let site = start_site(Some(GameRateLimits::new().with_score_per_game(RateLimit {
        max_events: 3,
        window_secs: 60,
    })))
    .await;
    let key = new_server_key(&site, "arena").await;
    declare_boards(&site, Some(&key), arena_boards(1)).await;
    let mut browser = Browser::default();
    let ada = player(&site, &mut browser, "Ada", &key).await;
    for n in 0..3 {
        let ok = report(
            &site,
            Some(&key),
            score(&ada, "best_score", n, &format!("r{n}")),
        )
        .await;
        assert_eq!(ok.status, StatusCode::OK, "{}", ok.body);
    }
    // A new key (rotation) does not reset the game's limit.
    let rotated = new_server_key(&site, "arena").await;
    let limited = report(&site, Some(&rotated), score(&ada, "best_score", 9, "r3")).await;
    assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        count(&site.pool, "SELECT count(*) FROM score_report").await,
        3
    );
}

#[tokio::test]
async fn scripts_drive_the_rankings_api_with_csrf() {
    let site = start_site(None).await;
    let key = new_server_key(&site, "arena").await;
    let mut browser = Browser::default();
    let ada = player(&site, &mut browser, "Ada", &key).await;
    let declared = browser
        .command(
            &site.router,
            &format!("site.game.boards_declare {key} {}", arena_boards(1)),
        )
        .await;
    assert_eq!(declared.status, StatusCode::OK, "{}", declared.body);
    assert_eq!(declared.json()["declared"]["inserted"], 2);
    let reported = browser
        .command(
            &site.router,
            &format!(
                "site.game.scores_report {key} {}",
                score(&ada, "best_score", 42, "s1")
            ),
        )
        .await;
    assert_eq!(reported.status, StatusCode::OK, "{}", reported.body);
    assert_eq!(reported.json()["reported"]["best_value"], 42);
    // Without the CSRF header the state-changing commands are refused.
    let body = json!({ "line": format!("site.game.scores_report {key} {}", score(&ada, "best_score", 43, "s2")) });
    let (status, _) = super::support::send(
        &site.router,
        Method::POST,
        "/api/v1/commands",
        Some(&body.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        count(&site.pool, "SELECT count(*) FROM score_report").await,
        1
    );
}
