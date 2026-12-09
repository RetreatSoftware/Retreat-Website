//! The ledger and wallet against PostgreSQL (build step 4): claiming the test faucet, reading a wallet
//! (balance from the derived view `ledger_balance`, recent history, faucet window) and the integrity check.
//! Pure rules: `ledger_rules`. Schema and database-enforced invariants: migration
//! `20261209000004_ledger.sql`.
//!
//! Every write is one transaction keyed by an idempotency key that the database keeps unique per
//! environment, so a retried or concurrent write never applies twice. Later economic writes (step 6 buy,
//! fees) follow the same shape: insert the `ledger_tx` with its key `ON CONFLICT DO NOTHING`, then its
//! entries, in one transaction. A write that spends must first lock the spender's `account` row
//! (`SELECT ... FOR UPDATE`) and then sum its entries, so two spends at once cannot both see the old balance.

use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};

use crate::account_rules::database_error;
use crate::commands::CommandError;
use crate::ledger_rules::{
    EntryFact, FAUCET_AMOUNT, FaucetStatus, IntegrityReport, LedgerSnapshot, REASON_TEST_FAUCET,
    TEST_ENVIRONMENT, TxFact, WALLET_HISTORY_LIMIT, check_ledger_integrity,
    faucet_already_claimed_error, faucet_idempotency_key, faucet_status, ledger_inconsistent_error,
    unix_day,
};

/// How often `retreat_site serve` runs the integrity check in the background.
pub const LEDGER_CHECK_INTERVAL_SECS: u64 = 3600;

/// A faucet claim that minted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FaucetClaimed {
    pub tx_id: i64,
    pub amount: i64,
    /// The balance right after the claim.
    pub balance: i64,
}

/// Claims the test faucet for `account_id`: one transaction with the key of today's UTC day (database
/// clock), one `test_faucet` entry of `FAUCET_AMOUNT`. A second claim on the same day, retried or at the
/// same time, finds the key taken and is refused with `faucet_already_claimed`; nothing is minted twice.
pub async fn claim_test_faucet(
    pool: &PgPool,
    account_id: i64,
) -> Result<FaucetClaimed, CommandError> {
    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| database_error("starting the faucet claim", error))?;
    let now: i64 = sqlx::query_scalar("SELECT extract(epoch FROM now())::bigint")
        .fetch_one(&mut *transaction)
        .await
        .map_err(|error| database_error("reading the clock", error))?;
    let key = faucet_idempotency_key(account_id, unix_day(now));
    let tx_id: Option<i64> = sqlx::query_scalar(
        "INSERT INTO ledger_tx (environment, kind, idempotency_key) VALUES ($1, $2, $3) \
         ON CONFLICT ON CONSTRAINT ledger_tx_idempotency_unique DO NOTHING RETURNING id",
    )
    .bind(TEST_ENVIRONMENT)
    .bind(REASON_TEST_FAUCET)
    .bind(&key)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|error| database_error("recording the faucet claim", error))?;
    let Some(tx_id) = tx_id else {
        // Nothing was written; dropping the transaction rolls it back.
        let FaucetStatus::ClaimedToday { seconds_until_next } = faucet_status(true, now) else {
            unreachable!("faucet_status(true, _) is always ClaimedToday");
        };
        return Err(faucet_already_claimed_error(seconds_until_next));
    };
    sqlx::query(
        "INSERT INTO ledger_entry (tx_id, environment, account_id, delta, reason) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(tx_id)
    .bind(TEST_ENVIRONMENT)
    .bind(account_id)
    .bind(FAUCET_AMOUNT)
    .bind(REASON_TEST_FAUCET)
    .execute(&mut *transaction)
    .await
    .map_err(|error| database_error("minting the faucet amount", error))?;
    let balance = balance_in(&mut transaction, account_id).await?;
    transaction
        .commit()
        .await
        .map_err(|error| database_error("finishing the faucet claim", error))?;
    Ok(FaucetClaimed {
        tx_id,
        amount: FAUCET_AMOUNT,
        balance,
    })
}

/// An account's balance in the test environment, from the derived view (0 without entries). Inside a
/// transaction it sees that transaction's own entries (the step 6 buy reads it under the buyer's lock).
pub(crate) async fn balance_in(
    executor: &mut sqlx::PgConnection,
    account_id: i64,
) -> Result<i64, CommandError> {
    let balance: Option<i64> = sqlx::query_scalar(
        "SELECT balance FROM ledger_balance WHERE environment = $1 AND account_id = $2",
    )
    .bind(TEST_ENVIRONMENT)
    .bind(account_id)
    .fetch_optional(executor)
    .await
    .map_err(|error| database_error("reading the balance", error))?;
    Ok(balance.unwrap_or(0))
}

/// An account's test balance (the marketplace page shows the viewer's).
pub async fn load_balance(pool: &PgPool, account_id: i64) -> Result<i64, CommandError> {
    let mut connection = pool
        .acquire()
        .await
        .map_err(|error| database_error("reading the balance", error))?;
    balance_in(&mut connection, account_id).await
}

/// One line of the wallet's history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalletEntry {
    pub entry_id: i64,
    pub tx_id: i64,
    pub delta: i64,
    pub reason: String,
    /// `YYYY-MM-DD HH:MM` in UTC.
    pub created_utc: String,
}

/// What the wallet page shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalletView {
    pub balance: i64,
    /// Every entry of the account; `history` holds the newest `WALLET_HISTORY_LIMIT`.
    pub entry_count: i64,
    pub history: Vec<WalletEntry>,
    pub faucet: FaucetStatus,
}

/// Reads an account's wallet: balance, newest entries first, and whether the faucet is open today.
pub async fn load_wallet(pool: &PgPool, account_id: i64) -> Result<WalletView, CommandError> {
    let mut connection = pool
        .acquire()
        .await
        .map_err(|error| database_error("opening the wallet", error))?;
    let now: i64 = sqlx::query_scalar("SELECT extract(epoch FROM now())::bigint")
        .fetch_one(&mut *connection)
        .await
        .map_err(|error| database_error("reading the clock", error))?;
    let balance = balance_in(&mut connection, account_id).await?;
    let entry_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM ledger_entry WHERE environment = $1 AND account_id = $2",
    )
    .bind(TEST_ENVIRONMENT)
    .bind(account_id)
    .fetch_one(&mut *connection)
    .await
    .map_err(|error| database_error("counting the wallet history", error))?;
    let rows = sqlx::query(
        "SELECT id, tx_id, delta, reason, to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') \
         FROM ledger_entry WHERE environment = $1 AND account_id = $2 ORDER BY id DESC LIMIT $3",
    )
    .bind(TEST_ENVIRONMENT)
    .bind(account_id)
    .bind(WALLET_HISTORY_LIMIT)
    .fetch_all(&mut *connection)
    .await
    .map_err(|error| database_error("reading the wallet history", error))?;
    let history = rows
        .into_iter()
        .map(|row| WalletEntry {
            entry_id: row.get(0),
            tx_id: row.get(1),
            delta: row.get(2),
            reason: row.get(3),
            created_utc: row.get(4),
        })
        .collect();
    let claimed_today: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM ledger_tx WHERE environment = $1 AND idempotency_key = $2)",
    )
    .bind(TEST_ENVIRONMENT)
    .bind(faucet_idempotency_key(account_id, unix_day(now)))
    .fetch_one(&mut *connection)
    .await
    .map_err(|error| database_error("reading the faucet window", error))?;
    Ok(WalletView {
        balance,
        entry_count,
        history,
        faucet: faucet_status(claimed_today, now),
    })
}

/// Reads the whole test ledger and runs the integrity check on it. Reads everything in one
/// `REPEATABLE READ` transaction so the entries and the view are one moment. (Fine while the test ledger
/// is small; move the sums into SQL when it is not.)
pub async fn check_ledger(pool: &PgPool) -> Result<IntegrityReport, CommandError> {
    let mut transaction = pool
        .begin()
        .await
        .map_err(|error| database_error("starting the ledger check", error))?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *transaction)
        .await
        .map_err(|error| database_error("starting the ledger check", error))?;
    let transactions = sqlx::query(
        "SELECT id, kind, idempotency_key FROM ledger_tx WHERE environment = $1 ORDER BY id",
    )
    .bind(TEST_ENVIRONMENT)
    .fetch_all(&mut *transaction)
    .await
    .map_err(|error| database_error("reading the ledger transactions", error))?
    .into_iter()
    .map(|row| TxFact {
        id: row.get(0),
        kind: row.get(1),
        idempotency_key: row.get(2),
    })
    .collect();
    let entries = sqlx::query(
        "SELECT tx_id, account_id, delta, reason FROM ledger_entry WHERE environment = $1 ORDER BY id",
    )
    .bind(TEST_ENVIRONMENT)
    .fetch_all(&mut *transaction)
    .await
    .map_err(|error| database_error("reading the ledger entries", error))?
    .into_iter()
    .map(|row| EntryFact {
        tx_id: row.get(0),
        account_id: row.get(1),
        delta: row.get(2),
        reason: row.get(3),
    })
    .collect();
    let balance_view = sqlx::query(
        "SELECT account_id, balance FROM ledger_balance WHERE environment = $1 ORDER BY account_id",
    )
    .bind(TEST_ENVIRONMENT)
    .fetch_all(&mut *transaction)
    .await
    .map_err(|error| database_error("reading the balance view", error))?
    .into_iter()
    .map(|row| (row.get(0), row.get(1)))
    .collect();
    transaction
        .commit()
        .await
        .map_err(|error| database_error("finishing the ledger check", error))?;
    Ok(check_ledger_integrity(
        TEST_ENVIRONMENT,
        &LedgerSnapshot {
            transactions,
            entries,
            balance_view,
        },
    ))
}

/// `site.owner.ledger_check`: the report when consistent, `ledger_inconsistent` listing every finding
/// otherwise.
pub async fn run_ledger_check(pool: &PgPool) -> Result<IntegrityReport, CommandError> {
    let report = check_ledger(pool).await?;
    if report.is_consistent() {
        Ok(report)
    } else {
        Err(ledger_inconsistent_error(&report))
    }
}

/// The periodic job of spec section 9: runs the integrity check every `LEDGER_CHECK_INTERVAL_SECS` while
/// the service runs and prints any finding to stderr (the service log).
pub fn spawn_periodic_ledger_check(pool: PgPool) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval =
            tokio::time::interval(std::time::Duration::from_secs(LEDGER_CHECK_INTERVAL_SECS));
        loop {
            interval.tick().await;
            match run_ledger_check(&pool).await {
                Ok(report) => println!(
                    "ledger check: consistent ({} entries, supply {} = test mints {})",
                    report.entries, report.total_supply, report.total_test_mints
                ),
                Err(error) => eprintln!("ledger check FAILED: {}: {}", error.code, error.message),
            }
        }
    })
}
