//! The wallet page (build step 4): the test balance, the faucet and the ledger history. A pure function from
//! data to HTML, token-styled classes only. The "Test balance" label is permanent (shown on every render,
//! in the accent color) and nothing on the page implies real money: no buy, withdraw or cash-out, no fiat
//! symbols or prices; the currency name comes from the one config value.

use crate::commands::{CommandError, FAUCET_COMMAND_ID, form_path_of};
use crate::config::SiteConfig;
use crate::html::{PageViewer, csrf_hidden_field, escape_html, render_page};
use crate::ledger_rules::{
    FAUCET_AMOUNT, FaucetStatus, WALLET_HISTORY_LIMIT, format_amount, format_delta, format_wait,
    reason_label,
};
use crate::pages::render_form_error;
use crate::wallet::{WalletEntry, WalletView};

/// The permanent test-balance label (spec sections 4a and 7).
fn render_test_balance_label() -> &'static str {
    "<span class=\"test-balance-label\" data-test-balance-label>Test balance</span>"
}

fn render_faucet_panel(config: &SiteConfig, viewer: &PageViewer, faucet: FaucetStatus) -> String {
    let amount = escape_html(&format_amount(FAUCET_AMOUNT, &config.currency_name));
    let action = match faucet {
        FaucetStatus::Available => format!(
            "<form class=\"faucet-panel__form\" method=\"post\" action=\"{path}\" data-command=\"{FAUCET_COMMAND_ID}\">\
             {csrf}<button class=\"button button--primary faucet-panel__button\" type=\"submit\" data-faucet-state=\"available\">Claim {amount}</button></form>",
            path = form_path_of(FAUCET_COMMAND_ID),
            csrf = csrf_hidden_field(viewer),
        ),
        FaucetStatus::ClaimedToday { seconds_until_next } => format!(
            "<button class=\"button faucet-panel__button\" type=\"button\" disabled data-faucet-state=\"claimed\">Claimed today</button>\
             <p class=\"faucet-panel__next\">Next claim in {} (00:00 UTC).</p>",
            escape_html(&format_wait(seconds_until_next)),
        ),
    };
    format!(
        "<aside class=\"faucet-panel\" aria-label=\"Test faucet\">\
         <p class=\"faucet-panel__title\">Test faucet</p>\
         <p class=\"faucet-panel__text\">Claim {amount} once per UTC day to try the platform.</p>{action}</aside>"
    )
}

fn render_history_row(entry: &WalletEntry, currency: &str) -> String {
    let direction = if entry.delta > 0 { "in" } else { "out" };
    format!(
        "<tr class=\"ledger-table__row\" data-ledger-entry=\"{entry_id}\">\
         <td class=\"ledger-table__cell\">{when}</td>\
         <td class=\"ledger-table__cell\">{reason}</td>\
         <td class=\"ledger-table__cell ledger-table__cell--tx\">#{tx}</td>\
         <td class=\"ledger-table__cell ledger-table__cell--amount ledger-table__cell--{direction}\">{delta}</td></tr>",
        entry_id = entry.entry_id,
        when = escape_html(&entry.created_utc),
        reason = escape_html(&reason_label(&entry.reason)),
        tx = entry.tx_id,
        delta = escape_html(&format_delta(entry.delta, currency)),
    )
}

fn render_history(view: &WalletView, currency: &str) -> String {
    let content = if view.history.is_empty() {
        "<p class=\"page-lead\" data-ledger-empty>No entries yet. Claim the test faucet to get your first test balance.</p>"
            .to_string()
    } else {
        let rows: String = view
            .history
            .iter()
            .map(|entry| render_history_row(entry, currency))
            .collect();
        let shown = view.history.len() as i64;
        let note = if view.entry_count > shown {
            format!(
                "<p class=\"ledger-note\">Showing the newest {shown} of {} entries.</p>",
                view.entry_count
            )
        } else {
            String::new()
        };
        format!(
            "<table class=\"ledger-table\"><thead><tr>\
             <th class=\"ledger-table__head\" scope=\"col\">When (UTC)</th>\
             <th class=\"ledger-table__head\" scope=\"col\">Reason</th>\
             <th class=\"ledger-table__head\" scope=\"col\">Transaction</th>\
             <th class=\"ledger-table__head ledger-table__head--amount\" scope=\"col\">Amount</th>\
             </tr></thead><tbody>{rows}</tbody></table>{note}"
        )
    };
    format!(
        "<section class=\"wallet-history\" aria-label=\"History\" data-history-limit=\"{WALLET_HISTORY_LIMIT}\">\
         <h2 class=\"section-title\">History</h2>{content}</section>"
    )
}

/// The wallet page of the signed-in account. `error` is a refused faucet claim to show above the balance.
pub fn render_wallet_page(
    config: &SiteConfig,
    viewer: &PageViewer,
    view: &WalletView,
    error: Option<&CommandError>,
) -> String {
    let currency = escape_html(&config.currency_name);
    let error = error.map(render_form_error).unwrap_or_default();
    let body = format!(
        "<div class=\"wallet-heading\"><h1 class=\"page-title\">Wallet</h1>{label}</div>\n\
         <p class=\"page-lead\">Test {currency} exist only to try the platform. A test balance has no value and can never be converted.</p>\n\
         {error}<div class=\"wallet-layout\">\
         <section class=\"wallet-balance\" aria-label=\"Balance\">\
         <p class=\"wallet-balance__label\">Balance {label}</p>\
         <p class=\"wallet-balance__amount\" data-wallet-balance=\"{balance_units}\">{balance}</p></section>\
         {faucet}</div>\n{history}",
        label = render_test_balance_label(),
        balance_units = view.balance,
        balance = escape_html(&format_amount(view.balance, &config.currency_name)),
        faucet = render_faucet_panel(config, viewer, view.faucet),
        history = render_history(view, &config.currency_name),
    );
    render_page(config, viewer, "Wallet", &body)
}
