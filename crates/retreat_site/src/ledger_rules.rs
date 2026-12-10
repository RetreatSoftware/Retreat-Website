//! Pure ledger rules (build step 4, WEBSITE_SPEC.md sections 3, 7, 9): the test environment, the faucet's
//! amount and daily window, balance sums, amount formatting, entry reasons, refusal codes and the integrity
//! check. No database, no clock: callers pass the database clock in. `wallet` applies these rules against
//! PostgreSQL (migration `20261209000004_ledger.sql` enforces the same invariants in the database).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::commands::CommandError;
use crate::market_rules::{REASON_TRADE_BUY, REASON_TRADE_FEE, REASON_TRADE_SALE, TX_KIND_TRADE};

/// THE ledger environment of this service. Every transaction and entry is written in it, and every read
/// filters on it. Test balances can never be converted (the database refuses a convertible test
/// environment); a real environment arrives only with build step 7 (decision D1).
pub const TEST_ENVIRONMENT: &str = "test";

/// The reason (and transaction kind) of a faucet mint: the only way supply is created before step 7.
pub const REASON_TEST_FAUCET: &str = "test_faucet";

/// What one faucet claim mints, in the smallest unit. The currency has no fractional unit (decided in build
/// step 4): one unit is one whole RET, so amounts are shown without decimals.
pub const FAUCET_AMOUNT: i64 = 1000;

/// One claim per account per UTC calendar day (by the database clock).
pub const SECONDS_PER_DAY: i64 = 86_400;

/// How many recent entries the wallet page lists.
pub const WALLET_HISTORY_LIMIT: i64 = 50;

pub const ERROR_FAUCET_ALREADY_CLAIMED: &str = "faucet_already_claimed";
pub const ERROR_LEDGER_INCONSISTENT: &str = "ledger_inconsistent";

/// The UTC day number (days since 1970-01-01) of a unix time.
pub fn unix_day(now_unix: i64) -> i64 {
    now_unix.div_euclid(SECONDS_PER_DAY)
}

/// Seconds from `now_unix` until the next UTC midnight (1..=86400).
pub fn seconds_until_next_day(now_unix: i64) -> i64 {
    SECONDS_PER_DAY - now_unix.rem_euclid(SECONDS_PER_DAY)
}

/// The idempotency key of an account's faucet claim on a day. The database allows one transaction per key,
/// so a second claim on the same day (retried, or two at once) can never mint again.
pub fn faucet_idempotency_key(account_id: i64, day: i64) -> String {
    format!("{REASON_TEST_FAUCET}/{account_id}/{day}")
}

/// Whether an account may claim the faucet now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum FaucetStatus {
    Available,
    /// Claimed today; the next claim opens in `seconds_until_next` seconds (at UTC midnight).
    ClaimedToday {
        seconds_until_next: i64,
    },
}

/// The faucet window: available unless the account already claimed on the UTC day of `now_unix`.
pub fn faucet_status(claimed_today: bool, now_unix: i64) -> FaucetStatus {
    if claimed_today {
        FaucetStatus::ClaimedToday {
            seconds_until_next: seconds_until_next_day(now_unix),
        }
    } else {
        FaucetStatus::Available
    }
}

/// `5 h 07 min` / `12 min` / `1 min`: how long until the next claim, rounded up to whole minutes.
pub fn format_wait(seconds: i64) -> String {
    let minutes = (seconds.max(0) + 59) / 60;
    let (hours, minutes) = (minutes / 60, minutes % 60);
    if hours > 0 {
        format!("{hours} h {minutes:02} min")
    } else {
        format!("{minutes} min")
    }
}

/// The refusal for a second claim on the same UTC day.
pub fn faucet_already_claimed_error(seconds_until_next: i64) -> CommandError {
    CommandError {
        code: ERROR_FAUCET_ALREADY_CLAIMED,
        message: format!(
            "this account already claimed the test faucet today (one claim per account per UTC day); \
             the next claim opens in {} at 00:00 UTC",
            format_wait(seconds_until_next)
        ),
    }
}

/// A balance: the sum of deltas. `None` on overflow (impossible with the database's delta bounds, so a
/// `None` means corrupted data).
pub fn balance_of(deltas: impl IntoIterator<Item = i64>) -> Option<i64> {
    deltas
        .into_iter()
        .try_fold(0i64, |sum, delta| sum.checked_add(delta))
}

/// `1,000 RET`: an amount in whole units with thousands separators and the currency name.
pub fn format_amount(amount: i64, currency: &str) -> String {
    format!("{} {currency}", group_thousands(amount))
}

/// `-1,234,567`: an integer with thousands separators (amounts here, scores in `ranking_rules`).
pub fn group_thousands(number: i64) -> String {
    let digits = number.unsigned_abs().to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let sign = if number < 0 { "-" } else { "" };
    format!("{sign}{grouped}")
}

/// `+1,000 RET` / `-250 RET`: a ledger delta.
pub fn format_delta(delta: i64, currency: &str) -> String {
    if delta > 0 {
        format!("+{}", format_amount(delta, currency))
    } else {
        format_amount(delta, currency)
    }
}

/// What the wallet shows for an entry's reason. Unknown reasons (added by later steps) show as stored.
pub fn reason_label(reason: &str) -> String {
    match reason {
        REASON_TEST_FAUCET => "Test faucet".to_string(),
        REASON_TRADE_BUY => "Marketplace purchase".to_string(),
        REASON_TRADE_SALE => "Marketplace sale".to_string(),
        other => other.replace('_', " "),
    }
}

/// One ledger entry as the integrity check reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryFact {
    pub tx_id: i64,
    pub account_id: i64,
    pub delta: i64,
    pub reason: String,
}

/// One ledger transaction as the integrity check reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxFact {
    pub id: i64,
    pub kind: String,
    pub idempotency_key: String,
}

/// Everything the integrity check looks at, of one environment: the raw entries and transactions, and the
/// derived balance view (`ledger_balance`) as the site reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LedgerSnapshot {
    pub transactions: Vec<TxFact>,
    pub entries: Vec<EntryFact>,
    /// `(account_id, balance)` rows of the balance view.
    pub balance_view: Vec<(i64, i64)>,
}

/// The result of the integrity check. `findings` is empty when the ledger is consistent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrityReport {
    pub environment: String,
    pub transactions: usize,
    pub entries: usize,
    pub accounts: usize,
    /// Sum of every delta: the RET in existence.
    pub total_supply: i64,
    /// Sum of the `test_faucet` entries: every RET ever created.
    pub total_test_mints: i64,
    pub findings: Vec<String>,
}

impl IntegrityReport {
    pub fn is_consistent(&self) -> bool {
        self.findings.is_empty()
    }
}

/// The integrity check (spec section 9): per-account sums of the entries match the derived balance view,
/// total supply equals total test mints, every transaction keeps the balance rule (zero-sum, or one positive
/// faucet mint), every entry belongs to a transaction, no balance is negative, and each faucet mint matches
/// its idempotency key (one claim per account per day).
pub fn check_ledger_integrity(environment: &str, snapshot: &LedgerSnapshot) -> IntegrityReport {
    let mut findings = Vec::new();
    let mut sums: BTreeMap<i64, i64> = BTreeMap::new();
    let mut by_tx: BTreeMap<i64, Vec<&EntryFact>> = BTreeMap::new();
    let mut total_supply: i64 = 0;
    let mut total_test_mints: i64 = 0;
    for entry in &snapshot.entries {
        let sum = sums.entry(entry.account_id).or_insert(0);
        match (
            sum.checked_add(entry.delta),
            total_supply.checked_add(entry.delta),
        ) {
            (Some(account_sum), Some(supply)) => {
                *sum = account_sum;
                total_supply = supply;
            }
            _ => findings.push(format!(
                "sums overflow at an entry of transaction {}",
                entry.tx_id
            )),
        }
        if entry.reason == REASON_TEST_FAUCET {
            total_test_mints = total_test_mints.saturating_add(entry.delta);
        }
        by_tx.entry(entry.tx_id).or_default().push(entry);
    }
    let view: BTreeMap<i64, i64> = snapshot.balance_view.iter().copied().collect();
    if view.len() != snapshot.balance_view.len() {
        findings.push("the balance view lists an account more than once".to_string());
    }
    for (account_id, sum) in &sums {
        match view.get(account_id) {
            Some(shown) if shown == sum => {}
            Some(shown) => findings.push(format!(
                "account {account_id}: the entries sum to {sum} but the balance view shows {shown}"
            )),
            None => findings.push(format!(
                "account {account_id}: the entries sum to {sum} but the balance view has no row"
            )),
        }
        if *sum < 0 {
            findings.push(format!("account {account_id}: negative balance {sum}"));
        }
    }
    for (account_id, shown) in &view {
        if !sums.contains_key(account_id) {
            findings.push(format!(
                "account {account_id}: the balance view shows {shown} but the account has no entries"
            ));
        }
    }
    if total_supply != total_test_mints {
        findings.push(format!(
            "total supply {total_supply} differs from total test mints {total_test_mints}"
        ));
    }
    let known_tx: BTreeMap<i64, &TxFact> =
        snapshot.transactions.iter().map(|tx| (tx.id, tx)).collect();
    for tx_id in by_tx.keys() {
        if !known_tx.contains_key(tx_id) {
            findings.push(format!("entries refer to a missing transaction {tx_id}"));
        }
    }
    for tx in &snapshot.transactions {
        let entries = by_tx.get(&tx.id).map(Vec::as_slice).unwrap_or(&[]);
        findings.extend(check_transaction(tx, entries));
    }
    IntegrityReport {
        environment: environment.to_string(),
        transactions: snapshot.transactions.len(),
        entries: snapshot.entries.len(),
        accounts: sums.len(),
        total_supply,
        total_test_mints,
        findings,
    }
}

/// The balance rule of one transaction (the same rule the database checks at commit).
fn check_transaction(tx: &TxFact, entries: &[&EntryFact]) -> Vec<String> {
    let mut findings = Vec::new();
    let id = tx.id;
    if entries.is_empty() {
        findings.push(format!("transaction {id} ({}) has no entries", tx.kind));
        return findings;
    }
    let mints = entries
        .iter()
        .filter(|entry| entry.reason == REASON_TEST_FAUCET)
        .count();
    if tx.kind == REASON_TEST_FAUCET {
        let [entry] = entries else {
            findings.push(format!(
                "faucet transaction {id} has {} entries, not 1",
                entries.len()
            ));
            return findings;
        };
        if entry.reason != REASON_TEST_FAUCET || entry.delta <= 0 {
            findings.push(format!(
                "faucet transaction {id} is not one positive test_faucet entry"
            ));
        }
        let expected_prefix = format!("{REASON_TEST_FAUCET}/{}/", entry.account_id);
        if !tx.idempotency_key.starts_with(&expected_prefix) {
            findings.push(format!(
                "faucet transaction {id} pays account {} but its key is `{}`",
                entry.account_id, tx.idempotency_key
            ));
        }
    } else {
        if mints > 0 {
            findings.push(format!(
                "transaction {id} ({}) has a test_faucet entry; only faucet transactions mint",
                tx.kind
            ));
        }
        if tx.kind == TX_KIND_TRADE {
            findings.extend(check_trade_transaction(id, entries));
        }
        match balance_of(entries.iter().map(|entry| entry.delta)) {
            Some(0) => {}
            Some(sum) => findings.push(format!(
                "transaction {id} ({}) sums to {sum}, not 0",
                tx.kind
            )),
            None => findings.push(format!("transaction {id} ({}) overflows", tx.kind)),
        }
    }
    findings
}

/// The shape of a marketplace buy (build step 6): exactly one negative `trade_buy` entry (the buyer) and one
/// positive `trade_sale` entry (the seller, another account); any other entry must be a positive `trade_fee`
/// (none in step 6; spec section 6 adds the fee later as such an entry, so this rule already allows it).
fn check_trade_transaction(id: i64, entries: &[&EntryFact]) -> Vec<String> {
    let buys: Vec<&&EntryFact> = entries
        .iter()
        .filter(|entry| entry.reason == REASON_TRADE_BUY)
        .collect();
    let sales: Vec<&&EntryFact> = entries
        .iter()
        .filter(|entry| entry.reason == REASON_TRADE_SALE)
        .collect();
    let others_are_fees = entries.iter().all(|entry| {
        entry.reason == REASON_TRADE_BUY
            || entry.reason == REASON_TRADE_SALE
            || (entry.reason == REASON_TRADE_FEE && entry.delta > 0)
    });
    let shape_ok = match (buys.as_slice(), sales.as_slice()) {
        ([buy], [sale]) => {
            buy.delta < 0 && sale.delta > 0 && buy.account_id != sale.account_id && others_are_fees
        }
        _ => false,
    };
    if shape_ok {
        Vec::new()
    } else {
        vec![format!(
            "trade transaction {id} is not one trade_buy entry from the buyer and one trade_sale entry to another              account (plus only positive trade_fee entries)"
        )]
    }
}

/// The refusal of `site.owner.ledger_check` when the ledger is inconsistent: every finding, and what to do.
pub fn ledger_inconsistent_error(report: &IntegrityReport) -> CommandError {
    CommandError {
        code: ERROR_LEDGER_INCONSISTENT,
        message: format!(
            "the {} ledger is inconsistent ({} finding(s)): {}. Stop economic writes, find the cause in the \
             entries named, and correct it with new transactions (the ledger is append-only)",
            report.environment,
            report.findings.len(),
            report.findings.join("; ")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tx(id: i64, kind: &str, key: &str) -> TxFact {
        TxFact {
            id,
            kind: kind.to_string(),
            idempotency_key: key.to_string(),
        }
    }

    fn entry(tx_id: i64, account_id: i64, delta: i64, reason: &str) -> EntryFact {
        EntryFact {
            tx_id,
            account_id,
            delta,
            reason: reason.to_string(),
        }
    }

    /// Two faucet claims and a zero-sum trade with a fee to a platform account (the shape steps 6+ write).
    fn consistent() -> LedgerSnapshot {
        LedgerSnapshot {
            transactions: vec![
                tx(1, REASON_TEST_FAUCET, &faucet_idempotency_key(10, 20000)),
                tx(2, REASON_TEST_FAUCET, &faucet_idempotency_key(11, 20000)),
                tx(3, "trade", "trade/1"),
            ],
            entries: vec![
                entry(1, 10, 1000, REASON_TEST_FAUCET),
                entry(2, 11, 1000, REASON_TEST_FAUCET),
                entry(3, 11, -300, "trade_buy"),
                entry(3, 10, 290, "trade_sale"),
                entry(3, 1, 10, "trade_fee"),
            ],
            balance_view: vec![(1, 10), (10, 1290), (11, 700)],
        }
    }

    #[test]
    fn balance_is_the_sum_of_deltas() {
        assert_eq!(balance_of([]), Some(0));
        assert_eq!(balance_of([1000, -300, 5]), Some(705));
        assert_eq!(balance_of([i64::MAX, 1]), None);
    }

    #[test]
    fn faucet_window_is_one_utc_day() {
        let midnight = 20_000 * SECONDS_PER_DAY;
        assert_eq!(unix_day(midnight), 20_000);
        assert_eq!(unix_day(midnight - 1), 19_999);
        assert_eq!(unix_day(midnight + SECONDS_PER_DAY - 1), 20_000);
        assert_eq!(seconds_until_next_day(midnight), SECONDS_PER_DAY);
        assert_eq!(seconds_until_next_day(midnight + SECONDS_PER_DAY - 1), 1);
        assert_eq!(faucet_status(false, midnight), FaucetStatus::Available);
        assert_eq!(
            faucet_status(true, midnight + 3600),
            FaucetStatus::ClaimedToday {
                seconds_until_next: SECONDS_PER_DAY - 3600
            }
        );
        // The key changes at UTC midnight, so the next day's claim is a new key.
        assert_ne!(
            faucet_idempotency_key(7, unix_day(midnight - 1)),
            faucet_idempotency_key(7, unix_day(midnight))
        );
        assert_eq!(faucet_idempotency_key(7, 20_000), "test_faucet/7/20000");
    }

    #[test]
    fn amounts_are_whole_units_with_separators() {
        assert_eq!(format_amount(0, "RET"), "0 RET");
        assert_eq!(format_amount(1000, "RET"), "1,000 RET");
        assert_eq!(format_amount(1234567, "RET"), "1,234,567 RET");
        assert_eq!(format_amount(-250, "RET"), "-250 RET");
        assert_eq!(format_delta(1000, "RET"), "+1,000 RET");
        assert_eq!(format_delta(-1000, "RET"), "-1,000 RET");
        assert_eq!(format_wait(SECONDS_PER_DAY), "24 h 00 min");
        assert_eq!(format_wait(3 * 3600 + 7 * 60 + 1), "3 h 08 min");
        assert_eq!(format_wait(30), "1 min");
        assert_eq!(reason_label(REASON_TEST_FAUCET), "Test faucet");
        assert_eq!(reason_label("trade_fee"), "trade fee");
    }

    #[test]
    fn a_consistent_ledger_has_no_findings() {
        let report = check_ledger_integrity(TEST_ENVIRONMENT, &consistent());
        assert_eq!(report.findings, Vec::<String>::new());
        assert_eq!(report.total_supply, 2000);
        assert_eq!(report.total_test_mints, 2000);
        assert_eq!(report.accounts, 3);
        assert!(report.is_consistent());
        let empty = check_ledger_integrity(TEST_ENVIRONMENT, &LedgerSnapshot::default());
        assert!(empty.is_consistent());
    }

    fn findings_of(snapshot: &LedgerSnapshot) -> String {
        check_ledger_integrity(TEST_ENVIRONMENT, snapshot)
            .findings
            .join(" | ")
    }

    #[test]
    fn a_wrong_balance_view_is_found() {
        let mut snapshot = consistent();
        snapshot.balance_view[1] = (10, 1291);
        assert!(
            findings_of(&snapshot)
                .contains("account 10: the entries sum to 1290 but the balance view shows 1291")
        );
        let mut snapshot = consistent();
        snapshot.balance_view.remove(0);
        assert!(
            findings_of(&snapshot)
                .contains("account 1: the entries sum to 10 but the balance view has no row")
        );
        let mut snapshot = consistent();
        snapshot.balance_view.push((99, 5));
        assert!(findings_of(&snapshot).contains("account 99"));
    }

    #[test]
    fn supply_created_outside_the_faucet_is_found() {
        let mut snapshot = consistent();
        snapshot.transactions.push(tx(4, "trade", "trade/2"));
        snapshot.entries.push(entry(4, 10, 500, "trade_sale"));
        snapshot.balance_view[1] = (10, 1790);
        let findings = findings_of(&snapshot);
        assert!(
            findings.contains("total supply 2500 differs from total test mints 2000"),
            "{findings}"
        );
        assert!(
            findings.contains("transaction 4 (trade) sums to 500, not 0"),
            "{findings}"
        );
    }

    #[test]
    fn broken_transactions_are_found() {
        let mut snapshot = consistent();
        snapshot
            .entries
            .push(entry(1, 10, 1000, REASON_TEST_FAUCET));
        snapshot.balance_view[1] = (10, 2290);
        assert!(findings_of(&snapshot).contains("faucet transaction 1 has 2 entries, not 1"));
        let mut snapshot = consistent();
        snapshot.transactions[1].idempotency_key = faucet_idempotency_key(10, 20000);
        assert!(findings_of(&snapshot).contains("faucet transaction 2 pays account 11"));
        let mut snapshot = consistent();
        snapshot.transactions.push(tx(5, "trade", "trade/3"));
        assert!(findings_of(&snapshot).contains("transaction 5 (trade) has no entries"));
        let mut snapshot = consistent();
        snapshot.entries.push(entry(9, 10, -1, "trade_buy"));
        assert!(findings_of(&snapshot).contains("missing transaction 9"));
    }

    #[test]
    fn a_trade_is_one_buy_from_the_buyer_and_one_sale_to_another_account() {
        let mut snapshot = consistent();
        snapshot.transactions.push(tx(7, "trade", "trade/5"));
        snapshot.entries.push(entry(7, 11, -50, "trade_buy"));
        snapshot.entries.push(entry(7, 10, 50, "trade_sale"));
        snapshot.balance_view[1] = (10, 1340);
        snapshot.balance_view[2] = (11, 650);
        assert!(check_ledger_integrity("test", &snapshot).is_consistent());
        let mut snapshot = consistent();
        snapshot.transactions.push(tx(7, "trade", "trade/5"));
        snapshot.entries.push(entry(7, 11, -50, "trade_buy"));
        snapshot.entries.push(entry(7, 11, 50, "trade_sale"));
        assert!(findings_of(&snapshot).contains("trade transaction 7 is not one trade_buy"));
        let mut snapshot = consistent();
        snapshot.transactions.push(tx(7, "trade", "trade/5"));
        snapshot.entries.push(entry(7, 11, -50, "trade_sale"));
        snapshot.entries.push(entry(7, 10, 50, "trade_buy"));
        assert!(findings_of(&snapshot).contains("trade transaction 7 is not one trade_buy"));
        assert_eq!(reason_label("trade_buy"), "Marketplace purchase");
        assert_eq!(reason_label("trade_sale"), "Marketplace sale");
    }

    #[test]
    fn a_negative_balance_is_found() {
        let mut snapshot = consistent();
        snapshot.transactions.push(tx(6, "trade", "trade/4"));
        snapshot.entries.push(entry(6, 11, -800, "trade_buy"));
        snapshot.entries.push(entry(6, 10, 800, "trade_sale"));
        snapshot.balance_view[1] = (10, 2090);
        snapshot.balance_view[2] = (11, -100);
        assert!(findings_of(&snapshot).contains("account 11: negative balance -100"));
    }

    #[test]
    fn the_inconsistent_error_lists_every_finding() {
        let mut snapshot = consistent();
        snapshot.balance_view[1] = (10, 0);
        let report = check_ledger_integrity(TEST_ENVIRONMENT, &snapshot);
        let error = ledger_inconsistent_error(&report);
        assert_eq!(error.code, ERROR_LEDGER_INCONSISTENT);
        assert!(error.message.contains("account 10"), "{}", error.message);
        assert!(error.message.contains("append-only"), "{}", error.message);
    }
}
