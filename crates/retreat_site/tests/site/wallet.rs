//! Build step 4 against a real PostgreSQL (one throwaway cluster per test): the wallet page, the test
//! faucet (one claim per account per UTC day, atomic and idempotent under two claims at once), sign-in and
//! CSRF refusals, the database-enforced ledger rules (append-only, balanced transactions, test environment
//! only) and the integrity check, including corrupted states it must find.

use std::collections::BTreeMap;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use retreat_site::account_rules::{ERROR_CSRF_MISSING, ERROR_NOT_SIGNED_IN};
use retreat_site::app::{AppState, router};
use retreat_site::config::SiteConfig;
use retreat_site::database::{connect, run_migrations};
use retreat_site::ledger_rules::{
    ERROR_FAUCET_ALREADY_CLAIMED, ERROR_LEDGER_INCONSISTENT, FAUCET_AMOUNT, faucet_idempotency_key,
    unix_day,
};
use retreat_site::owner_commands::execute_owner_command;
use retreat_site::session_tokens::{CSRF_COOKIE, CSRF_HEADER};
use retreat_site::throwaway_postgres::ThrowawayPostgres;
use sqlx::PgPool;
use tower::ServiceExt;

struct Site {
    _postgres: ThrowawayPostgres,
    pool: PgPool,
    state: AppState,
    router: Router,
}

async fn start_site() -> Site {
    let postgres = tokio::task::spawn_blocking(ThrowawayPostgres::start)
        .await
        .unwrap()
        .expect("throwaway PostgreSQL");
    let pool = connect(&postgres.database_url()).await.expect("connect");
    run_migrations(&pool).await.expect("migrations");
    let state = AppState::new(SiteConfig::compiled().unwrap(), pool.clone());
    Site {
        _postgres: postgres,
        pool,
        router: router(state.clone()),
        state,
    }
}

struct Answer {
    status: StatusCode,
    location: Option<String>,
    body: String,
}

impl Answer {
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("not JSON: {}", self.body))
    }

    fn error_code(&self) -> String {
        self.json()["error"]["code"]
            .as_str()
            .unwrap_or("")
            .to_string()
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
        let location = response
            .headers()
            .get("location")
            .map(|value| value.to_str().unwrap().to_string());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        Answer {
            status,
            location,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        }
    }

    async fn get(&mut self, router: &Router, path: &str) -> Answer {
        self.send(router, Method::GET, path, &[], String::new())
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

    async fn command_without_csrf(&mut self, router: &Router, line: &str) -> Answer {
        self.csrf(router).await;
        let body = serde_json::json!({ "line": line }).to_string();
        self.send(
            router,
            Method::POST,
            "/api/v1/commands",
            &[("content-type", "application/json")],
            body,
        )
        .await
    }

    async fn post_form(&mut self, router: &Router, path: &str, csrf: Option<&str>) -> Answer {
        let body = match csrf {
            Some(token) => format!("csrf_token={token}"),
            None => String::new(),
        };
        self.send(
            router,
            Method::POST,
            path,
            &[("content-type", "application/x-www-form-urlencoded")],
            body,
        )
        .await
    }

    async fn sign_up(&mut self, router: &Router, email: &str) {
        let answer = self
            .command(
                router,
                &format!("site.account.signup {email} Player long-password-1"),
            )
            .await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    }
}

async fn account_id(pool: &PgPool, email: &str) -> i64 {
    sqlx::query_scalar("SELECT id FROM account WHERE email = $1")
        .bind(email)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn entry_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM ledger_entry")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn balance(pool: &PgPool, account: i64) -> i64 {
    sqlx::query_scalar(
        "SELECT COALESCE((SELECT balance FROM ledger_balance WHERE environment = 'test' AND account_id = $1), 0)",
    )
    .bind(account)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn ledger_check(site: &Site) -> Result<serde_json::Value, (String, String)> {
    execute_owner_command(&site.state, "site.owner.ledger_check")
        .await
        .map(|outcome| serde_json::to_value(outcome).unwrap())
        .map_err(|error| (error.code.to_string(), error.message))
}

/// Runs `sql` with triggers and foreign keys switched off (superuser `session_replication_role`), to
/// produce a corrupted ledger the site itself can never write.
async fn corrupt(pool: &PgPool, sql: &[&str]) {
    let mut connection = pool.acquire().await.unwrap();
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *connection)
        .await
        .unwrap();
    for statement in sql {
        sqlx::query(sqlx::AssertSqlSafe(statement.to_string()))
            .execute(&mut *connection)
            .await
            .unwrap_or_else(|error| panic!("{statement}: {error}"));
    }
    sqlx::query("SET session_replication_role = origin")
        .execute(&mut *connection)
        .await
        .unwrap();
}

#[tokio::test]
async fn the_wallet_and_the_faucet_need_a_signed_in_account() {
    let site = start_site().await;
    let mut browser = Browser::default();
    let answer = browser.command(&site.router, "site.wallet.open").await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    assert_eq!(answer.error_code(), ERROR_NOT_SIGNED_IN);
    let answer = browser.command(&site.router, "site.wallet.faucet").await;
    assert_eq!(answer.error_code(), ERROR_NOT_SIGNED_IN);
    let page = browser.get(&site.router, "/wallet").await;
    assert_eq!(page.status, StatusCode::UNAUTHORIZED);
    assert!(page.body.contains(ERROR_NOT_SIGNED_IN), "{}", page.body);
    let csrf = browser.csrf(&site.router).await;
    let form = browser
        .post_form(&site.router, "/wallet/faucet", Some(&csrf))
        .await;
    assert_eq!(form.status, StatusCode::UNAUTHORIZED);
    assert_eq!(entry_count(&site.pool).await, 0);
    // The header shows the wallet link only when signed in.
    let home = browser.get(&site.router, "/").await;
    assert!(!home.body.contains("data-command=\"site.wallet.open\""));
    browser.sign_up(&site.router, "a@example.com").await;
    let home = browser.get(&site.router, "/").await;
    assert!(
        home.body
            .contains("href=\"/wallet\" data-command=\"site.wallet.open\"")
    );
}

#[tokio::test]
async fn faucet_mints_once_per_day_and_the_wallet_shows_balance_and_history() {
    let site = start_site().await;
    let mut browser = Browser::default();
    browser.sign_up(&site.router, "a@example.com").await;
    let account = account_id(&site.pool, "a@example.com").await;

    let open = browser.command(&site.router, "site.wallet.open").await;
    assert_eq!(
        open.json(),
        serde_json::json!({"kind": "page", "path": "/wallet"})
    );
    let empty = browser.get(&site.router, "/wallet").await;
    assert_eq!(empty.status, StatusCode::OK);
    for text in [
        "data-wallet-balance=\"0\"",
        ">0 RET<",
        "data-test-balance-label>Test balance<",
        "data-ledger-empty",
        "data-faucet-state=\"available\"",
        "Claim 1,000 RET",
    ] {
        assert!(empty.body.contains(text), "{text} in {}", empty.body);
    }

    let claim = browser.command(&site.router, "site.wallet.faucet").await;
    assert_eq!(claim.status, StatusCode::OK, "{}", claim.body);
    assert_eq!(
        claim.json(),
        serde_json::json!({"kind": "page", "path": "/wallet"})
    );
    assert_eq!(balance(&site.pool, account).await, FAUCET_AMOUNT);
    let after = browser.get(&site.router, "/wallet").await;
    for text in [
        "data-wallet-balance=\"1000\"",
        ">1,000 RET<",
        "Test faucet",
        "+1,000 RET",
        "data-faucet-state=\"claimed\"",
        "Next claim in",
        "data-test-balance-label>Test balance<",
    ] {
        assert!(after.body.contains(text), "{text} in {}", after.body);
    }
    // Nothing implies real money.
    for forbidden in ["$", "€", "£", "USD", "Withdraw", "Cash out", "Buy RET"] {
        assert!(
            !after.body.contains(forbidden),
            "{forbidden} on the wallet page"
        );
    }

    let second = browser.command(&site.router, "site.wallet.faucet").await;
    assert_eq!(second.status, StatusCode::CONFLICT);
    assert_eq!(second.error_code(), ERROR_FAUCET_ALREADY_CLAIMED);
    assert!(second.body.contains("00:00 UTC"), "{}", second.body);
    assert_eq!(entry_count(&site.pool).await, 1);
    assert_eq!(balance(&site.pool, account).await, FAUCET_AMOUNT);

    // Another account has its own claim.
    let mut other = Browser::default();
    other.sign_up(&site.router, "b@example.com").await;
    let claim = other.command(&site.router, "site.wallet.faucet").await;
    assert_eq!(claim.status, StatusCode::OK, "{}", claim.body);
    let report = ledger_check(&site).await.expect("consistent");
    assert_eq!(report["report"]["total_supply"], 2 * FAUCET_AMOUNT);
    assert_eq!(report["report"]["total_test_mints"], 2 * FAUCET_AMOUNT);
    assert_eq!(report["report"]["accounts"], 2);
}

#[tokio::test]
async fn faucet_form_claims_then_shows_the_refusal_on_the_wallet() {
    let site = start_site().await;
    let mut browser = Browser::default();
    browser.sign_up(&site.router, "a@example.com").await;
    let csrf = browser.csrf(&site.router).await;
    let refused = browser
        .post_form(&site.router, "/wallet/faucet", None)
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert!(
        refused.body.contains(ERROR_CSRF_MISSING),
        "{}",
        refused.body
    );
    assert_eq!(entry_count(&site.pool).await, 0);

    let claimed = browser
        .post_form(&site.router, "/wallet/faucet", Some(&csrf))
        .await;
    assert_eq!(claimed.status, StatusCode::SEE_OTHER);
    assert_eq!(claimed.location.as_deref(), Some("/wallet"));
    let again = browser
        .post_form(&site.router, "/wallet/faucet", Some(&csrf))
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    assert!(
        again
            .body
            .contains("data-error-code=\"faucet_already_claimed\"")
    );
    assert!(again.body.contains("data-wallet-balance=\"1000\""));
    assert_eq!(entry_count(&site.pool).await, 1);
}

#[tokio::test]
async fn the_faucet_command_needs_the_csrf_token() {
    let site = start_site().await;
    let mut browser = Browser::default();
    browser.sign_up(&site.router, "a@example.com").await;
    let refused = browser
        .command_without_csrf(&site.router, "site.wallet.faucet")
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.error_code(), ERROR_CSRF_MISSING);
    assert_eq!(entry_count(&site.pool).await, 0);
}

#[tokio::test]
async fn two_claims_at_once_mint_exactly_once() {
    let site = start_site().await;
    for round in 0..5 {
        let email = format!("p{round}@example.com");
        let mut browser = Browser::default();
        browser.sign_up(&site.router, &email).await;
        let mut twin = browser.clone();
        let (first, second) = tokio::join!(
            browser.command(&site.router, "site.wallet.faucet"),
            twin.command(&site.router, "site.wallet.faucet")
        );
        let statuses = [first.status, second.status];
        assert!(
            statuses.contains(&StatusCode::OK) && statuses.contains(&StatusCode::CONFLICT),
            "round {round}: {} / {}",
            first.body,
            second.body
        );
        let account = account_id(&site.pool, &email).await;
        assert_eq!(
            balance(&site.pool, account).await,
            FAUCET_AMOUNT,
            "round {round}"
        );
    }
    assert_eq!(entry_count(&site.pool).await, 5);
    ledger_check(&site).await.expect("consistent");
}

#[tokio::test]
async fn a_claim_on_an_earlier_day_does_not_block_today() {
    let site = start_site().await;
    let mut browser = Browser::default();
    browser.sign_up(&site.router, "a@example.com").await;
    let account = account_id(&site.pool, "a@example.com").await;
    let now: i64 = sqlx::query_scalar("SELECT extract(epoch FROM now())::bigint")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    // Yesterday's claim, written exactly as the faucet writes it (one transaction, the day's key).
    let mut transaction = site.pool.begin().await.unwrap();
    let tx_id: i64 = sqlx::query_scalar(
        "INSERT INTO ledger_tx (environment, kind, idempotency_key) VALUES ('test', 'test_faucet', $1) RETURNING id",
    )
    .bind(faucet_idempotency_key(account, unix_day(now) - 1))
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO ledger_entry (tx_id, environment, account_id, delta, reason) VALUES ($1, 'test', $2, $3, 'test_faucet')",
    )
    .bind(tx_id)
    .bind(account)
    .bind(FAUCET_AMOUNT)
    .execute(&mut *transaction)
    .await
    .unwrap();
    transaction.commit().await.unwrap();
    let page = browser.get(&site.router, "/wallet").await;
    assert!(page.body.contains("data-faucet-state=\"available\""));
    let claim = browser.command(&site.router, "site.wallet.faucet").await;
    assert_eq!(claim.status, StatusCode::OK, "{}", claim.body);
    assert_eq!(balance(&site.pool, account).await, 2 * FAUCET_AMOUNT);
}

/// The error text of a statement the database must refuse.
async fn refused(pool: &PgPool, sql: &str) -> String {
    match sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(pool)
        .await
    {
        Ok(_) => panic!("the database accepted `{sql}`"),
        Err(error) => error.to_string(),
    }
}

/// The error text of a transaction (several statements) the database must refuse, at the latest at commit.
async fn refused_transaction(pool: &PgPool, statements: &[&str]) -> String {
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
        Ok(()) => panic!("the database committed {statements:?}"),
        Err(error) => error.to_string(),
    }
}

#[tokio::test]
async fn the_database_keeps_the_ledger_append_only_balanced_and_test_only() {
    let site = start_site().await;
    let mut browser = Browser::default();
    browser.sign_up(&site.router, "a@example.com").await;
    let mut other = Browser::default();
    other.sign_up(&site.router, "b@example.com").await;
    let a = account_id(&site.pool, "a@example.com").await;
    let b = account_id(&site.pool, "b@example.com").await;
    browser.command(&site.router, "site.wallet.faucet").await;
    let pool = &site.pool;

    for sql in [
        "UPDATE ledger_entry SET delta = delta + 1",
        "DELETE FROM ledger_entry",
        "TRUNCATE ledger_entry CASCADE",
        "UPDATE ledger_tx SET kind = 'trade'",
        "DELETE FROM ledger_tx",
        "UPDATE ledger_environment SET convertible = true",
    ] {
        let error = refused(pool, sql).await;
        assert!(error.contains("append-only"), "{sql}: {error}");
    }
    let error = refused(
        pool,
        "INSERT INTO ledger_environment (name, convertible) VALUES ('real', false)",
    )
    .await;
    assert!(error.contains("ledger_environment_only_test"), "{error}");
    let error = refused(
        pool,
        "INSERT INTO ledger_tx (environment, kind, idempotency_key) VALUES ('real', 'trade', 'x')",
    )
    .await;
    assert!(error.contains("foreign key"), "{error}");

    // A transfer that does not sum to zero, a mint outside the faucet, an empty transaction, a second
    // entry in a faucet transaction: refused at commit.
    let unbalanced = format!(
        "INSERT INTO ledger_entry (tx_id, environment, account_id, delta, reason) \
         SELECT max(id), 'test', {b}, 500, 'trade_sale' FROM ledger_tx"
    );
    let error = refused_transaction(
        pool,
        &[
            "INSERT INTO ledger_tx (environment, kind, idempotency_key) VALUES ('test', 'trade', 't1')",
            &unbalanced,
        ],
    )
    .await;
    assert!(error.contains("sums to 500, not 0"), "{error}");
    let minted = format!(
        "INSERT INTO ledger_entry (tx_id, environment, account_id, delta, reason) \
         SELECT max(id), 'test', {b}, 500, 'test_faucet' FROM ledger_tx"
    );
    let error = refused_transaction(
        pool,
        &[
            "INSERT INTO ledger_tx (environment, kind, idempotency_key) VALUES ('test', 'trade', 't2')",
            &minted,
        ],
    )
    .await;
    assert!(
        error.contains("only test_faucet transactions mint"),
        "{error}"
    );
    let error = refused_transaction(
        pool,
        &["INSERT INTO ledger_tx (environment, kind, idempotency_key) VALUES ('test', 'trade', 't3')"],
    )
    .await;
    assert!(error.contains("has no entries"), "{error}");
    let error = refused(
        pool,
        "INSERT INTO ledger_entry (tx_id, environment, account_id, delta, reason) VALUES (1, 'test', 1, 0, 'x')",
    )
    .await;
    assert!(error.contains("ledger_entry_delta_not_zero"), "{error}");

    // Step 6's buy with a later fee (zero-sum, three entries) fits the schema as it is.
    let mut transaction = pool.begin().await.unwrap();
    let tx_id: i64 = sqlx::query_scalar(
        "INSERT INTO ledger_tx (environment, kind, idempotency_key) VALUES ('test', 'trade', 'buy/1') RETURNING id",
    )
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    for (account, delta, reason) in [
        (a, -300, "trade_buy"),
        (b, 290, "trade_sale"),
        (b, 10, "trade_fee"),
    ] {
        sqlx::query(
            "INSERT INTO ledger_entry (tx_id, environment, account_id, delta, reason) VALUES ($1, 'test', $2, $3, $4)",
        )
        .bind(tx_id)
        .bind(account)
        .bind(delta)
        .bind(reason)
        .execute(&mut *transaction)
        .await
        .unwrap();
    }
    transaction.commit().await.unwrap();
    assert_eq!(balance(pool, a).await, FAUCET_AMOUNT - 300);
    assert_eq!(balance(pool, b).await, 300);
    let report = ledger_check(&site).await.expect("consistent");
    assert_eq!(report["report"]["total_supply"], FAUCET_AMOUNT);
}

#[tokio::test]
async fn the_integrity_check_finds_a_corrupted_ledger() {
    let site = start_site().await;
    let mut browser = Browser::default();
    browser.sign_up(&site.router, "a@example.com").await;
    let a = account_id(&site.pool, "a@example.com").await;
    browser.command(&site.router, "site.wallet.faucet").await;
    let report = ledger_check(&site).await.expect("consistent");
    assert_eq!(report["kind"], "ledger_checked");
    assert_eq!(report["report"]["findings"], serde_json::json!([]));

    // Supply created outside the faucet: an unbalanced entry the site could never write.
    corrupt(
        &site.pool,
        &[
            "INSERT INTO ledger_tx (environment, kind, idempotency_key) VALUES ('test', 'trade', 'forged')",
            &format!(
                "INSERT INTO ledger_entry (tx_id, environment, account_id, delta, reason) \
                 SELECT max(id), 'test', {a}, 500, 'trade_sale' FROM ledger_tx"
            ),
        ],
    )
    .await;
    let (code, message) = ledger_check(&site).await.expect_err("inconsistent");
    assert_eq!(code, ERROR_LEDGER_INCONSISTENT);
    assert!(
        message.contains("total supply 1500 differs from total test mints 1000"),
        "{message}"
    );
    assert!(message.contains("sums to 500, not 0"), "{message}");

    // A balance view that no longer matches the entries.
    corrupt(
        &site.pool,
        &["CREATE OR REPLACE VIEW ledger_balance AS \
           SELECT environment, account_id, (SUM(delta) + 1)::bigint AS balance, count(*)::bigint AS entries \
           FROM ledger_entry GROUP BY environment, account_id"],
    )
    .await;
    let (_, message) = ledger_check(&site).await.expect_err("inconsistent");
    assert!(
        message.contains(&format!(
            "account {a}: the entries sum to 1500 but the balance view shows 1501"
        )),
        "{message}"
    );
}
