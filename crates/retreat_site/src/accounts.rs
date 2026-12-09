//! Accounts and sessions against PostgreSQL (build step 2): sign up, sign in, sign out, and "who is
//! signed in". The pure rules are in `account_rules`, `password_hashing`, `session_tokens` and
//! `rate_limit`; this module applies them. Forms (`app`) and commands (`app::execute_command`) both call
//! these functions, so a page and a script always take the same path.

use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, Row, Transaction};

use crate::account_rules::{
    ERROR_EMAIL_TAKEN, database_error, too_many_attempts_error, validate_display_name,
    validate_email, validate_new_password, wrong_credentials_error,
};
use crate::commands::CommandError;
use crate::password_hashing::{StoredPassword, hash_password, verify_password};
use crate::rate_limit::{AccountRateLimits, lock};
use crate::session_tokens::{
    SESSION_LIFETIME_SECS, is_well_formed_token, new_random_token, session_is_active, token_sha256,
};

/// What pages and commands show about the signed-in account. Never the password or session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSummary {
    pub display_name: String,
    pub email: String,
}

/// A session just created: the raw token goes into the cookie, never into the database.
#[derive(Debug, Clone)]
pub struct NewSession {
    pub token: String,
    pub account: AccountSummary,
}

/// Sign-up input as typed (validated here).
#[derive(Debug, Clone)]
pub struct SignUpInput<'a> {
    pub email: &'a str,
    pub display_name: &'a str,
    pub password: &'a str,
}

/// Creates an account and signs it in. Refusals: invalid input, `too_many_attempts` (per IP and per email),
/// `email_taken` (the email already has an account; no second account is ever made).
pub async fn sign_up(
    pool: &PgPool,
    limits: &AccountRateLimits,
    client_ip: &str,
    input: SignUpInput<'_>,
) -> Result<NewSession, CommandError> {
    let email = validate_email(input.email)?;
    let display_name = validate_display_name(input.display_name)?;
    validate_new_password(input.password)?;
    let now = limits.now_secs();
    lock(&limits.signup_per_ip)
        .check_and_record(client_ip, now)
        .map_err(|retry| too_many_attempts_error("sign-up", retry))?;
    lock(&limits.signup_per_email)
        .check_and_record(&email, now)
        .map_err(|retry| too_many_attempts_error("sign-up", retry))?;

    let password = input.password.to_string();
    let stored = tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|error| database_error("hashing the password", error))?
        .map_err(|error| database_error("hashing the password", error))?;

    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| database_error("starting the sign-up", error))?;
    let inserted: Option<i64> = sqlx::query_scalar(
        "INSERT INTO account (display_name, email) VALUES ($1, $2) \
         ON CONFLICT (email) DO NOTHING RETURNING id",
    )
    .bind(&display_name)
    .bind(&email)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|error| database_error("creating the account", error))?;
    let Some(account_id) = inserted else {
        return Err(CommandError {
            code: ERROR_EMAIL_TAKEN,
            message: format!(
                "an account with the email `{email}` already exists; sign in instead, or sign up with another email"
            ),
        });
    };
    sqlx::query(
        "INSERT INTO account_password (account_id, algorithm, memory_kib, iterations, parallelism, salt, hash) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(account_id)
    .bind(&stored.algorithm)
    .bind(stored.memory_kib as i32)
    .bind(stored.iterations as i32)
    .bind(stored.parallelism as i32)
    .bind(&stored.salt)
    .bind(&stored.hash)
    .execute(&mut *transaction)
    .await
    .map_err(|error| database_error("storing the password", error))?;
    let token = create_session(&mut transaction, account_id).await?;
    transaction
        .commit()
        .await
        .map_err(|error| database_error("finishing the sign-up", error))?;
    Ok(NewSession {
        token,
        account: AccountSummary {
            display_name,
            email,
        },
    })
}

/// A fixed hash verified when the email has no account, so a missing account costs the same time as a
/// wrong password (no account discovery by timing).
fn timing_dummy_password() -> StoredPassword {
    use crate::password_hashing::{
        ARGON2_ITERATIONS, ARGON2_MEMORY_KIB, ARGON2_PARALLELISM, PASSWORD_ALGORITHM,
    };
    StoredPassword {
        algorithm: PASSWORD_ALGORITHM.to_string(),
        memory_kib: ARGON2_MEMORY_KIB,
        iterations: ARGON2_ITERATIONS,
        parallelism: ARGON2_PARALLELISM,
        salt: vec![0u8; 16],
        hash: vec![0u8; 32],
    }
}

/// Signs in with email and password and creates a new session. `previous_token` (the browser's current
/// session cookie, if any) is deleted on success so one browser holds one session. Refusals:
/// `too_many_attempts` (per IP, any result; per account, failed attempts), `wrong_credentials` (the same for
/// an unknown email and a wrong password).
pub async fn log_in(
    pool: &PgPool,
    limits: &AccountRateLimits,
    client_ip: &str,
    email: &str,
    password: &str,
    previous_token: Option<&str>,
) -> Result<NewSession, CommandError> {
    let email = validate_email(email)?;
    let now = limits.now_secs();
    lock(&limits.login_per_ip)
        .check_and_record(client_ip, now)
        .map_err(|retry| too_many_attempts_error("sign-in", retry))?;
    lock(&limits.login_failures_per_account)
        .check(&email, now)
        .map_err(|retry| too_many_attempts_error("sign-in", retry))?;

    let row = sqlx::query(
        "SELECT a.id, a.display_name, p.algorithm, p.memory_kib, p.iterations, p.parallelism, p.salt, p.hash \
         FROM account a JOIN account_password p ON p.account_id = a.id WHERE a.email = $1",
    )
    .bind(&email)
    .fetch_optional(pool)
    .await
    .map_err(|error| database_error("reading the account", error))?;
    let (account, stored) = match &row {
        Some(row) => (
            Some((row.get::<i64, _>(0), row.get::<String, _>(1))),
            StoredPassword {
                algorithm: row.get(2),
                memory_kib: row.get::<i32, _>(3) as u32,
                iterations: row.get::<i32, _>(4) as u32,
                parallelism: row.get::<i32, _>(5) as u32,
                salt: row.get(6),
                hash: row.get(7),
            },
        ),
        None => (None, timing_dummy_password()),
    };
    let candidate = password.to_string();
    let matches = tokio::task::spawn_blocking(move || verify_password(&candidate, &stored))
        .await
        .map_err(|error| database_error("checking the password", error))?
        .map_err(|error| database_error("checking the password", error))?;
    let Some((account_id, display_name)) = account.filter(|_| matches) else {
        lock(&limits.login_failures_per_account).record(&email, now);
        return Err(wrong_credentials_error());
    };

    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| database_error("starting the sign-in", error))?;
    if let Some(previous) = previous_token {
        delete_session(&mut transaction, previous).await?;
    }
    sqlx::query("DELETE FROM account_session WHERE account_id = $1 AND expires_at <= now()")
        .bind(account_id)
        .execute(&mut *transaction)
        .await
        .map_err(|error| database_error("removing expired sessions", error))?;
    let token = create_session(&mut transaction, account_id).await?;
    transaction
        .commit()
        .await
        .map_err(|error| database_error("finishing the sign-in", error))?;
    Ok(NewSession {
        token,
        account: AccountSummary {
            display_name,
            email,
        },
    })
}

/// Signs out: deletes the session of `token`. Idempotent: no session, an unknown or an expired one all
/// succeed, because the result (no session) is the same.
pub async fn log_out(pool: &PgPool, token: Option<&str>) -> Result<(), CommandError> {
    let Some(token) = token else {
        return Ok(());
    };
    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| database_error("starting the sign-out", error))?;
    delete_session(&mut transaction, token).await?;
    transaction
        .commit()
        .await
        .map_err(|error| database_error("finishing the sign-out", error))
}

/// A signed-in account: its id (never shown to players or games) and what pages show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedInAccount {
    pub id: i64,
    pub summary: AccountSummary,
}

/// The account of a session token, or `None` when the token is missing, malformed, unknown or expired.
/// A malformed token never reaches the database.
pub async fn account_of_session(
    pool: &PgPool,
    token: Option<&str>,
) -> Result<Option<AccountSummary>, CommandError> {
    Ok(signed_in_account(pool, token)
        .await?
        .map(|account| account.summary))
}

/// Like `account_of_session`, with the account id (for actions such as issuing a play token).
pub async fn signed_in_account(
    pool: &PgPool,
    token: Option<&str>,
) -> Result<Option<SignedInAccount>, CommandError> {
    let Some(token) = token.filter(|token| is_well_formed_token(token)) else {
        return Ok(None);
    };
    let row = sqlx::query(
        "SELECT a.id, a.display_name, a.email,                 extract(epoch FROM s.expires_at)::bigint, extract(epoch FROM now())::bigint          FROM account_session s JOIN account a ON a.id = s.account_id WHERE s.token_sha256 = $1",
    )
    .bind(token_sha256(token))
    .fetch_optional(pool)
    .await
    .map_err(|error| database_error("reading the session", error))?;
    Ok(row.and_then(|row| {
        let expires_at: i64 = row.get(3);
        let now: i64 = row.get(4);
        session_is_active(expires_at, now).then(|| SignedInAccount {
            id: row.get(0),
            summary: AccountSummary {
                display_name: row.get(1),
                email: row.get(2),
            },
        })
    }))
}

async fn create_session(
    transaction: &mut Transaction<'_, Postgres>,
    account_id: i64,
) -> Result<String, CommandError> {
    let token = new_random_token().map_err(|error| database_error("making a session", error))?;
    sqlx::query(
        "INSERT INTO account_session (account_id, token_sha256, expires_at) \
         VALUES ($1, $2, now() + make_interval(secs => $3))",
    )
    .bind(account_id)
    .bind(token_sha256(&token))
    .bind(SESSION_LIFETIME_SECS as f64)
    .execute(&mut **transaction)
    .await
    .map_err(|error| database_error("creating the session", error))?;
    Ok(token)
}

async fn delete_session(
    transaction: &mut Transaction<'_, Postgres>,
    token: &str,
) -> Result<(), CommandError> {
    if !is_well_formed_token(token) {
        return Ok(());
    }
    sqlx::query("DELETE FROM account_session WHERE token_sha256 = $1")
        .bind(token_sha256(token))
        .execute(&mut **transaction)
        .await
        .map_err(|error| database_error("deleting the session", error))?;
    Ok(())
}
