//! Build step 2: accounts and sessions against a real PostgreSQL (one throwaway cluster per test).
//! A `TestBrowser` keeps cookies like a browser, so every test goes through the real CSRF and session path.

use std::collections::BTreeMap;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use retreat_site::account_rules::{
    ERROR_CSRF_MISMATCH, ERROR_CSRF_MISSING, ERROR_EMAIL_TAKEN, ERROR_INVALID_PASSWORD,
    ERROR_NOT_SIGNED_IN, ERROR_TOO_MANY_ATTEMPTS, ERROR_WRONG_CREDENTIALS,
};
use retreat_site::app::{AppState, router};
use retreat_site::config::SiteConfig;
use retreat_site::database::{connect, run_migrations};
use retreat_site::rate_limit::LOGIN_FAILURES_PER_ACCOUNT;
use retreat_site::session_tokens::{CSRF_COOKIE, CSRF_HEADER, SESSION_COOKIE};
use retreat_site::throwaway_postgres::ThrowawayPostgres;
use sqlx::PgPool;
use tower::ServiceExt;

struct Site {
    _postgres: ThrowawayPostgres,
    pool: PgPool,
    router: Router,
}

async fn start_site() -> Site {
    let postgres = tokio::task::spawn_blocking(ThrowawayPostgres::start)
        .await
        .unwrap()
        .expect("throwaway PostgreSQL");
    let pool = connect(&postgres.database_url()).await.expect("connect");
    run_migrations(&pool).await.expect("migrations");
    let router = router(AppState::new(SiteConfig::compiled().unwrap(), pool.clone()));
    Site {
        _postgres: postgres,
        pool,
        router,
    }
}

/// A cookie jar plus helpers, like one browser.
#[derive(Default, Clone)]
struct TestBrowser {
    cookies: BTreeMap<String, String>,
}

struct Answer {
    status: StatusCode,
    location: Option<String>,
    body: String,
}

impl TestBrowser {
    async fn request(
        &mut self,
        router: &Router,
        method: Method,
        path: &str,
        content_type: Option<&str>,
        body: String,
        csrf_header: Option<&str>,
    ) -> Answer {
        let mut request = Request::builder().method(method).uri(path);
        if !self.cookies.is_empty() {
            let header: Vec<String> = self
                .cookies
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect();
            request = request.header("cookie", header.join("; "));
        }
        if let Some(content_type) = content_type {
            request = request.header("content-type", content_type);
        }
        if let Some(token) = csrf_header {
            request = request.header(CSRF_HEADER, token);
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
        self.request(router, Method::GET, path, None, String::new(), None)
            .await
    }

    fn csrf(&self) -> String {
        self.cookies.get(CSRF_COOKIE).cloned().unwrap_or_default()
    }

    /// Runs a command with this browser's CSRF token (fetching it first if needed).
    async fn command(&mut self, router: &Router, line: &str) -> (StatusCode, serde_json::Value) {
        if !self.cookies.contains_key(CSRF_COOKIE) {
            self.get(router, "/api/v1/session").await;
        }
        let token = self.csrf();
        self.command_with_header(router, line, Some(&token)).await
    }

    async fn command_with_header(
        &mut self,
        router: &Router,
        line: &str,
        header: Option<&str>,
    ) -> (StatusCode, serde_json::Value) {
        let body = serde_json::json!({ "line": line }).to_string();
        let answer = self
            .request(
                router,
                Method::POST,
                "/api/v1/commands",
                Some("application/json"),
                body,
                header,
            )
            .await;
        let json = serde_json::from_str(&answer.body)
            .unwrap_or_else(|_| panic!("not JSON: {}", answer.body));
        (answer.status, json)
    }

    async fn post_form(&mut self, router: &Router, path: &str, fields: &[(&str, &str)]) -> Answer {
        let body = fields
            .iter()
            .map(|(name, value)| format!("{name}={}", form_encode(value)))
            .collect::<Vec<_>>()
            .join("&");
        self.request(
            router,
            Method::POST,
            path,
            Some("application/x-www-form-urlencoded"),
            body,
            None,
        )
        .await
    }
}

fn form_encode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                (byte as char).to_string()
            }
            b' ' => "+".to_string(),
            other => format!("%{other:02X}"),
        })
        .collect()
}

async fn account_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM account")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_up_sign_out_sign_in_through_commands() {
    let site = start_site().await;
    let router = &site.router;
    let mut browser = TestBrowser::default();

    let (status, outcome) = browser
        .command(
            router,
            "site.account.signup ada@example.com Ada long-password-1",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{outcome}");
    assert_eq!(outcome, serde_json::json!({"kind": "page", "path": "/"}));
    assert!(browser.cookies.contains_key(SESSION_COOKIE));

    let (status, outcome) = browser.command(router, "site.account.whoami").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(outcome["account"]["display_name"], "Ada");
    assert_eq!(outcome["account"]["email"], "ada@example.com");
    let home = browser.get(router, "/").await;
    assert!(
        home.body.contains("data-account-display-name>Ada<"),
        "{}",
        home.body
    );
    assert!(home.body.contains("data-command=\"site.account.logout\""));

    let (status, _) = browser.command(router, "site.account.logout").await;
    assert_eq!(status, StatusCode::OK);
    assert!(!browser.cookies.contains_key(SESSION_COOKIE));
    let (status, error) = browser.command(router, "site.account.whoami").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(error["error"]["code"], ERROR_NOT_SIGNED_IN);
    let home = browser.get(router, "/").await;
    assert!(home.body.contains("data-command=\"site.signup_page.open\""));
    let (status, _) = browser.command(router, "site.account.logout").await;
    assert_eq!(status, StatusCode::OK, "signing out twice is harmless");

    let (status, error) = browser
        .command(router, "site.account.login ada@example.com wrong-password")
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(error["error"]["code"], ERROR_WRONG_CREDENTIALS);
    let (status, unknown) = browser
        .command(
            router,
            "site.account.login nobody@example.com wrong-password",
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        unknown, error,
        "unknown email and wrong password answer the same"
    );

    let (status, _) = browser
        .command(router, "site.account.login ADA@Example.com long-password-1")
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, outcome) = browser.command(router, "site.account.whoami").await;
    assert_eq!(outcome["account"]["display_name"], "Ada");
}

#[tokio::test(flavor = "multi_thread")]
async fn duplicate_email_never_makes_a_second_account() {
    let site = start_site().await;
    let router = &site.router;
    let mut first = TestBrowser::default();
    let (status, _) = first
        .command(
            router,
            "site.account.signup ada@example.com Ada long-password-1",
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let mut second = TestBrowser::default();
    let (status, error) = second
        .command(
            router,
            "site.account.signup Ada@EXAMPLE.com Other other-password-2",
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["error"]["code"], ERROR_EMAIL_TAKEN);
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("sign in instead")
    );
    assert!(!second.cookies.contains_key(SESSION_COOKIE));

    // Two sign-ups of one new email at the same time: exactly one account.
    let mut racers = Vec::new();
    for index in 0..2 {
        let router = router.clone();
        racers.push(tokio::spawn(async move {
            let mut browser = TestBrowser::default();
            browser
                .command(
                    &router,
                    &format!(
                        "site.account.signup race@example.com Racer{index} long-password-{index}"
                    ),
                )
                .await
                .0
        }));
    }
    let mut statuses = Vec::new();
    for racer in racers {
        statuses.push(racer.await.unwrap());
    }
    statuses.sort();
    assert_eq!(statuses, vec![StatusCode::OK, StatusCode::CONFLICT]);
    assert_eq!(account_count(&site.pool).await, 2);

    let (status, error) = second
        .command(router, "site.account.signup bob@example.com Bob short")
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["error"]["code"], ERROR_INVALID_PASSWORD);
}

#[tokio::test(flavor = "multi_thread")]
async fn state_changing_requests_need_the_csrf_token() {
    let site = start_site().await;
    let router = &site.router;
    let mut browser = TestBrowser::default();

    // No CSRF cookie yet: refused even with a made-up header.
    let fake = "a".repeat(64);
    let (status, error) = browser
        .command_with_header(
            router,
            "site.account.signup a@example.com Ada long-password-1",
            Some(&fake),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(error["error"]["code"], ERROR_CSRF_MISSING);
    assert!(
        browser.cookies.contains_key(CSRF_COOKIE),
        "the answer gives a CSRF cookie"
    );

    let (status, error) = browser
        .command_with_header(
            router,
            "site.account.signup a@example.com Ada long-password-1",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(error["error"]["code"], ERROR_CSRF_MISSING);
    let (status, error) = browser
        .command_with_header(
            router,
            "site.account.signup a@example.com Ada long-password-1",
            Some(&fake),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(error["error"]["code"], ERROR_CSRF_MISMATCH);
    assert_eq!(account_count(&site.pool).await, 0);

    // Reading commands need no token.
    let (status, _) = browser
        .command_with_header(router, "site.home.open", None)
        .await;
    assert_eq!(status, StatusCode::OK);

    // Forms: a missing token is refused with a page that names the code.
    let refused = browser
        .post_form(
            router,
            "/signup",
            &[
                ("email", "a@example.com"),
                ("display_name", "Ada"),
                ("password", "long-password-1"),
            ],
        )
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert!(
        refused.body.contains(ERROR_CSRF_MISSING),
        "{}",
        refused.body
    );
    assert_eq!(account_count(&site.pool).await, 0);

    // The session endpoint gives agents the token.
    let session = browser.get(router, "/api/v1/session").await;
    let info: serde_json::Value = serde_json::from_str(&session.body).unwrap();
    assert_eq!(info["csrf_token"], browser.csrf());
    assert_eq!(info["account"], serde_json::Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn forms_sign_up_sign_out_and_sign_in() {
    let site = start_site().await;
    let router = &site.router;
    let mut browser = TestBrowser::default();

    let page = browser.get(router, "/signup").await;
    assert_eq!(page.status, StatusCode::OK);
    let token = browser.csrf();
    assert!(
        page.body.contains(&format!("value=\"{token}\"")),
        "the form carries the CSRF token"
    );

    let refused = browser
        .post_form(
            router,
            "/signup",
            &[
                ("csrf_token", &token),
                ("email", "ada@example.com"),
                ("display_name", "Ada Lovelace"),
                ("password", "short"),
            ],
        )
        .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert!(refused.body.contains(ERROR_INVALID_PASSWORD));
    assert!(
        refused.body.contains("value=\"ada@example.com\""),
        "keeps the email"
    );
    assert!(
        !refused.body.contains("value=\"short\""),
        "never echoes the password"
    );

    let created = browser
        .post_form(
            router,
            "/signup",
            &[
                ("csrf_token", &token),
                ("email", "ada@example.com"),
                ("display_name", "Ada Lovelace"),
                ("password", "long-password-1"),
            ],
        )
        .await;
    assert_eq!(created.status, StatusCode::SEE_OTHER);
    assert_eq!(created.location.as_deref(), Some("/"));
    let home = browser.get(router, "/").await;
    assert!(
        home.body
            .contains("data-account-display-name>Ada Lovelace<")
    );

    let signed_out = browser
        .post_form(router, "/logout", &[("csrf_token", &token)])
        .await;
    assert_eq!(signed_out.status, StatusCode::SEE_OTHER);
    assert!(!browser.cookies.contains_key(SESSION_COOKIE));

    let wrong = browser
        .post_form(
            router,
            "/login",
            &[
                ("csrf_token", &token),
                ("email", "ada@example.com"),
                ("password", "nope-nope-nope"),
            ],
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert!(wrong.body.contains(ERROR_WRONG_CREDENTIALS));

    let signed_in = browser
        .post_form(
            router,
            "/login",
            &[
                ("csrf_token", &token),
                ("email", "ada@example.com"),
                ("password", "long-password-1"),
            ],
        )
        .await;
    assert_eq!(signed_in.status, StatusCode::SEE_OTHER);
    let home = browser.get(router, "/").await;
    assert!(
        home.body
            .contains("data-account-display-name>Ada Lovelace<")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_sign_ins_are_rate_limited_per_account() {
    let site = start_site().await;
    let router = &site.router;
    let mut browser = TestBrowser::default();
    browser
        .command(
            router,
            "site.account.signup ada@example.com Ada long-password-1",
        )
        .await;
    browser
        .command(
            router,
            "site.account.signup bob@example.com Bob long-password-2",
        )
        .await;

    for _ in 0..LOGIN_FAILURES_PER_ACCOUNT.max_events {
        let (status, _) = browser
            .command(router, "site.account.login ada@example.com wrong-password")
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, error) = browser
        .command(router, "site.account.login ada@example.com long-password-1")
        .await;
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "even the right password waits"
    );
    assert_eq!(error["error"]["code"], ERROR_TOO_MANY_ATTEMPTS);
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("seconds")
    );

    let (status, _) = browser
        .command(router, "site.account.login bob@example.com long-password-2")
        .await;
    assert_eq!(status, StatusCode::OK, "another account is not affected");
}

#[tokio::test(flavor = "multi_thread")]
async fn secrets_are_stored_hashed_and_expired_sessions_sign_out() {
    let site = start_site().await;
    let router = &site.router;
    let mut browser = TestBrowser::default();
    browser
        .command(
            router,
            "site.account.signup ada@example.com Ada long-password-1",
        )
        .await;
    let token = browser.cookies[SESSION_COOKIE].clone();

    let (algorithm, hash): (String, Vec<u8>) =
        sqlx::query_as("SELECT algorithm, hash FROM account_password")
            .fetch_one(&site.pool)
            .await
            .unwrap();
    assert_eq!(algorithm, "argon2id-v19");
    assert_eq!(hash.len(), 32);
    assert!(!String::from_utf8_lossy(&hash).contains("long-password-1"));
    let stored_token: Vec<u8> = sqlx::query_scalar("SELECT token_sha256 FROM account_session")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    assert_ne!(
        stored_token,
        token.as_bytes(),
        "only the token's hash is stored"
    );

    sqlx::query("UPDATE account_session SET expires_at = now() - interval '1 second'")
        .execute(&site.pool)
        .await
        .unwrap();
    let (status, error) = browser.command(router, "site.account.whoami").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(error["error"]["code"], ERROR_NOT_SIGNED_IN);
    let home = browser.get(router, "/").await;
    assert!(home.body.contains("data-command=\"site.signup_page.open\""));
}
